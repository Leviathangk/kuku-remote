// Windows Desktop Host Implementation (`DXGI` + `WGC` + `GDI` + `SendInput`)
use super::*;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(clippy::upper_case_acronyms)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
#[allow(dead_code)]
struct PAINTSTRUCT {
    hdc: *mut c_void,
    f_erase: i32,
    rc_paint: RECT,
    f_restore: i32,
    f_inc_update: i32,
    rgb_reserved: [u8; 32],
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct MONITORINFOEXW {
    cb_size: u32,
    rc_monitor: RECT,
    rc_work: RECT,
    dw_flags: u32,
    sz_device: [u16; 32],
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct BITMAPINFOHEADER {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct BITMAPINFO {
    bmi_header: BITMAPINFOHEADER,
    bmi_colors: [u32; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(clippy::upper_case_acronyms)]
struct MOUSEINPUT {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(clippy::upper_case_acronyms)]
struct KEYBDINPUT {
    w_vk: u16,
    w_scan: u16,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
union INPUT_UNION {
    mi: MOUSEINPUT,
    ki: KEYBDINPUT,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(clippy::upper_case_acronyms)]
struct INPUT {
    r#type: u32,
    u: INPUT_UNION,
}

const INPUT_MOUSE: u32 = 0;
const INPUT_KEYBOARD: u32 = 1;
const MOUSEEVENTF_MOVE: u32 = 0x0001;
const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_HWHEEL: u32 = 0x01000;
const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;
const KEYEVENTF_SCANCODE: u32 = 0x0008;
const DI_NORMAL: u32 = 0x0003;

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(clippy::upper_case_acronyms)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct CURSORINFO {
    cb_size: u32,
    flags: u32,
    h_cursor: *mut c_void,
    pt_screen_pos: POINT,
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct ICONINFO {
    f_icon: i32,
    x_hotspot: u32,
    y_hotspot: u32,
    hbm_mask: *mut c_void,
    hbm_color: *mut c_void,
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct ICONINFOEXW {
    cb_size: u32,
    f_icon: i32,
    x_hotspot: u32,
    y_hotspot: u32,
    hbm_mask: *mut c_void,
    hbm_color: *mut c_void,
    w_res_id: u16,
    sz_mod_name: [u16; 260],
    sz_res_name: [u16; 260],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinMouseKeys {
    cb_size: u32,
    dw_flags: u32,
    i_max_speed: u32,
    i_time_to_max_speed: u32,
    i_ctrl_speed: u32,
    dw_reserved1: u32,
    dw_reserved2: u32,
}

const SM_MOUSEPRESENT: i32 = 19;
const SM_SWAPBUTTON: i32 = 23;

/// Maps logical primary/secondary mouse buttons (KRP `0x01`/`0x02`) to Win32
/// physical mouse button states for `SendInput`. When the Windows host is in
/// left-handed mouse mode (`GetSystemMetrics(SM_SWAPBUTTON) != 0`), `win32k`
/// swaps physical left/right events before delivering `WM_LBUTTON*`/`WM_RBUTTON*`,
/// so pre-swapping here preserves logical primary/secondary click semantics.
#[inline]
fn map_logical_mouse_buttons_for_win32(left: bool, right: bool, swapped: bool) -> (bool, bool) {
    if swapped {
        (right, left)
    } else {
        (left, right)
    }
}

#[inline]
fn win_mouse_buttons_swapped() -> bool {
    if cfg!(test) {
        return false;
    }
    unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 }
}
const SPI_GETMOUSEKEYS: u32 = 0x0036;
const SPI_SETMOUSEKEYS: u32 = 0x0037;
const MKF_MOUSEKEYSON: u32 = 0x0000_0001;
const MKF_AVAILABLE: u32 = 0x0000_0002;
const MKF_INDICATOR: u32 = 0x0000_0004;
const MKF_HOTKEYSOUND: u32 = 0x0000_0010;
const MKF_REPLACENUMBERS: u32 = 0x0000_0080;

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct BITMAP {
    bm_type: i32,
    bm_width: i32,
    bm_height: i32,
    bm_width_bytes: i32,
    bm_planes: u16,
    bm_bits_pixel: u16,
    bm_bits: *mut c_void,
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct GUITHREADINFO {
    cb_size: u32,
    flags: u32,
    hwnd_active: *mut c_void,
    hwnd_focus: *mut c_void,
    hwnd_capture: *mut c_void,
    hwnd_menu_owner: *mut c_void,
    hwnd_move_size: *mut c_void,
    hwnd_caret: *mut c_void,
    rc_caret: RECT,
}

pub fn query_gui_thread_active_and_focus_hwnds(tid: u32) -> (*mut c_void, *mut c_void) {
    unsafe {
        let mut gti: GUITHREADINFO = zeroed();
        gti.cb_size = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(tid, &mut gti) != 0 {
            (gti.hwnd_active, gti.hwnd_focus)
        } else {
            (ptr::null_mut(), ptr::null_mut())
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinLuid {
    low_part: u32,
    high_part: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinTokenPrivileges {
    privilege_count: u32,
    luid: WinLuid,
    attributes: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SystemPowerCapabilitiesRaw {
    power_button_present: u8,
    sleep_button_present: u8,
    lid_present: u8,
    system_s1: u8,
    system_s2: u8,
    system_s3: u8,
    system_s4: u8,
    system_s5: u8,
    hiber_file_present: u8,
    full_wake: u8,
    video_dim_present: u8,
    apm_present: u8,
    ups_present: u8,
    thermal_control: u8,
    processor_throttle: u8,
    processor_min_throttle: u8,
    processor_max_throttle: u8,
    fast_system_s4: u8,
    hiberboot: u8,
    wake_alarm_present: u8,
    ao_ac: u8,
    disk_spin_down: u8,
    hiber_file_type: u8,
    ao_ac_connectivity_supported: u8,
    _reserved_tail: [u8; 128],
}

const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;
const SRCCOPY: u32 = 0x00CC_0020;
const CAPTUREBLT: u32 = 0x4000_0000;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_LOCALE: u32 = 16;
const CF_DIBV5: u32 = 17;
const GMEM_MOVEABLE: u32 = 0x0002;
const GMEM_ZEROINIT: u32 = 0x0040;
const IMAGE_CURSOR: u32 = 2;
const SPI_SETCURSORS: u32 = 0x0057;

type MonitorEnumProc =
    extern "system" fn(hmonitor: *mut c_void, hdc: *mut c_void, lprect: *mut RECT, lparam: isize) -> i32;

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayMonitors(
        hdc: *mut c_void,
        lprc_clip: *const RECT,
        lpfn_enum: MonitorEnumProc,
        dw_data: isize,
    ) -> i32;
    fn GetMonitorInfoW(hmonitor: *mut c_void, lpmi: *mut MONITORINFOEXW) -> i32;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SendInput(c_inputs: u32, p_inputs: *const INPUT, cb_size: i32) -> u32;
    fn MapVirtualKeyW(u_code: u32, u_map_type: u32) -> u32;
    fn MapVirtualKeyExW(u_code: u32, u_map_type: u32, dwhkl: *mut c_void) -> u32;
    fn LockWorkStation() -> i32;
    fn OpenClipboard(hwnd: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(u_format: u32) -> *mut c_void;
    fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
    fn GetClipboardSequenceNumber() -> u32;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn GetGUIThreadInfo(id_thread: u32, pgui: *mut GUITHREADINFO) -> i32;
    fn SendMessageTimeoutW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
        fu_flags: u32,
        u_timeout: u32,
        lpdw_result: *mut usize,
    ) -> isize;
    fn OpenInputDesktop(dw_flags: u32, f_inherit: i32, dw_desired_access: u32) -> *mut c_void;
    fn CloseDesktop(h_desktop: *mut c_void) -> i32;
    fn SetProcessDPIAware() -> i32;
    fn GetCursorInfo(pci: *mut CURSORINFO) -> i32;
    fn LoadCursorW(h_instance: *mut c_void, lp_cursor_name: usize) -> *mut c_void;
    fn CreateCursor(
        h_inst: *mut c_void,
        x_hot_spot: i32,
        y_hot_spot: i32,
        n_width: i32,
        n_height: i32,
        pv_and_plane: *const c_void,
        pv_xor_plane: *const c_void,
    ) -> *mut c_void;
    fn CopyImage(
        h: *mut c_void,
        typ: u32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> *mut c_void;
    fn SetSystemCursor(hcur: *mut c_void, id: u32) -> i32;
    fn DestroyCursor(h_cursor: *mut c_void) -> i32;
    fn RegisterClipboardFormatW(lpsz_format: *const u16) -> u32;
    fn GetIconInfo(h_icon: *mut c_void, p_icon_info: *mut ICONINFO) -> i32;
    fn GetIconInfoExW(h_icon: *mut c_void, p_icon_info_ex: *mut ICONINFOEXW) -> i32;
    fn SystemParametersInfoW(
        ui_action: u32,
        ui_param: u32,
        pv_param: *mut c_void,
        f_win_ini: u32,
    ) -> i32;
    fn DrawIconEx(
        hdc: *mut c_void,
        x_left: i32,
        y_top: i32,
        h_icon: *mut c_void,
        cx_width: i32,
        cy_width: i32,
        istep_if_ani_cur: u32,
        hbr_flicker_free_draw: *mut c_void,
        di_flags: u32,
    ) -> i32;
    fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> *mut c_void;
    fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
    fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
    fn ChangeDisplaySettingsExW(
        lpsz_device_name: *const u16,
        lp_dev_mode: *const windows::Win32::Graphics::Gdi::DEVMODEW,
        hwnd: *mut c_void,
        dwflags: u32,
        lparam: *mut c_void,
    ) -> i32;
    fn SetDisplayConfig(
        num_path_array_elements: u32,
        path_array: *const c_void,
        num_mode_info_array_elements: u32,
        mode_info_array: *const c_void,
        flags: u32,
    ) -> i32;
    fn GetDisplayConfigBufferSizes(
        flags: u32,
        num_path_array_elements: *mut u32,
        num_mode_info_array_elements: *mut u32,
    ) -> i32;
    fn QueryDisplayConfig(
        flags: u32,
        num_path_array_elements: *mut u32,
        path_array: *mut c_void,
        num_mode_info_array_elements: *mut u32,
        mode_info_array: *mut c_void,
        current_topology_id: *mut c_void,
    ) -> i32;
    fn DisplayConfigGetDeviceInfo(request_packet: *mut c_void) -> i32;
    fn DisplayConfigSetDeviceInfo(set_packet: *const c_void) -> i32;
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: *mut c_void,
        h_menu: *mut c_void,
        h_instance: *mut c_void,
        lp_param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn SetLayeredWindowAttributes(
        hwnd: *mut c_void,
        cr_key: u32,
        b_alpha: u8,
        dw_flags: u32,
    ) -> i32;
    fn SetWindowDisplayAffinity(hwnd: *mut c_void, dw_affinity: u32) -> i32;
    fn GetWindowDisplayAffinity(hwnd: *mut c_void, pdw_affinity: *mut u32) -> i32;
    fn InvalidateRect(hwnd: *mut c_void, lp_rect: *const RECT, b_erase: i32) -> i32;
    fn UpdateWindow(hwnd: *mut c_void) -> i32;
    fn BeginPaint(hwnd: *mut c_void, lp_paint: *mut PAINTSTRUCT) -> *mut c_void;
    fn EndPaint(hwnd: *mut c_void, lp_paint: *const PAINTSTRUCT) -> i32;
    fn FillRect(hdc: *mut c_void, lprc: *const RECT, hbr: *mut c_void) -> i32;
    fn GetClientRect(hwnd: *mut c_void, lp_rect: *mut RECT) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        hwnd_insert_after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        u_flags: u32,
    ) -> i32;
    fn GetMessageW(
        lp_msg: *mut WINMSG,
        hwnd: *mut c_void,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
    ) -> i32;
    fn PeekMessageW(
        lp_msg: *mut WINMSG,
        hwnd: *mut c_void,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
        w_remove_msg: u32,
    ) -> i32;
    fn TranslateMessage(lp_msg: *const WINMSG) -> i32;
    fn DispatchMessageW(lp_msg: *const WINMSG) -> isize;
    fn GetAsyncKeyState(v_key: i32) -> i16;
    fn GetKeyState(n_virt_key: i32) -> i16;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetFocus() -> *mut c_void;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn IsWindowEnabled(hwnd: *mut c_void) -> i32;
    fn IsWindowUnicode(hwnd: *mut c_void) -> i32;
    fn GetWindowRect(hwnd: *mut c_void, lprect: *mut RECT) -> i32;
    fn GetWindowTextW(hwnd: *mut c_void, lp_string: *mut u16, n_max_count: i32) -> i32;
    fn GetClassNameW(hwnd: *mut c_void, lp_class_name: *mut u16, n_max_count: i32) -> i32;
    fn GetWindowLongW(hwnd: *mut c_void, n_index: i32) -> i32;
    fn EnumChildWindows(
        hwnd_parent: *mut c_void,
        lp_enum_func: extern "system" fn(hwnd: *mut c_void, lparam: isize) -> i32,
        lparam: isize,
    ) -> i32;
    fn EnumWindows(
        lp_enum_func: extern "system" fn(hwnd: *mut c_void, lparam: isize) -> i32,
        lparam: isize,
    ) -> i32;
    fn SetThreadDesktop(h_desktop: *mut c_void) -> i32;
    fn GetThreadDesktop(dw_thread_id: u32) -> *mut c_void;
    fn GetUserObjectInformationW(
        h_obj: *mut c_void,
        n_index: i32,
        pv_info: *mut c_void,
        n_length: u32,
        lpn_length_needed: *mut u32,
    ) -> i32;
    fn SetWinEventHook(
        event_min: u32,
        event_max: u32,
        hmod_win_event_proc: *mut c_void,
        pfn_win_event_proc: WinEventProc,
        id_process: u32,
        id_thread: u32,
        dw_flags: u32,
    ) -> *mut c_void;
    fn UnhookWinEvent(h_win_event_hook: *mut c_void) -> i32;
    fn SendNotifyMessageW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> i32;
    fn PostMessageW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> i32;
    fn IsChild(hwnd_parent: *mut c_void, hwnd: *mut c_void) -> i32;
    fn RegisterPowerSettingNotification(
        h_recipient: *mut c_void,
        power_setting_guid: *const windows::core::GUID,
        flags: u32,
    ) -> *mut c_void;
    fn UnregisterPowerSettingNotification(handle: *mut c_void) -> i32;
    fn WindowFromPoint(point: POINT) -> *mut c_void;
    fn GetParent(hwnd: *mut c_void) -> *mut c_void;
    fn GetWindow(hwnd: *mut c_void, u_cmd: u32) -> *mut c_void;
    fn MonitorFromWindow(hwnd: *mut c_void, dw_flags: u32) -> *mut c_void;
    fn MonitorFromPoint(pt: POINT, dw_flags: u32) -> *mut c_void;
    fn GetClipCursor(lp_rect: *mut RECT) -> i32;
    fn ClipCursor(lp_rect: *const RECT) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn GetKeyboardLayout(id_thread: u32) -> *mut c_void;
    fn VkKeyScanExW(ch: u16, dwhkl: *mut c_void) -> i16;
    fn GetAncestor(hwnd: *mut c_void, ga_flags: u32) -> *mut c_void;
    fn GetCursorPos(lp_point: *mut POINT) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
    fn IsWindow(hwnd: *mut c_void) -> i32;
    fn ChangeWindowMessageFilterEx(
        hwnd: *mut c_void,
        message: u32,
        action: u32,
        p_change_filter_struct: *mut c_void,
    ) -> i32;
    #[cfg(target_pointer_width = "64")]
    fn GetClassLongPtrW(hwnd: *mut c_void, n_index: i32) -> usize;
    #[cfg(target_pointer_width = "32")]
    fn GetClassLongW(hwnd: *mut c_void, n_index: i32) -> u32;
}

type WinEventProc = unsafe extern "system" fn(
    h_win_event_hook: *mut c_void,
    event: u32,
    hwnd: *mut c_void,
    id_object: i32,
    id_child: i32,
    id_event_thread: u32,
    dwms_event_time: u32,
);

#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(u_period: u32) -> u32;
    fn timeEndPeriod(u_period: u32) -> u32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateDIBSection(
        hdc: *mut c_void,
        pbmi: *const BITMAPINFO,
        usage: u32,
        ppv_bits: *mut *mut c_void,
        h_section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, h: *mut c_void) -> *mut c_void;
    fn DeleteObject(ho: *mut c_void) -> i32;
    fn GetStockObject(i: i32) -> *mut c_void;
    fn GetObjectW(h: *mut c_void, c: i32, pv: *mut c_void) -> i32;
    fn GetDIBits(
        hdc: *mut c_void,
        hbm: *mut c_void,
        start: u32,
        c_lines: u32,
        lpv_bits: *mut c_void,
        lpbmi: *mut BITMAPINFO,
        usage: u32,
    ) -> i32;
    fn BitBlt(
        hdc: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        hdc_src: *mut c_void,
        x1: i32,
        y1: i32,
        rop: u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
    fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalSize(h_mem: *mut c_void) -> usize;
    fn GlobalUnlock(h_mem: *mut c_void) -> i32;
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const std::ffi::c_char) -> *const c_void;
    fn GetCurrentProcess() -> *mut c_void;
    fn OpenProcess(
        dw_desired_access: u32,
        b_inherit_handle: i32,
        dw_process_id: u32,
    ) -> *mut c_void;
    fn QueryFullProcessImageNameW(
        h_process: *mut c_void,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
    fn GetExitCodeProcess(h_process: *mut c_void, lp_exit_code: *mut u32) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn SetPriorityClass(h_process: *mut c_void, dw_priority_class: u32) -> i32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
    fn CreateMutexW(
        lp_mutex_attributes: *mut c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn GetLastError() -> u32;
    fn GetUserDefaultLCID() -> u32;
    fn GetSystemDefaultLCID() -> u32;
    fn SetThreadExecutionState(es_flags: u32) -> u32;
    fn SetConsoleCtrlHandler(
        handler_routine: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(
        process_handle: *mut c_void,
        desired_access: u32,
        token_handle: *mut *mut c_void,
    ) -> i32;
    fn GetTokenInformation(
        token_handle: *mut c_void,
        token_information_class: u32,
        token_information: *mut c_void,
        token_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
    fn GetSidSubAuthorityCount(psid: *mut c_void) -> *mut u8;
    fn GetSidSubAuthority(psid: *mut c_void, n_sub_authority: u32) -> *mut u32;
    fn RegOpenKeyExW(
        hkey: *mut c_void,
        sub_key: *const u16,
        options: u32,
        sam_desired: u32,
        phk_result: *mut *mut c_void,
    ) -> i32;
    fn RegEnumValueW(
        hkey: *mut c_void,
        dw_index: u32,
        lp_value_name: *mut u16,
        lpcch_value_name: *mut u32,
        lp_reserved: *mut u32,
        lp_type: *mut u32,
        lp_data: *mut u8,
        lpcb_data: *mut u32,
    ) -> i32;
    fn RegQueryValueExW(
        hkey: *mut c_void,
        lp_value_name: *const u16,
        lp_reserved: *mut u32,
        lp_type: *mut u32,
        lp_data: *mut u8,
        lpcb_data: *mut u32,
    ) -> i32;
    fn RegCloseKey(hkey: *mut c_void) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
    fn DragQueryFileW(
        h_drop: *mut c_void,
        i_file: u32,
        lpsz_file: *mut u16,
        cch: u32,
    ) -> u32;
    fn DragAcceptFiles(hwnd: *mut c_void, f_accept: i32);
    fn DragQueryPoint(h_drop: *mut c_void, ppt: *mut POINT) -> i32;
    fn DragFinish(h_drop: *mut c_void);
    fn SHGetKnownFolderPath(
        rfid: *const windows::core::GUID,
        dw_flags: u32,
        h_token: *mut c_void,
        ppsz_path: *mut *mut u16,
    ) -> i32;
    fn SHGetPathFromIDListW(pidl: *const c_void, psz_path: *mut u16) -> i32;
    fn SHParseDisplayName(
        psz_name: *const u16,
        pbc: *mut c_void,
        ppidl: *mut *mut c_void,
        sfgao_in: u32,
        psfgao_out: *mut u32,
    ) -> i32;
    fn SHCreateDataObject(
        pidl_folder: *const c_void,
        cidl: u32,
        apidl: *const *const c_void,
        pdt_inner: *mut c_void,
        riid: *const windows::core::GUID,
        ppv: *mut *mut c_void,
    ) -> i32;
    fn SHDoDragDrop(
        hwnd: *mut c_void,
        pdata: *mut c_void,
        pdsrc: *mut c_void,
        dw_effect: u32,
        pdw_effect: *mut u32,
    ) -> i32;
    fn ILFree(pidl: *mut c_void);
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateInstance(
        rclsid: *const windows::core::GUID,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const windows::core::GUID,
        ppv: *mut *mut c_void,
    ) -> i32;
    fn CoUninitialize();
    fn ReleaseStgMedium(pmedium: *mut WinStgMedium);
}

static WIN_DRAG_LEFT_HELD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_DRAG_DOWN_X: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static WIN_DRAG_DOWN_Y: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

static WIN_CAPTURE_SEQ: AtomicU32 = AtomicU32::new(0);
static WIN_LAST_INPUT_AT_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_LAST_VISUAL_INPUT_AT_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

struct WinGdiCaptureCache {
    mem_dc: *mut c_void,
    dib: *mut c_void,
    old_obj: *mut c_void,
    bits: *mut c_void,
    width: i32,
    height: i32,
    last_hash: u64,
    has_hash: bool,
    last_guard_rect: Option<(i32, i32, i32, i32)>,
}

// SAFETY: GDI capture cache is exclusively accessed behind a global `Mutex`.
unsafe impl Send for WinGdiCaptureCache {}

impl WinGdiCaptureCache {
    fn empty() -> Self {
        Self {
            mem_dc: ptr::null_mut(),
            dib: ptr::null_mut(),
            old_obj: ptr::null_mut(),
            bits: ptr::null_mut(),
            width: 0,
            height: 0,
            last_hash: 0,
            has_hash: false,
            last_guard_rect: None,
        }
    }

    fn release_resources(&mut self) {
        unsafe {
            if !self.mem_dc.is_null() && !self.old_obj.is_null() {
                SelectObject(self.mem_dc, self.old_obj);
                self.old_obj = ptr::null_mut();
            }
            if !self.dib.is_null() {
                DeleteObject(self.dib);
                self.dib = ptr::null_mut();
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
                self.mem_dc = ptr::null_mut();
            }
        }
        self.bits = ptr::null_mut();
        self.width = 0;
        self.height = 0;
        self.has_hash = false;
        self.last_guard_rect = None;
    }

    fn ensure_surface(&mut self, screen_dc: *mut c_void, w: i32, h: i32) -> bool {
        if !self.mem_dc.is_null()
            && !self.dib.is_null()
            && !self.bits.is_null()
            && self.width == w
            && self.height == h
        {
            return true;
        }
        self.release_resources();
        unsafe {
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                return false;
            }
            let bmi = BITMAPINFO {
                bmi_header: BITMAPINFOHEADER {
                    bi_size: size_of::<BITMAPINFOHEADER>() as u32,
                    bi_width: w,
                    bi_height: -h, // top-down DIB
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: 0,
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                bmi_colors: [0],
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, ptr::null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                DeleteDC(mem_dc);
                return false;
            }
            let old_obj = SelectObject(mem_dc, dib);
            self.mem_dc = mem_dc;
            self.dib = dib;
            self.old_obj = old_obj;
            self.bits = bits;
            self.width = w;
            self.height = h;
            self.has_hash = false;
            true
        }
    }
}

impl Drop for WinGdiCaptureCache {
    fn drop(&mut self) {
        self.release_resources();
    }
}

static WIN_CURSOR_PATCH_CACHE: std::sync::OnceLock<std::sync::Mutex<WinGdiCaptureCache>> =
    std::sync::OnceLock::new();
static LAST_CAPTURE_EMBEDDED_CURSOR: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_LAST_MODE_SWITCH_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

static WIN_TARGET_MAX_HEIGHT: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
static WIN_TARGET_CAPTURE_FPS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(60);
static WIN_CURSOR_CONFIG_EPOCH: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1);
static WIN_FORCE_KEYFRAME_EPOCH: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1);
static WIN_CAPTURE_REBIND_EPOCH: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1);
static WIN_CAPTURE_RESET_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);
static WIN_TOPOLOGY_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);
static WIN_RGBA_POOL: std::sync::OnceLock<std::sync::Mutex<Vec<Vec<u8>>>> =
    std::sync::OnceLock::new();
static WIN_FRAME_NOTIFY: std::sync::OnceLock<
    std::sync::RwLock<Option<std::sync::Weak<tokio::sync::Notify>>>,
> = std::sync::OnceLock::new();
static WIN_PROCESS_SHUTTING_DOWN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_ACTIVE_COM_WORKERS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_AUDIO_SHUTDOWN_WAKE: std::sync::OnceLock<(std::sync::Mutex<bool>, std::sync::Condvar)> =
    std::sync::OnceLock::new();

fn win_audio_shutdown_wake() -> &'static (std::sync::Mutex<bool>, std::sync::Condvar) {
    WIN_AUDIO_SHUTDOWN_WAKE
        .get_or_init(|| (std::sync::Mutex::new(false), std::sync::Condvar::new()))
}

fn sleep_win_audio_interruptible(dur: std::time::Duration) -> bool {
    if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
        return true;
    }
    let (lock, cv) = win_audio_shutdown_wake();
    if let Ok(g) = lock.lock() {
        if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
            return true;
        }
        let _ = cv.wait_timeout(g, dur);
    } else {
        std::thread::sleep(dur);
    }
    WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire)
}

struct WinComWorkerGuard {
    co_inited: bool,
}

impl WinComWorkerGuard {
    fn enter_already_counted() -> Self {
        let hr = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        Self {
            co_inited: hr.is_ok(),
        }
    }
}

impl Drop for WinComWorkerGuard {
    fn drop(&mut self) {
        if self.co_inited {
            unsafe {
                CoUninitialize();
            }
        }
        WIN_ACTIVE_COM_WORKERS.fetch_sub(1, Ordering::AcqRel);
    }
}

const WIN_RGBA_POOL_CAP: usize = 8;

#[inline]
fn compute_win_capture_max_h(w: u32, h: u32, raw_max_h: u32) -> u32 {
    if raw_max_h == 0 {
        return 0;
    }
    let max_w = (raw_max_h.saturating_mul(16) / 9).max(1920);
    if h > raw_max_h || w > max_w {
        raw_max_h
    } else {
        0
    }
}

#[inline]
fn is_win_max_height_upgrade(prev_max_h: u32, next_max_h: u32) -> bool {
    prev_max_h != next_max_h && (next_max_h == 0 || (prev_max_h != 0 && next_max_h > prev_max_h))
}

#[inline]
fn expected_win_slot_dims(mon: &DesktopMonitorInfo, raw_max_h: u32) -> (u32, u32) {
    if mon.id == super::ALL_MONITORS_TARGET_ID {
        super::compute_all_monitors_canvas_dims(mon.width, mon.height, raw_max_h)
    } else {
        let eff_cap = compute_win_capture_max_h(mon.width, mon.height, raw_max_h);
        kuku_remote::h264_vt::compute_scaled_even_dims(mon.width, mon.height, eff_cap)
    }
}

pub fn register_frame_notify(notify: &std::sync::Arc<tokio::sync::Notify>) {
    let cell = WIN_FRAME_NOTIFY.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(guard) = cell.read()
        && guard
            .as_ref()
            .is_some_and(|w| w.ptr_eq(&std::sync::Arc::downgrade(notify)))
    {
        return;
    }
    if let Ok(mut guard) = cell.write() {
        *guard = Some(std::sync::Arc::downgrade(notify));
    }
}

fn notify_win_frame_waiters() {
    if let Some(cell) = WIN_FRAME_NOTIFY.get()
        && let Ok(guard) = cell.read()
        && let Some(ref weak) = *guard
        && let Some(notify) = weak.upgrade()
    {
        notify.notify_waiters();
    }
}

pub(super) fn on_cursor_capture_changed(enabled: bool) {
    if enabled {
        LAST_CAPTURE_EMBEDDED_CURSOR.store(false, Ordering::Release);
    }
    WIN_CURSOR_CONFIG_EPOCH.fetch_add(1, Ordering::AcqRel);
    wake_all_win_vblank_workers(true);
}

fn log_win_capture_tier_once(last_logged_tier: &mut u8, tier: u8, detail: &str) {
    if *last_logged_tier != tier {
        *last_logged_tier = tier;
        kuku_proto::record_diag(kuku_proto::DiagLevel::Info, "video.capture", detail);
    }
}

#[inline]
fn dxgi_rotation_swaps_axes(rotation_raw: i32) -> bool {
    matches!(rotation_raw, 2 | 4)
}

#[inline]
fn compute_win_capture_max_h_for_rotation(
    phys_w: u32,
    phys_h: u32,
    rotation_raw: i32,
    raw_max_h: u32,
) -> u32 {
    let (log_w, log_h) = if dxgi_rotation_swaps_axes(rotation_raw) {
        (phys_h, phys_w)
    } else {
        (phys_w, phys_h)
    };
    compute_win_capture_max_h(log_w, log_h, raw_max_h)
}

fn rotate_rgba_for_dxgi_mode(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    rotation_raw: i32,
) -> (u32, u32, Vec<u8>) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let Some(needed) = sw.checked_mul(sh).and_then(|px| px.checked_mul(4)) else {
        return (src_w, src_h, src.to_vec());
    };
    if sw == 0 || sh == 0 || src.len() < needed || !matches!(rotation_raw, 2..=4) {
        return (src_w, src_h, src[..needed.min(src.len())].to_vec());
    }
    let (out_w, out_h) = if dxgi_rotation_swaps_axes(rotation_raw) {
        (src_h, src_w)
    } else {
        (src_w, src_h)
    };
    let ow = out_w as usize;
    let mut dst = take_pooled_rgba_vec(needed);
    let (src_px, _) = src[..needed].as_chunks::<4>();
    let (dst_px, _) = dst[..needed].as_chunks_mut::<4>();
    match rotation_raw {
        // `DXGI_MODE_ROTATION_ROTATE90` (monitor physically rotated 90° CW -> DXGI texture is 90° CCW;
        // rotate 90° CW to match logical upright portrait orientation, per Chromium WebRTC & MS sample).
        2 => {
            for (dy, dst_row) in dst_px.chunks_exact_mut(ow).enumerate() {
                let sx = dy;
                for (dx, dst_cell) in dst_row.iter_mut().enumerate() {
                    let sy = sh - 1 - dx;
                    *dst_cell = src_px[sy * sw + sx];
                }
            }
        }
        // `DXGI_MODE_ROTATION_ROTATE180`
        3 => {
            for (dy, dst_row) in dst_px.chunks_exact_mut(ow).enumerate() {
                let sy = sh - 1 - dy;
                let src_row = &src_px[sy * sw..(sy + 1) * sw];
                for (dst_cell, &src_cell) in dst_row.iter_mut().zip(src_row.iter().rev()) {
                    *dst_cell = src_cell;
                }
            }
        }
        // `DXGI_MODE_ROTATION_ROTATE270` (monitor physically rotated 270° CW -> DXGI texture is 90° CW;
        // rotate 270° CW / 90° CCW to restore upright orientation).
        4 => {
            for (dy, dst_row) in dst_px.chunks_exact_mut(ow).enumerate() {
                let sx = sw - 1 - dy;
                for (dx, dst_cell) in dst_row.iter_mut().enumerate() {
                    *dst_cell = src_px[dx * sw + sx];
                }
            }
        }
        _ => unreachable!(),
    }
    (out_w, out_h, dst)
}

fn take_pooled_rgba_vec(len: usize) -> Vec<u8> {
    let pool =
        WIN_RGBA_POOL.get_or_init(|| std::sync::Mutex::new(Vec::with_capacity(WIN_RGBA_POOL_CAP)));
    if let Ok(mut guard) = pool.lock() {
        if let Some(pos) = guard.iter().position(|v| v.capacity() >= len) {
            let mut buf = guard.swap_remove(pos);
            if buf.len() >= len {
                // O(1) length trim with zero `memset`: every caller overwrites `0..len` before returning.
                buf.truncate(len);
            } else {
                buf.resize(len, 255);
            }
            return buf;
        }
        if let Some(mut buf) = guard.pop() {
            if buf.len() >= len {
                buf.truncate(len);
            } else {
                buf.resize(len, 255);
            }
            return buf;
        }
    }
    vec![255u8; len]
}

fn return_pooled_rgba_vec(buf: Vec<u8>) {
    if buf.capacity() >= 640 * 360 * 4 && buf.capacity() <= 7680 * 4320 * 4 {
        let pool = WIN_RGBA_POOL
            .get_or_init(|| std::sync::Mutex::new(Vec::with_capacity(WIN_RGBA_POOL_CAP)));
        if let Ok(mut guard) = pool.lock()
            && guard.len() < WIN_RGBA_POOL_CAP
        {
            guard.push(buf);
        }
    }
}

pub fn recycle_rgba_arc(arc: std::sync::Arc<Vec<u8>>) {
    if let Ok(buf) = std::sync::Arc::try_unwrap(arc)
        && buf.capacity() >= 640 * 360 * 4
        && buf.capacity() <= 7680 * 4320 * 4
    {
        let pool = WIN_RGBA_POOL
            .get_or_init(|| std::sync::Mutex::new(Vec::with_capacity(WIN_RGBA_POOL_CAP)));
        if let Ok(mut guard) = pool.lock()
            && guard.len() < WIN_RGBA_POOL_CAP
        {
            guard.push(buf);
        }
    }
}

fn trim_rgba_pool_to(keep: usize) {
    if let Some(pool) = WIN_RGBA_POOL.get()
        && let Ok(mut guard) = pool.lock()
    {
        guard.truncate(keep);
    }
}

fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let frac = (bits & 0x03ff) as u32;
    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign << 31);
        }
        let val = (frac as f32) * (1.0 / 16_777_216.0);
        return if sign != 0 { -val } else { val };
    }
    if exp == 31 {
        return if sign != 0 { -65504.0 } else { 65504.0 };
    }
    let f_exp = exp + 112;
    let f_bits = (sign << 31) | (f_exp << 23) | (frac << 13);
    f32::from_bits(f_bits)
}

#[inline]
fn linear_to_srgb_unit(lin: f32) -> u8 {
    let c = lin.clamp(0.0, 1.0);
    let srgb = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

fn rebuild_scrgb_f16_to_srgb_lut(lut: &mut Vec<u8>, sdr_white_milli: u32) {
    let sdr_scale = (sdr_white_milli.clamp(500, 20_000) as f32) / 1000.0;
    lut.resize(65536, 0);
    for (i, slot) in lut.iter_mut().enumerate() {
        let lin = (f16_bits_to_f32(i as u16) / sdr_scale).clamp(0.0, 1.0);
        *slot = linear_to_srgb_unit(lin);
    }
}

fn pq_10bit_to_nits_lut() -> &'static [f32; 1024] {
    static LUT: std::sync::OnceLock<[f32; 1024]> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        const M1: f64 = 2610.0 / 16384.0;
        const M2: f64 = (2523.0 / 4096.0) * 128.0;
        const C1: f64 = 3424.0 / 4096.0;
        const C2: f64 = (2413.0 / 4096.0) * 32.0;
        const C3: f64 = (2392.0 / 4096.0) * 32.0;
        let mut table = [0.0f32; 1024];
        for (i, slot) in table.iter_mut().enumerate() {
            let v = (i as f64) / 1023.0;
            let vp = v.powf(1.0 / M2);
            let num = (vp - C1).max(0.0);
            let den = (C2 - C3 * vp).max(1e-12);
            let lin = (num / den).powf(1.0 / M1) * 10_000.0;
            *slot = lin as f32;
        }
        table
    })
}

fn linear_unit_to_srgb_lut_4096() -> &'static [u8; 4096] {
    static LUT: std::sync::OnceLock<[u8; 4096]> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0u8; 4096];
        for (i, slot) in table.iter_mut().enumerate() {
            *slot = linear_to_srgb_unit((i as f32) / 4095.0);
        }
        table
    })
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn stream_copy_uswc_row_sse41(src: *const u8, dst: &mut [u8]) {
    use std::arch::x86_64::{_mm_storeu_si128, _mm_stream_load_si128, __m128i};
    let len = dst.len();
    let mut i = 0usize;
    let align_rem = (src as usize) & 15;
    if align_rem != 0 {
        let head = (16 - align_rem).min(len);
        unsafe {
            std::ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), head);
        }
        i = head;
    }
    while i + 16 <= len {
        let v = unsafe { _mm_stream_load_si128(src.add(i) as *const __m128i) };
        unsafe { _mm_storeu_si128(dst.as_mut_ptr().add(i) as *mut __m128i, v) };
        i += 16;
    }
    if i < len {
        unsafe {
            std::ptr::copy_nonoverlapping(src.add(i), dst.as_mut_ptr().add(i), len - i);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn stream_bgra_to_rgba_row_sse41(src: *const u8, dst: &mut [u8]) {
    use std::arch::x86_64::{
        _mm_or_si128, _mm_set1_epi32, _mm_setr_epi8, _mm_shuffle_epi8, _mm_storeu_si128,
        _mm_stream_load_si128, __m128i,
    };
    let len = dst.len();
    let mut i = 0usize;
    if ((src as usize) & 15) == 0 {
        let shuf = _mm_setr_epi8(2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15);
        let alpha = _mm_set1_epi32(0xFF00_0000u32 as i32);
        while i + 16 <= len {
            let v = unsafe { _mm_stream_load_si128(src.add(i) as *const __m128i) };
            let swizzled = _mm_or_si128(_mm_shuffle_epi8(v, shuf), alpha);
            unsafe { _mm_storeu_si128(dst.as_mut_ptr().add(i) as *mut __m128i, swizzled) };
            i += 16;
        }
    }
    if i < len {
        let tail_src = unsafe { std::slice::from_raw_parts(src.add(i), len - i) };
        super::bgra_to_rgba_u32(tail_src, &mut dst[i..]);
    }
}

/// At exactly half size, center-aligned bilinear sampling gives each of the four
/// input pixels equal weight. Read each pair of rows once, without RGBA scratch rows.
///
/// Both source pointers must be 16-byte aligned and readable for 2 * dst.len() bytes.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn stream_half_rgba_row_sse41(top: *const u8, bottom: *const u8, dst: &mut [u8], bgra: bool) {
    use std::arch::x86_64::{
        _mm_add_epi16, _mm_maddubs_epi16, _mm_or_si128, _mm_packus_epi16, _mm_set1_epi8,
        _mm_set1_epi16, _mm_set1_epi32, _mm_setr_epi8, _mm_shuffle_epi8, _mm_srli_epi16,
        _mm_storel_epi64, _mm_stream_load_si128,
    };
    // Put like channels next to each other so maddubs sums horizontal pairs.
    let pairs = if bgra {
        _mm_setr_epi8(2, 6, 1, 5, 0, 4, 3, 7, 10, 14, 9, 13, 8, 12, 11, 15)
    } else {
        _mm_setr_epi8(0, 4, 1, 5, 2, 6, 3, 7, 8, 12, 9, 13, 10, 14, 11, 15)
    };
    let ones = _mm_set1_epi8(1);
    let alpha = _mm_set1_epi32(0xff00_0000u32 as i32);
    debug_assert_eq!(dst.len() % 8, 0);
    for (i, out) in dst.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let a = unsafe { _mm_stream_load_si128(top.add(i * 16).cast()) };
        let b = unsafe { _mm_stream_load_si128(bottom.add(i * 16).cast()) };
        let sum = _mm_add_epi16(
            _mm_maddubs_epi16(_mm_shuffle_epi8(a, pairs), ones),
            _mm_maddubs_epi16(_mm_shuffle_epi8(b, pairs), ones),
        );
        // Round once, just like the general scaler. Two rounded averages can differ by 1.
        let avg = _mm_srli_epi16::<2>(_mm_add_epi16(sum, _mm_set1_epi16(2)));
        let pixels = _mm_or_si128(_mm_packus_epi16(avg, avg), alpha);
        unsafe { _mm_storel_epi64(out.as_mut_ptr().cast(), pixels) };
    }
}

unsafe fn read_d3d11_mapped_to_rgba(
    base: *const u8,
    pitch: usize,
    src_w: u32,
    src_h: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    max_h: u32,
    hdr: WinHdrTonemapParams,
) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    };
    if base.is_null() || src_w < 16 || src_h < 16 {
        return None;
    }
    let bpp: usize = if format == DXGI_FORMAT_R16G16B16A16_FLOAT { 8 } else { 4 };
    let src_row_bytes = (src_w as usize).checked_mul(bpp)?;
    if pitch < src_row_bytes {
        return None;
    }
    let (dst_w, dst_h) = kuku_remote::h264_vt::compute_scaled_even_dims(src_w, src_h, max_h);
    let dst_row_bytes = (dst_w as usize).checked_mul(4)?;
    let total_bytes = dst_row_bytes.checked_mul(dst_h as usize)?;

    let is_bgra8 = format == DXGI_FORMAT_B8G8R8A8_UNORM || format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB;
    let is_rgba8 = format == DXGI_FORMAT_R8G8B8A8_UNORM || format == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
    let is_rgb10 = format == DXGI_FORMAT_R10G10B10A2_UNORM;
    let is_fp16 = format == DXGI_FORMAT_R16G16B16A16_FLOAT;
    if !is_bgra8 && !is_rgba8 && !is_rgb10 && !is_fp16 {
        return None;
    }
    let mut rgba = take_pooled_rgba_vec(total_bytes);

    #[cfg(target_arch = "x86_64")]
    let has_sse41 = std::arch::is_x86_feature_detected!("sse4.1");

    let unscaled = dst_w == src_w && dst_h == src_h;
    if unscaled && is_bgra8 {
        for y in 0..(dst_h as usize) {
            let row_ptr = unsafe { base.add(y * pitch) };
            let dst_row = &mut rgba[y * dst_row_bytes..(y + 1) * dst_row_bytes];
            #[cfg(target_arch = "x86_64")]
            if has_sse41 {
                unsafe { stream_bgra_to_rgba_row_sse41(row_ptr, dst_row) };
                continue;
            }
            let src_row = unsafe { std::slice::from_raw_parts(row_ptr, src_row_bytes) };
            super::bgra_to_rgba_u32(src_row, dst_row);
        }
        return Some((dst_w, dst_h, rgba));
    }

    if unscaled && is_rgba8 {
        for y in 0..(dst_h as usize) {
            let row_ptr = unsafe { base.add(y * pitch) };
            let dst_row = &mut rgba[y * dst_row_bytes..(y + 1) * dst_row_bytes];
            #[cfg(target_arch = "x86_64")]
            if has_sse41 {
                unsafe { stream_copy_uswc_row_sse41(row_ptr, dst_row) };
                continue;
            }
            let src_row = unsafe { std::slice::from_raw_parts(row_ptr, src_row_bytes) };
            dst_row.copy_from_slice(src_row);
        }
        return Some((dst_w, dst_h, rgba));
    }

    #[cfg(target_arch = "x86_64")]
    if has_sse41
        && (is_bgra8 || is_rgba8)
        && src_w == dst_w * 2
        && src_h == dst_h * 2
        && dst_w.is_multiple_of(2)
        && (base as usize | pitch) & 15 == 0
    {
        // compute_scaled_even_dims guarantees an even output width, so each
        // 16-byte source load produces two pixels without reading row padding.
        for (y, dst) in rgba.chunks_exact_mut(dst_row_bytes).enumerate() {
            unsafe {
                let top = base.add(2 * y * pitch);
                stream_half_rgba_row_sse41(top, top.add(pitch), dst, is_bgra8);
            }
        }
        return Some((dst_w, dst_h, rgba));
    }

    // Stream each distinct needed source scanline out of mapped GPU USWC memory AT MOST ONCE into
    // an L1-cached 2-row RGBA8 center-aligned bilinear / 2x2 area-box filter (`RgbaBilinearRowScaler`),
    // preserving 1px ClearType & CJK font strokes with zero per-frame heap allocations!
    struct ReadbackScratch {
        row_copy_buf: Vec<u8>,
        scaler: kuku_remote::h264_vt::RgbaBilinearRowScaler,
        scrgb_lut: Vec<u8>,
        scrgb_lut_white_milli: u32,
    }
    thread_local! {
        static TLS_READBACK_SCRATCH: std::cell::RefCell<ReadbackScratch> = const {
            std::cell::RefCell::new(ReadbackScratch {
                row_copy_buf: Vec::new(),
                scaler: kuku_remote::h264_vt::RgbaBilinearRowScaler::new(),
                scrgb_lut: Vec::new(),
                scrgb_lut_white_milli: 0,
            })
        };
    }
    let white_milli = hdr.sdr_white_milli.clamp(500, 20_000);
    let pq_hdr_luts = if is_rgb10 && hdr.is_hdr10_pq {
        let sdr_white_nits = 80.0 * ((white_milli as f32) / 1000.0);
        Some((
            pq_10bit_to_nits_lut(),
            linear_unit_to_srgb_lut_4096(),
            1.0 / sdr_white_nits,
        ))
    } else {
        None
    };

    TLS_READBACK_SCRATCH.with(|cell| {
        let mut sc = cell.borrow_mut();
        if sc.row_copy_buf.len() < src_row_bytes {
            sc.row_copy_buf.resize(src_row_bytes, 0);
        }
        if is_fp16 && (sc.scrgb_lut.len() != 65536 || sc.scrgb_lut_white_milli != white_milli) {
            rebuild_scrgb_f16_to_srgb_lut(&mut sc.scrgb_lut, white_milli);
            sc.scrgb_lut_white_milli = white_milli;
        }
        let ReadbackScratch {
            ref mut row_copy_buf,
            ref mut scaler,
            ref scrgb_lut,
            ..
        } = *sc;
        let lut_slice: Option<&[u8]> = if is_fp16 {
            Some(scrgb_lut.as_slice())
        } else {
            None
        };
        let raw_buf = &mut row_copy_buf[..src_row_bytes];

        scaler.scale_rows_into(
            (src_w, src_h),
            (dst_w, dst_h),
            &mut rgba[..total_bytes],
            |sy, out_rgba_row| {
                let row_ptr = unsafe { base.add(sy * pitch) };
                if is_bgra8 {
                    #[cfg(target_arch = "x86_64")]
                    if has_sse41 {
                        unsafe { stream_bgra_to_rgba_row_sse41(row_ptr, out_rgba_row) };
                        return;
                    }
                    let src_row = unsafe { std::slice::from_raw_parts(row_ptr, src_row_bytes) };
                    raw_buf.copy_from_slice(src_row);
                    super::bgra_to_rgba_u32(raw_buf, out_rgba_row);
                    return;
                }
                if is_rgba8 {
                    #[cfg(target_arch = "x86_64")]
                    if has_sse41 {
                        unsafe { stream_copy_uswc_row_sse41(row_ptr, out_rgba_row) };
                        return;
                    }
                    let src_row = unsafe { std::slice::from_raw_parts(row_ptr, src_row_bytes) };
                    out_rgba_row.copy_from_slice(src_row);
                    return;
                }

                #[cfg(target_arch = "x86_64")]
                if has_sse41 {
                    unsafe { stream_copy_uswc_row_sse41(row_ptr, raw_buf) };
                } else {
                    let src_row = unsafe { std::slice::from_raw_parts(row_ptr, src_row_bytes) };
                    raw_buf.copy_from_slice(src_row);
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    let src_row = unsafe { std::slice::from_raw_parts(row_ptr, src_row_bytes) };
                    raw_buf.copy_from_slice(src_row);
                }

                if is_rgb10 {
                    if let Some((pq_lut, srgb_lut, inv_sdr_white)) = pq_hdr_luts {
                        const M_BT2020_TO_709: [[f32; 3]; 3] = [
                            [
                                1.660_491_0_f64 as f32,
                                -0.587_641_1_f64 as f32,
                                -0.072_849_9_f64 as f32,
                            ],
                            [
                                -0.124_550_5_f64 as f32,
                                1.132_899_9_f64 as f32,
                                -0.008_349_4_f64 as f32,
                            ],
                            [
                                -0.018_150_8_f64 as f32,
                                -0.100_578_9_f64 as f32,
                                1.118_729_7_f64 as f32,
                            ],
                        ];
                        for (src_px, dst_px) in raw_buf
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(out_rgba_row.as_chunks_mut::<4>().0.iter_mut())
                        {
                            let px = u32::from_le_bytes(*src_px);
                            let r2020 = pq_lut[(px & 0x3ff) as usize];
                            let g2020 = pq_lut[((px >> 10) & 0x3ff) as usize];
                            let b2020 = pq_lut[((px >> 20) & 0x3ff) as usize];
                            let r709 = ((M_BT2020_TO_709[0][0] * r2020
                                + M_BT2020_TO_709[0][1] * g2020
                                + M_BT2020_TO_709[0][2] * b2020)
                                * inv_sdr_white)
                                .max(0.0);
                            let g709 = ((M_BT2020_TO_709[1][0] * r2020
                                + M_BT2020_TO_709[1][1] * g2020
                                + M_BT2020_TO_709[1][2] * b2020)
                                * inv_sdr_white)
                                .max(0.0);
                            let b709 = ((M_BT2020_TO_709[2][0] * r2020
                                + M_BT2020_TO_709[2][1] * g2020
                                + M_BT2020_TO_709[2][2] * b2020)
                                * inv_sdr_white)
                                .max(0.0);
                            let luma = 0.2126 * r709 + 0.7152 * g709 + 0.0722 * b709;
                            let (r, g, b) = if luma > 0.85 {
                                let over = luma - 0.85;
                                let mapped_luma = 0.85 + 0.15 * (over / (0.15 + over));
                                let scale = mapped_luma / luma;
                                (
                                    (r709 * scale).clamp(0.0, 1.0),
                                    (g709 * scale).clamp(0.0, 1.0),
                                    (b709 * scale).clamp(0.0, 1.0),
                                )
                            } else {
                                (
                                    r709.clamp(0.0, 1.0),
                                    g709.clamp(0.0, 1.0),
                                    b709.clamp(0.0, 1.0),
                                )
                            };
                            dst_px[0] = srgb_lut[((r * 4095.0 + 0.5) as usize).min(4095)];
                            dst_px[1] = srgb_lut[((g * 4095.0 + 0.5) as usize).min(4095)];
                            dst_px[2] = srgb_lut[((b * 4095.0 + 0.5) as usize).min(4095)];
                            dst_px[3] = 255;
                        }
                    } else {
                        for (src_px, dst_px) in raw_buf
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(out_rgba_row.as_chunks_mut::<4>().0.iter_mut())
                        {
                            let px = u32::from_le_bytes(*src_px);
                            dst_px[0] = ((px & 0x3ff) >> 2) as u8;
                            dst_px[1] = (((px >> 10) & 0x3ff) >> 2) as u8;
                            dst_px[2] = (((px >> 20) & 0x3ff) >> 2) as u8;
                            dst_px[3] = 255;
                        }
                    }
                } else if let Some(table) = lut_slice {
                    for (src_px, dst_px) in raw_buf
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .zip(out_rgba_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        let r16 = u16::from_le_bytes([src_px[0], src_px[1]]) as usize;
                        let g16 = u16::from_le_bytes([src_px[2], src_px[3]]) as usize;
                        let b16 = u16::from_le_bytes([src_px[4], src_px[5]]) as usize;
                        dst_px[0] = table[r16];
                        dst_px[1] = table[g16];
                        dst_px[2] = table[b16];
                        dst_px[3] = 255;
                    }
                }
            },
        );
    });
    Some((dst_w, dst_h, rgba))
}

fn is_competing_remote_app_vdd_string(ad_name: &str) -> bool {
    let low = ad_name.to_ascii_lowercase();
    low.contains("uu remote")
        || low.contains("uuremote")
        || low.contains("uu_vdd")
        || low.contains("uuvdd")
        || low.contains("uu display")
        || low.contains("netease")
        || low.contains("gameviewer")
        || low.contains("todesk")
        || low.contains("sunlogin")
        || low.contains("oray")
        || low.contains("anydesk")
        || low.contains("rustdesk")
}

fn is_generic_non_mtt_idd_string(ad_name: &str) -> bool {
    let low = ad_name.to_ascii_lowercase();
    low.contains("parsec")
        || low.contains("sudovda")
        || low.contains("usb mobile")
        || low.contains("usb display")
        || low.contains("usbmmidd")
        || low.contains("iddsampledriver")
}

fn is_third_party_remote_vdd_string(ad_name: &str) -> bool {
    is_competing_remote_app_vdd_string(ad_name) || is_generic_non_mtt_idd_string(ad_name)
}

fn is_competing_remote_app_vdd_adapter(dev_str: &str, dev_id: &str) -> bool {
    is_competing_remote_app_vdd_string(dev_str) || is_competing_remote_app_vdd_string(dev_id)
}

fn is_generic_non_mtt_idd_adapter(dev_str: &str, dev_id: &str) -> bool {
    is_generic_non_mtt_idd_string(dev_str) || is_generic_non_mtt_idd_string(dev_id)
}

fn is_third_party_remote_vdd_adapter(dev_str: &str, dev_id: &str) -> bool {
    is_competing_remote_app_vdd_adapter(dev_str, dev_id)
        || is_generic_non_mtt_idd_adapter(dev_str, dev_id)
}

fn is_mtt_vdd_adapter_string(ad_name: &str) -> bool {
    let low = ad_name.to_ascii_lowercase();
    if is_third_party_remote_vdd_string(&low) {
        return false;
    }
    low.contains("mttvdd") || low.contains("virtual display driver")
}

pub(crate) fn is_win_rdp_display_adapter_name(desc_lower: &str) -> bool {
    let low = desc_lower.to_ascii_lowercase();
    low.contains("microsoft remote display")
        || low.contains("rdpudd")
        || low.contains("rdpdd")
}

fn is_indirect_or_virtual_adapter_name(ad_name: &str) -> bool {
    const SUBSTRINGS: &[&str] = &[
        "virtual",
        "indirect",
        "usb mobile",
        "usb display",
        "iddcx",
        "idd",
        "mttvdd",
        "parsec",
        "sudovda",
        "kuku",
        "headless",
        "dummy",
        "mirror",
        "hyper-v",
        "remote display",
        "basic display",
    ];
    SUBSTRINGS.iter().any(|pat| ad_name.contains(pat))
}

/// Returns `true` when `ad_desc` is a pure CPU software rasterizer (`DXGI_ADAPTER_FLAG_SOFTWARE (2)`
/// or `Microsoft Basic Render Driver` `0x1414:0x008c`). Never bind desktop `WinDxgiDuplicator` to
/// software WARP on GPU-less Windows Servers (avoids >1s D3D11 init freezes and WARP staging copies).
fn is_pure_software_warp_adapter_desc(
    ad_desc: &windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1,
) -> bool {
    (ad_desc.Flags & 2) != 0 || (ad_desc.VendorId == 0x1414 && ad_desc.DeviceId == 0x008c)
}

fn is_indirect_or_virtual_adapter_desc(
    ad_desc: &windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1,
) -> bool {
    // `DXGI_ADAPTER_FLAG_SOFTWARE (2)` or Microsoft Basic Render Driver (`0x1414:0x008c`)
    if is_pure_software_warp_adapter_desc(ad_desc) {
        return true;
    }
    // Root-enumerated UMDF `IddCx` virtual display adapters carry `VendorId == 0` or non-PCI
    // synthetic vendor IDs with 0 bytes of dedicated video memory.
    let known_hw_gpu_vendor = matches!(
        ad_desc.VendorId,
        0x10DE | 0x1002 | 0x8086 | 0x5143 | 0x4D4F_4351
    );
    if ad_desc.VendorId == 0 || (ad_desc.DedicatedVideoMemory == 0 && !known_hw_gpu_vendor) {
        return true;
    }
    let desc_end = ad_desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(ad_desc.Description.len());
    let ad_name =
        String::from_utf16_lossy(&ad_desc.Description[..desc_end]).to_ascii_lowercase();
    is_indirect_or_virtual_adapter_name(&ad_name)
}

fn query_win32_cursor_on_monitor(monitor: &DesktopMonitorInfo) -> (bool, i32, i32) {
    unsafe {
        let mut ci = CURSORINFO {
            cb_size: size_of::<CURSORINFO>() as u32,
            flags: 0,
            h_cursor: ptr::null_mut(),
            pt_screen_pos: POINT { x: 0, y: 0 },
        };
        if GetCursorInfo(&mut ci) == 0
            || (ci.flags & 0x0000_0001) == 0
            || ci.h_cursor.is_null()
        {
            return (false, 0, 0);
        }
        let rx = i64::from(ci.pt_screen_pos.x) - i64::from(monitor.origin_x);
        let ry = i64::from(ci.pt_screen_pos.y) - i64::from(monitor.origin_y);
        let on_mon = rx >= 0
            && ry >= 0
            && rx < i64::from(monitor.width)
            && ry < i64::from(monitor.height);
        (on_mon, ci.pt_screen_pos.x, ci.pt_screen_pos.y)
    }
}

fn is_windows_software_cursor_likely() -> bool {
    static CACHE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static CACHE_VAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    let now = win_monotonic_ms();
    let prev = CACHE_MS.load(Ordering::Relaxed);
    if prev > 0 && now.saturating_sub(prev) < 3_000 {
        return CACHE_VAL.load(Ordering::Relaxed);
    }

    const SPI_GETMOUSETRAILS: u32 = 0x005E;
    const HKEY_CURRENT_USER: *mut c_void = 0x8000_0001usize as *mut c_void;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const REG_DWORD: u32 = 4;

    // Only flag genuine DWM desktop-composited software cursor modes (`SPI_GETMOUSETRAILS > 1` or
    // Accessibility `CursorIndicator > 0`, `CursorSize > 1`, `CursorType > 1`). Standard
    // `SPI_GETMOUSESHADOW` (ON by default on Win10/11) and WDDM 2.2+ / `IddCx`
    // (`<HardwareCursor>true</HardwareCursor>`) cursors render on the hardware pointer plane
    // rather than baking into DXGI swapchain textures.
    let mut sw = false;
    unsafe {
        let mut trails: i32 = 0;
        if SystemParametersInfoW(
            SPI_GETMOUSETRAILS,
            0,
            (&mut trails as *mut i32).cast(),
            0,
        ) != 0
            && trails > 1
        {
            sw = true;
        }
        if !sw {
            let subkey = wide_z(r"Software\Microsoft\Accessibility");
            let mut hkey: *mut c_void = ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            ) == 0
                && !hkey.is_null()
            {
                let read_dword = |val_name: &str| -> Option<u32> {
                    let wname = wide_z(val_name);
                    let mut rtype: u32 = 0;
                    let mut val: u32 = 0;
                    let mut cb: u32 = size_of::<u32>() as u32;
                    if RegQueryValueExW(
                        hkey,
                        wname.as_ptr(),
                        ptr::null_mut(),
                        &mut rtype,
                        (&mut val as *mut u32).cast(),
                        &mut cb,
                    ) == 0
                        && rtype == REG_DWORD
                    {
                        Some(val)
                    } else {
                        None
                    }
                };
                if read_dword("CursorIndicator").is_some_and(|v| v > 0)
                    || read_dword("CursorSize").is_some_and(|v| v > 1)
                    || read_dword("CursorType").is_some_and(|v| v > 1)
                {
                    sw = true;
                }
                let _ = RegCloseKey(hkey);
            }
        }
    }
    CACHE_VAL.store(sw, Ordering::Relaxed);
    CACHE_MS.store(now.max(1), Ordering::Relaxed);
    sw
}

unsafe fn draw_cursor_on_hdc(
    hdc: *mut c_void,
    mon_origin_x: i32,
    mon_origin_y: i32,
    mon_w: i32,
    mon_h: i32,
) {
    if hdc.is_null() {
        return;
    }
    unsafe {
        let mut ci = CURSORINFO {
            cb_size: size_of::<CURSORINFO>() as u32,
            flags: 0,
            h_cursor: ptr::null_mut(),
            pt_screen_pos: POINT { x: 0, y: 0 },
        };
        if GetCursorInfo(&mut ci) == 0
            || (ci.flags & 0x0000_0003) == 0
            || ci.h_cursor.is_null()
        {
            return;
        }
        let (hx, hy) = cursor_hotspot_win32(ci.h_cursor);
        let draw_x64 =
            i64::from(ci.pt_screen_pos.x) - i64::from(mon_origin_x) - i64::from(hx);
        let draw_y64 =
            i64::from(ci.pt_screen_pos.y) - i64::from(mon_origin_y) - i64::from(hy);
        if draw_x64 >= i64::from(mon_w)
            || draw_y64 >= i64::from(mon_h)
            || draw_x64 <= -256
            || draw_y64 <= -256
        {
            return;
        }
        let _ = DrawIconEx(
            hdc,
            draw_x64 as i32,
            draw_y64 as i32,
            ci.h_cursor,
            0,
            0,
            0,
            ptr::null_mut(),
            DI_NORMAL,
        );
    }
}

/// Computes `(draw_x, draw_y, draw_w, draw_h)` in output-frame pixels (`out_w x out_h`) for a
/// Win32 cursor at virtual-desktop `pt_screen` over `monitor` (including negative `origin_x` /
/// `origin_y` monitors and proportionally downscaled 4K / ultrawide capture frames).
fn compute_scaled_cursor_draw_params(
    pt_screen_x: i32,
    pt_screen_y: i32,
    monitor: &DesktopMonitorInfo,
    out_w: u32,
    out_h: u32,
    hot_and_dims: (i32, i32, i32, i32),
    patch_dim: i32,
) -> Option<(i32, i32, i32, i32)> {
    let (hx, hy, cur_w, cur_h) = hot_and_dims;
    let tip_mon_x = i64::from(pt_screen_x) - i64::from(monitor.origin_x);
    let tip_mon_y = i64::from(pt_screen_y) - i64::from(monitor.origin_y);
    let mon_w = i64::from(monitor.width.max(1));
    let mon_h = i64::from(monitor.height.max(1));
    if tip_mon_x < -256 || tip_mon_y < -256 || tip_mon_x > mon_w + 256 || tip_mon_y > mon_h + 256
    {
        return None;
    }

    let unscaled = out_w == monitor.width && out_h == monitor.height;
    let tip_out_x = if unscaled {
        tip_mon_x
    } else {
        (tip_mon_x * i64::from(out_w) + mon_w / 2).div_euclid(mon_w)
    };
    let tip_out_y = if unscaled {
        tip_mon_y
    } else {
        (tip_mon_y * i64::from(out_h) + mon_h / 2).div_euclid(mon_h)
    };

    let (draw_w, draw_h, eff_hx, eff_hy) = if !unscaled && cur_w > 0 && cur_h > 0 {
        let dw = (((i64::from(cur_w) * i64::from(out_w) + mon_w / 2) / mon_w) as i32)
            .clamp(12, patch_dim);
        let dh = (((i64::from(cur_h) * i64::from(out_h) + mon_h / 2) / mon_h) as i32)
            .clamp(12, patch_dim);
        let shx = ((i64::from(hx.max(0)) * i64::from(dw) + i64::from(cur_w) / 2)
            / i64::from(cur_w)) as i32;
        let shy = ((i64::from(hy.max(0)) * i64::from(dh) + i64::from(cur_h) / 2)
            / i64::from(cur_h)) as i32;
        (dw, dh, shx, shy)
    } else {
        (0, 0, hx.max(0), hy.max(0))
    };

    let draw_x64 = tip_out_x - i64::from(eff_hx);
    let draw_y64 = tip_out_y - i64::from(eff_hy);
    if draw_x64 >= i64::from(out_w)
        || draw_y64 >= i64::from(out_h)
        || draw_x64 <= -i64::from(patch_dim)
        || draw_y64 <= -i64::from(patch_dim)
    {
        return None;
    }
    Some((draw_x64 as i32, draw_y64 as i32, draw_w, draw_h))
}

fn draw_cursor_onto_rgba(
    monitor: &DesktopMonitorInfo,
    out_w: u32,
    out_h: u32,
    rgba: &mut [u8],
) {
    const PATCH_DIM: i32 = 128;
    if out_w < 16 || out_h < 16 {
        return;
    }
    let Some(expected) = (out_w as usize)
        .checked_mul(out_h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return;
    };
    if rgba.len() < expected {
        return;
    }
    unsafe {
        let mut ci = CURSORINFO {
            cb_size: size_of::<CURSORINFO>() as u32,
            flags: 0,
            h_cursor: ptr::null_mut(),
            pt_screen_pos: POINT { x: 0, y: 0 },
        };
        if GetCursorInfo(&mut ci) == 0
            || (ci.flags & 0x0000_0003) == 0
            || ci.h_cursor.is_null()
        {
            return;
        }
        // Reject cursors on distant monitors in 64-bit space BEFORE querying ICONINFO or locking GDI!
        let tip_dx = i64::from(ci.pt_screen_pos.x) - i64::from(monitor.origin_x);
        let tip_dy = i64::from(ci.pt_screen_pos.y) - i64::from(monitor.origin_y);
        if tip_dx < -256
            || tip_dy < -256
            || tip_dx > i64::from(monitor.width) + 256
            || tip_dy > i64::from(monitor.height) + 256
        {
            return;
        }
        thread_local! {
            static TLS_CURSOR_HOT_DIMS: std::cell::Cell<(usize, (i32, i32, i32, i32))> =
                const { std::cell::Cell::new((0, (0, 0, 32, 32))) };
        }
        let hcur_key = ci.h_cursor as usize;
        let hot_and_dims = TLS_CURSOR_HOT_DIMS.with(|c| {
            let (cached_h, cached_v) = c.get();
            if cached_h == hcur_key && cached_h != 0 {
                cached_v
            } else {
                let fresh = cursor_hotspot_and_dims_win32(ci.h_cursor);
                c.set((hcur_key, fresh));
                fresh
            }
        });
        let Some((draw_x, draw_y, draw_w, draw_h)) = compute_scaled_cursor_draw_params(
            ci.pt_screen_pos.x,
            ci.pt_screen_pos.y,
            monitor,
            out_w,
            out_h,
            hot_and_dims,
            PATCH_DIM,
        ) else {
            return;
        };

        let px0 = draw_x.max(0);
        let py0 = draw_y.max(0);
        let px1 = draw_x.saturating_add(PATCH_DIM).min(out_w as i32);
        let py1 = draw_y.saturating_add(PATCH_DIM).min(out_h as i32);
        if px1 <= px0 || py1 <= py0 {
            return;
        }
        let copy_w = (px1 - px0).min(PATCH_DIM) as usize;
        let copy_h = (py1 - py0).min(PATCH_DIM) as usize;

        let patch_lock = WIN_CURSOR_PATCH_CACHE
            .get_or_init(|| std::sync::Mutex::new(WinGdiCaptureCache::empty()));
        let Ok(mut patch) = patch_lock.lock() else {
            return;
        };
        let screen_dc = GetDC(ptr::null_mut());
        if screen_dc.is_null() {
            return;
        }
        let surf_ok = patch.ensure_surface(screen_dc, PATCH_DIM, PATCH_DIM);
        let _ = ReleaseDC(ptr::null_mut(), screen_dc);
        if !surf_ok || patch.bits.is_null() {
            return;
        }

        let patch_bytes = std::slice::from_raw_parts_mut(
            patch.bits as *mut u8,
            (PATCH_DIM as usize) * (PATCH_DIM as usize) * 4,
        );
        let out_stride = (out_w as usize) * 4;
        let patch_stride = (PATCH_DIM as usize) * 4;
        for row in 0..copy_h {
            let src_off = ((py0 as usize) + row) * out_stride + (px0 as usize) * 4;
            let dst_off = row * patch_stride;
            super::bgra_to_rgba_u32(
                &rgba[src_off..src_off + copy_w * 4],
                &mut patch_bytes[dst_off..dst_off + copy_w * 4],
            );
        }
        let _ = DrawIconEx(
            patch.mem_dc,
            draw_x - px0,
            draw_y - py0,
            ci.h_cursor,
            draw_w,
            draw_h,
            0,
            ptr::null_mut(),
            DI_NORMAL,
        );
        for row in 0..copy_h {
            let src_off = row * patch_stride;
            let dst_off = ((py0 as usize) + row) * out_stride + (px0 as usize) * 4;
            super::bgra_to_rgba_u32(
                &patch_bytes[src_off..src_off + copy_w * 4],
                &mut rgba[dst_off..dst_off + copy_w * 4],
            );
        }
    }
}

// ========================================================================
// Tier-1 Windows DXGI Desktop Duplication (<0.5ms GPU flip-queue capture
// up to 144Hz+, zero CPU on static desktop, with hardware-cursor vs DWM
// software-cursor auto-detection so controllers NEVER show two cursors!)
// ========================================================================
enum DxgiCaptureOutcome {
    Frame(u32, u32, Vec<u8>),
    GpuFrame(u32, u32, kuku_remote::win_enc::SharedD3d11BgraTexture),
    Unchanged,
    FallbackGdi,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DxgiLossReason {
    None,
    ModeOrTopologyChanged,
    DesktopSwitched,
    TransientError,
}

struct DxgiFrameReleaseGuard<'a>(&'a windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication);
impl Drop for DxgiFrameReleaseGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ReleaseFrame();
        }
    }
}

struct D3d11StagingMapGuard<'a> {
    context: &'a windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    texture: &'a windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    subresource: u32,
}
impl Drop for D3d11StagingMapGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            self.context.Unmap(self.texture, self.subresource);
        }
    }
}

struct WinDxgiDuplicator {
    monitor_id: String,
    native_id: u64,
    origin_x: i32,
    origin_y: i32,
    width: u32,
    height: u32,
    rotation: i32,
    output_rotation: i32,
    adapter_name: String,
    // Declare dependent child COM objects BEFORE `device`/`output`/`factory` so Rust's
    // top-to-bottom field drop order never releases a parent COM device/output ahead of children.
    staging: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>,
    duplication: windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    output: windows::Win32::Graphics::Dxgi::IDXGIOutput,
    factory: windows::Win32::Graphics::Dxgi::IDXGIFactory1,
    uses_shared_device: bool,
    staging_w: u32,
    staging_h: u32,
    staging_fmt: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    last_row_pitch: usize,
    last_fmt_raw: i32,
    hdr_params: WinHdrTonemapParams,
    ccd_target: Option<(u32, i32, u32)>,
    output_color_space_raw: i32,
    last_hdr_refresh_ms: u64,
    hw_pointer_visible: bool,
    saw_hw_pointer: bool,
    sw_cursor_observed: bool,
    sw_cursor_hidden_streak: u8,
    last_desktop_present_ms: u64,
    last_want_cursor: bool,
    emitted_initial: bool,
    staging_seeded: bool,
    last_acquire_hr: i32,
    last_topology_check_ms: u64,
    last_gpu_move_delta: Option<(i16, i16)>,
    staging_mirror_rgba: Vec<u8>,
    meta_scratch: Vec<u64>,
}

/// Updates ONLY the dirty sub-rectangle `dbox` of an unscaled SDR 8-bit `staging_mirror_rgba`
/// mirror across slow PCIe USWC GPU staging memory, avoiding full-frame 15–33 MB readbacks on
/// 2K/4K desktops whenever DXGI `CopySubresourceRegion` updated `<= 65%` of the frame.
#[allow(unsafe_op_in_unsafe_fn, clippy::too_many_arguments)]
unsafe fn update_d3d11_partial_box_mirror(
    base: *const u8,
    pitch: usize,
    src_w: u32,
    src_h: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    max_h: u32,
    hdr: WinHdrTonemapParams,
    dbox: windows::Win32::Graphics::Direct3D11::D3D11_BOX,
    mirror: &mut [u8],
) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    };
    if base.is_null() || hdr.is_hdr || src_w < 16 || src_h < 16 {
        return None;
    }
    let is_bgra8 = format == DXGI_FORMAT_B8G8R8A8_UNORM || format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB;
    let is_rgba8 = format == DXGI_FORMAT_R8G8B8A8_UNORM || format == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
    if !is_bgra8 && !is_rgba8 {
        return None;
    }
    let (dst_w, dst_h) = kuku_remote::h264_vt::compute_scaled_even_dims(src_w, src_h, max_h);
    if dst_w != src_w || dst_h != src_h {
        return None;
    }
    let dst_row_bytes = (src_w as usize).checked_mul(4)?;
    if pitch < dst_row_bytes {
        return None;
    }
    let total_bytes = dst_row_bytes.checked_mul(src_h as usize)?;
    if mirror.len() != total_bytes {
        return None;
    }

    let y0 = dbox.top.min(src_h) as usize;
    let y1 = dbox.bottom.min(src_h) as usize;
    let x0 = (dbox.left.min(src_w) as usize) & !3;
    let x1 = ((dbox.right.min(src_w) as usize) + 3) & !3;
    let x1 = x1.min(src_w as usize);
    if y1 <= y0 || x1 <= x0 {
        return None;
    }
    let span_off = x0 * 4;
    let span_bytes = (x1 - x0) * 4;

    #[cfg(target_arch = "x86_64")]
    let has_sse41 = std::arch::is_x86_feature_detected!("sse4.1");

    for y in y0..y1 {
        let src_ptr = unsafe { base.add(y * pitch + span_off) };
        let dst_off = y * dst_row_bytes + span_off;
        let dst_slice = &mut mirror[dst_off..dst_off + span_bytes];
        if is_bgra8 {
            #[cfg(target_arch = "x86_64")]
            if has_sse41 {
                unsafe { stream_bgra_to_rgba_row_sse41(src_ptr, dst_slice) };
                continue;
            }
            let src_slice = unsafe { std::slice::from_raw_parts(src_ptr, span_bytes) };
            super::bgra_to_rgba_u32(src_slice, dst_slice);
        } else {
            #[cfg(target_arch = "x86_64")]
            if has_sse41 {
                unsafe { stream_copy_uswc_row_sse41(src_ptr, dst_slice) };
                continue;
            }
            let src_slice = unsafe { std::slice::from_raw_parts(src_ptr, span_bytes) };
            dst_slice.copy_from_slice(src_slice);
        }
    }
    let mut out = take_pooled_rgba_vec(total_bytes);
    out.copy_from_slice(mirror);
    Some((src_w, src_h, out))
}

// SAFETY: Exclusively owned by a single VBlank worker thread or UAC helper thread.
unsafe impl Send for WinDxgiDuplicator {}

/// Computes a conservative clamped bounding box covering all DXGI move (source + dest) and dirty
/// rectangles for partial GPU->Staging `CopySubresourceRegion`, plus the largest hardware DWM
/// `DXGI_OUTDUPL_MOVE_RECT` translation delta `(dx, dy)` (when area >= 64x64) as a zero-search
/// `MoveRect` hint for KuKu-GFX.
/// Returns `(None, move_delta)` if the dirty box covers > 65% of the output texture so the caller
/// falls back to `CopyResource` while still retaining the DWM GPU move delta hint.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn try_compute_dxgi_dirty_box(
    duplication: &windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
    meta_scratch: &mut Vec<u64>,
    meta_bytes: u32,
    w: u32,
    h: u32,
) -> (Option<windows::Win32::Graphics::Direct3D11::D3D11_BOX>, Option<(i16, i16)>) {
    use windows::Win32::Foundation::RECT as WIN_RECT;
    use windows::Win32::Graphics::Direct3D11::D3D11_BOX;
    use windows::Win32::Graphics::Dxgi::DXGI_OUTDUPL_MOVE_RECT;

    let need = meta_bytes as usize;
    if need == 0 || need > 32_768 || w == 0 || h == 0 {
        return (None, None);
    }
    let cap_need = need + 64;
    let words_need = cap_need.div_ceil(8);
    if meta_scratch.len() < words_need {
        meta_scratch.resize(words_need, 0);
    }
    let scratch_byte_len = meta_scratch.len() * 8;
    let scratch_base_ptr = meta_scratch.as_mut_ptr() as *mut u8;

    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    let mut best_move_area: u64 = 0;
    let mut best_move_delta: Option<(i16, i16)> = None;
    let mut expand = |l: i32, t: i32, r: i32, b: i32| {
        if r <= l || b <= t {
            return;
        }
        min_x = min_x.min((l as i64).saturating_sub(4));
        min_y = min_y.min((t as i64).saturating_sub(4));
        max_x = max_x.max((r as i64).saturating_add(4));
        max_y = max_y.max((b as i64).saturating_add(4));
    };

    let move_size = std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>();
    let dirty_size = std::mem::size_of::<WIN_RECT>();
    let mut move_req: u32 = 0;
    let mut offset_bytes: usize = 0;
    if move_size > 0 && scratch_byte_len >= move_size {
        let cap_bytes = (scratch_byte_len / move_size) * move_size;
        if duplication
            .GetFrameMoveRects(
                cap_bytes as u32,
                scratch_base_ptr as *mut DXGI_OUTDUPL_MOVE_RECT,
                &mut move_req,
            )
            .is_err()
        {
            return (None, None);
        }
        let used = (move_req as usize).min(cap_bytes);
        let count = used / move_size;
        let moves = std::slice::from_raw_parts(
            scratch_base_ptr as *const DXGI_OUTDUPL_MOVE_RECT,
            count,
        );
        for mv in moves {
            let dr = mv.DestinationRect;
            let mw = dr.right.saturating_sub(dr.left);
            let mh = dr.bottom.saturating_sub(dr.top);
            if mw >= 64 && mh >= 64 {
                let area = (mw as u64).saturating_mul(mh as u64);
                let dx = dr.left.saturating_sub(mv.SourcePoint.x);
                let dy = dr.top.saturating_sub(mv.SourcePoint.y);
                if (dx != 0 || dy != 0)
                    && area > best_move_area
                    && let (Ok(dx16), Ok(dy16)) = (i16::try_from(dx), i16::try_from(dy))
                {
                    best_move_area = area;
                    best_move_delta = Some((dx16, dy16));
                }
            }
            expand(dr.left, dr.top, dr.right, dr.bottom);
            expand(
                mv.SourcePoint.x,
                mv.SourcePoint.y,
                mv.SourcePoint.x.saturating_add(mw),
                mv.SourcePoint.y.saturating_add(mh),
            );
        }
        offset_bytes = (used + std::mem::align_of::<WIN_RECT>() - 1)
            & !(std::mem::align_of::<WIN_RECT>() - 1);
    }

    let mut dirty_req: u32 = 0;
    if offset_bytes < scratch_byte_len && scratch_byte_len - offset_bytes >= dirty_size {
        let avail = ((scratch_byte_len - offset_bytes) / dirty_size) * dirty_size;
        let dirty_ptr = scratch_base_ptr.add(offset_bytes) as *mut WIN_RECT;
        if duplication
            .GetFrameDirtyRects(avail as u32, dirty_ptr, &mut dirty_req)
            .is_err()
        {
            return (None, best_move_delta);
        }
        let used = (dirty_req as usize).min(avail);
        let count = used / dirty_size;
        let rects = std::slice::from_raw_parts(dirty_ptr as *const WIN_RECT, count);
        for r in rects {
            expand(r.left, r.top, r.right, r.bottom);
        }
    } else if move_req == 0 {
        return (None, best_move_delta);
    }

    if min_x >= max_x || min_y >= max_y {
        return (None, best_move_delta);
    }
    let left = min_x.clamp(0, w as i64) as u32;
    let top = min_y.clamp(0, h as i64) as u32;
    let right = max_x.clamp(0, w as i64) as u32;
    let bottom = max_y.clamp(0, h as i64) as u32;
    if right <= left || bottom <= top {
        return (None, best_move_delta);
    }
    let box_area = (right - left) as u64 * (bottom - top) as u64;
    let full_area = w as u64 * h as u64;
    if box_area == 0 || box_area > full_area.saturating_mul(65) / 100 {
        return (None, best_move_delta);
    }
    (
        Some(D3D11_BOX {
            left,
            top,
            front: 0,
            right,
            bottom,
            back: 1,
        }),
        best_move_delta,
    )
}

impl Drop for WinDxgiDuplicator {
    fn drop(&mut self) {
        self.staging = None;
        self.staging_mirror_rgba.clear();
        unsafe {
            if !self.uses_shared_device {
                self.context.ClearState();
            }
            self.context.Flush();
        }
    }
}

// The texture handoff below accepts only unrotated SDR. On other
// outputs AcquireNextFrame can stall NVENC on the same immediate context
// without ever handing it a texture. Keep the existing private-device
// fallback for those outputs, even when a pooled device is available.
fn dxgi_can_handoff_texture(hdr: bool, rotation: i32) -> bool {
    !hdr && rotation <= 1
}

impl WinDxgiDuplicator {
    fn try_create(
        monitor: &DesktopMonitorInfo,
        allow_cross_adapter_idd: bool,
        allow_software_warp: bool,
    ) -> Option<Self> {
        // DXGI 1.2 Desktop Duplication requires Windows 8+ (build >= 9200).
        if windows_build_number() < 9200 {
            return None;
        }
        use windows::core::Interface;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::{
            D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN,
        };
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
            ID3D11Device, ID3D11DeviceContext,
        };
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIOutput1,
            IDXGIOutputDuplication,
        };

        let target_dev_name = resolve_win_monitor_device(monitor)
            .map(|(_, k)| k)
            .filter(|s| !s.is_empty());
        let allow_fallback_output0 = target_dev_name.is_none()
            && monitor.native_id == 0
            && monitor.is_primary
            && monitor.origin_x == 0
            && monitor.origin_y == 0;

        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let mut matched_pair: Option<(
                windows::Win32::Graphics::Dxgi::IDXGIAdapter1,
                windows::Win32::Graphics::Dxgi::IDXGIOutput,
            )> = None;
            let mut fallback_match: Option<(
                windows::Win32::Graphics::Dxgi::IDXGIAdapter1,
                windows::Win32::Graphics::Dxgi::IDXGIOutput,
            )> = None;
            let mut adapter_idx = 0u32;
            'adapter_loop: while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
                adapter_idx += 1;
                let mut out_idx = 0u32;
                while let Ok(output) = adapter.EnumOutputs(out_idx) {
                    out_idx += 1;
                    let Ok(desc) = output.GetDesc() else {
                        continue;
                    };
                    if !desc.AttachedToDesktop.as_bool() {
                        continue;
                    }
                    let dev_end = desc
                        .DeviceName
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.DeviceName.len());
                    let out_dev_name = String::from_utf16_lossy(&desc.DeviceName[..dev_end]);
                    let mon_handle = desc.Monitor.0 as usize as u64;
                    let exact_match = (monitor.native_id != 0 && mon_handle == monitor.native_id)
                        || target_dev_name
                            .as_deref()
                            .is_some_and(|td| out_dev_name.eq_ignore_ascii_case(td))
                        || (target_dev_name.is_none()
                            && desc.DesktopCoordinates.left == monitor.origin_x
                            && desc.DesktopCoordinates.top == monitor.origin_y);
                    if exact_match {
                        matched_pair = Some((adapter.clone(), output));
                        break 'adapter_loop;
                    }
                    if allow_fallback_output0 && fallback_match.is_none() {
                        fallback_match = Some((adapter.clone(), output));
                    }
                }
            }
            let (adapter, output) = matched_pair.or(fallback_match)?;
            let ad_desc_opt = adapter.GetDesc1().ok();
            let is_warp_adapter = ad_desc_opt
                .as_ref()
                .is_some_and(is_pure_software_warp_adapter_desc);
            let is_virtual_adapter = ad_desc_opt
                .as_ref()
                .is_some_and(is_indirect_or_virtual_adapter_desc);
            if !allow_software_warp && is_warp_adapter {
                return None;
            }
            if !allow_cross_adapter_idd && is_virtual_adapter {
                return None;
            }
            let adapter_base: IDXGIAdapter = adapter.cast().ok()?;
            let output1: IDXGIOutput1 = output.cast().ok()?;
            let out_desc_opt = output.GetDesc().ok();
            let output_rotation = out_desc_opt
                .as_ref()
                .map(|d| d.Rotation.0)
                .unwrap_or(1);
            let out_dev_name = out_desc_opt.as_ref().and_then(|d| {
                let end = d
                    .DeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(d.DeviceName.len());
                let s = String::from_utf16_lossy(&d.DeviceName[..end]);
                if s.is_empty() { None } else { Some(s) }
            });
            let hdr_dev_key = target_dev_name.as_deref().or(out_dev_name.as_deref());
            let (hdr_params, ccd_target) =
                query_windows_monitor_hdr_info(hdr_dev_key, Some(&output));
            let output_color_space_raw = output
                .cast::<windows::Win32::Graphics::Dxgi::IDXGIOutput6>()
                .ok()
                .and_then(|out6| out6.GetDesc1().ok())
                .map(|d| d.ColorSpace.0)
                .unwrap_or(-1);

            let try_dup_with = |opt_adapter: Option<&IDXGIAdapter>,
                                driver_type: D3D_DRIVER_TYPE|
             -> Option<(ID3D11Device, ID3D11DeviceContext, IDXGIOutputDuplication, bool)> {
                let mut device_opt: Option<ID3D11Device> = None;
                let mut context_opt: Option<ID3D11DeviceContext> = None;
                let mut uses_shared_device = false;
                if driver_type == D3D_DRIVER_TYPE_UNKNOWN
                    && dxgi_can_handoff_texture(hdr_params.is_hdr, output_rotation)
                    && let Some(ad) = opt_adapter
                    && let Ok(ad_desc) = ad.GetDesc()
                {
                    let luid = ((ad_desc.AdapterLuid.HighPart as u32 as u64) << 32)
                        | u64::from(ad_desc.AdapterLuid.LowPart);
                    if let Ok((sdev, sctx)) =
                        kuku_remote::win_enc::acquire_shared_d3d11_device_for_luid(luid)
                    {
                        device_opt = Some(sdev);
                        context_opt = Some(sctx);
                        uses_shared_device = true;
                    }
                }
                if device_opt.is_none() || context_opt.is_none() {
                    uses_shared_device = false;
                    D3D11CreateDevice(
                        opt_adapter,
                        driver_type,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device_opt),
                        None,
                        Some(&mut context_opt),
                    )
                    .ok()?;
                }
                let device = device_opt?;
                let context = context_opt?;
                let dup_formats = if hdr_params.is_hdr {
                    [
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT,
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R10G10B10A2_UNORM,
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
                    ]
                } else {
                    [
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R10G10B10A2_UNORM,
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT,
                    ]
                };
                let duplication = output
                    .cast::<windows::Win32::Graphics::Dxgi::IDXGIOutput5>()
                    .ok()
                    .and_then(|out5| out5.DuplicateOutput1(&device, 0, &dup_formats).ok())
                    .or_else(|| output1.DuplicateOutput(&device).ok())?;
                Some((device, context, duplication, uses_shared_device))
            };

            let mut active_adapter_name = ad_desc_opt
                .as_ref()
                .map(|d| {
                    let end = d
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(d.Description.len());
                    String::from_utf16_lossy(&d.Description[..end]).trim().to_owned()
                })
                .unwrap_or_else(|| "Unknown GPU".into());
            let skip_self_virtual =
                !allow_software_warp && allow_cross_adapter_idd && is_virtual_adapter;
            let mut dup_triple = if skip_self_virtual {
                None
            } else {
                try_dup_with(Some(&adapter_base), D3D_DRIVER_TYPE_UNKNOWN)
            };
            if dup_triple.is_none() && allow_cross_adapter_idd {
                if allow_software_warp {
                    dup_triple = try_dup_with(None, D3D_DRIVER_TYPE_HARDWARE);
                }
                if dup_triple.is_none() {
                    for cand_idx in 0..8u32 {
                        let Ok(cand) = factory.EnumAdapters1(cand_idx) else {
                            break;
                        };
                        let mut cand_name = String::new();
                        if let Ok(cand_desc) = cand.GetDesc1() {
                            if is_pure_software_warp_adapter_desc(&cand_desc) {
                                continue;
                            }
                            if !allow_software_warp
                                && is_indirect_or_virtual_adapter_desc(&cand_desc)
                            {
                                continue;
                            }
                            let end = cand_desc
                                .Description
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(cand_desc.Description.len());
                            cand_name = String::from_utf16_lossy(&cand_desc.Description[..end])
                                .trim()
                                .to_owned();
                        } else if !allow_software_warp {
                            continue;
                        }
                        if let Ok(cand_base) = cand.cast::<IDXGIAdapter>()
                            && let Some(triple) =
                                try_dup_with(Some(&cand_base), D3D_DRIVER_TYPE_UNKNOWN)
                        {
                            if !cand_name.is_empty() {
                                active_adapter_name = cand_name;
                            }
                            dup_triple = Some(triple);
                            break;
                        }
                    }
                }
                // On GPU-less Windows Servers / VMs running `MttVDD` (0 physical PCI GPUs), allow
                // a final attempt directly against the virtual adapter itself before falling back.
                if dup_triple.is_none() && skip_self_virtual && !is_warp_adapter {
                    dup_triple = try_dup_with(Some(&adapter_base), D3D_DRIVER_TYPE_UNKNOWN);
                }
            }
            let (device, context, duplication, uses_shared_device) = dup_triple?;
            let dupl_desc = duplication.GetDesc();
            let rotation = if dupl_desc.Rotation.0 != 0 {
                dupl_desc.Rotation.0
            } else {
                output_rotation.max(1)
            };
            let init_hw_pointer = !is_windows_software_cursor_likely();
            let init_want_cursor = super::is_cursor_capture_enabled();
            Some(Self {
                monitor_id: monitor.id.clone(),
                native_id: monitor.native_id,
                origin_x: monitor.origin_x,
                origin_y: monitor.origin_y,
                width: monitor.width,
                height: monitor.height,
                rotation,
                output_rotation,
                adapter_name: active_adapter_name,
                factory,
                uses_shared_device,
                output,
                device,
                context,
                duplication,
                staging: None,
                staging_w: 0,
                staging_h: 0,
                staging_fmt: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT::default(),
                last_row_pitch: 0,
                last_fmt_raw: 0,
                hdr_params,
                ccd_target,
                output_color_space_raw,
                last_hdr_refresh_ms: win_monotonic_ms(),
                hw_pointer_visible: init_hw_pointer,
                saw_hw_pointer: false,
                sw_cursor_observed: false,
                sw_cursor_hidden_streak: 0,
                last_desktop_present_ms: win_monotonic_ms(),
                last_want_cursor: init_want_cursor,
                emitted_initial: false,
                staging_seeded: false,
                last_acquire_hr: 0,
                last_topology_check_ms: win_monotonic_ms(),
                last_gpu_move_delta: None,
                staging_mirror_rgba: Vec::new(),
                meta_scratch: Vec::new(),
            })
        }
    }

    fn matches_monitor(&self, monitor: &DesktopMonitorInfo) -> bool {
        self.monitor_id == monitor.id
            && self.native_id == monitor.native_id
            && self.origin_x == monitor.origin_x
            && self.origin_y == monitor.origin_y
            && self.width == monitor.width
            && self.height == monitor.height
    }

    fn has_topology_or_bounds_changed(&self, check_factory_current: bool) -> bool {
        use windows::core::Interface;
        unsafe {
            if check_factory_current && !self.factory.IsCurrent().as_bool() {
                return true;
            }
            let Ok(desc) = self.output.GetDesc() else {
                return true;
            };
            if !desc.AttachedToDesktop.as_bool() {
                return true;
            }
            if let Ok(out6) = self
                .output
                .cast::<windows::Win32::Graphics::Dxgi::IDXGIOutput6>()
                && let Ok(desc1) = out6.GetDesc1()
                && desc1.ColorSpace.0 != self.output_color_space_raw
            {
                return true;
            }
            let w = (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(0) as u32;
            let h = (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(0) as u32;
            desc.DesktopCoordinates.left != self.origin_x
                || desc.DesktopCoordinates.top != self.origin_y
                || w != self.width
                || h != self.height
                || desc.Rotation.0 != self.output_rotation
        }
    }

    fn reemit_cached_staging_rgba(
        &self,
        monitor: &DesktopMonitorInfo,
        want_cursor: bool,
    ) -> Option<(u32, u32, Vec<u8>, u16)> {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC,
        };
        let staging = self.staging.as_ref()?;
        let (exp_staging_w, exp_staging_h) = if dxgi_rotation_swaps_axes(self.rotation) {
            (monitor.height, monitor.width)
        } else {
            (monitor.width, monitor.height)
        };
        if self.staging_w != exp_staging_w
            || self.staging_h != exp_staging_h
            || self.staging_w < 16
            || self.staging_h < 16
        {
            return None;
        }
        let t_readback = std::time::Instant::now();
        unsafe {
            let mut st_desc = D3D11_TEXTURE2D_DESC::default();
            staging.GetDesc(&mut st_desc);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .ok()?;
            let re_frame = {
                let _map_guard = D3d11StagingMapGuard {
                    context: &self.context,
                    texture: staging,
                    subresource: 0,
                };
                let raw_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Relaxed);
                let max_h = compute_win_capture_max_h_for_rotation(
                    st_desc.Width,
                    st_desc.Height,
                    self.rotation,
                    raw_max_h,
                );
                read_d3d11_mapped_to_rgba(
                    mapped.pData as *const u8,
                    mapped.RowPitch as usize,
                    st_desc.Width,
                    st_desc.Height,
                    st_desc.Format,
                    max_h,
                    self.hdr_params,
                )
            };
            let (mut out_w, mut out_h, mut rgba) = re_frame?;
            if matches!(self.rotation, 2..=4) {
                let (rw, rh, rotated) =
                    rotate_rgba_for_dxgi_mode(&rgba, out_w, out_h, self.rotation);
                return_pooled_rgba_vec(rgba);
                rgba = rotated;
                out_w = rw;
                out_h = rh;
            }
            let (cursor_showing, _, _) = query_win32_cursor_on_monitor(monitor);
            let cursor_baked_in_tex = cursor_showing && !self.hw_pointer_visible;
            if want_cursor && cursor_showing && !cursor_baked_in_tex {
                draw_cursor_onto_rgba(monitor, out_w, out_h, &mut rgba);
            }
            let tenths = (t_readback.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
            Some((out_w, out_h, rgba, tenths))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn capture_rgba(
        &mut self,
        monitor: &DesktopMonitorInfo,
        want_cursor: bool,
        wait_ms: u32,
        force_seed: bool,
        gpu_direct_dev_ptr: usize,
        need_cpu_rgba: bool,
        last_logged_tier: &mut u8,
    ) -> (DxgiCaptureOutcome, DxgiLossReason, u16) {
        use windows::core::Interface;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Texture2D,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
        use windows::Win32::Graphics::Dxgi::{
            DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_MODE_CHANGE_IN_PROGRESS,
            DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIResource,
        };

        self.last_gpu_move_delta = None;
        if let Some(target) = self.ccd_target {
            let now_ms = win_monotonic_ms();
            if now_ms.saturating_sub(self.last_hdr_refresh_ms) >= 1500 {
                self.last_hdr_refresh_ms = now_ms;
                if let Some(white_milli) = refresh_windows_sdr_white_level(target) {
                    self.hdr_params.sdr_white_milli = white_milli;
                }
            }
        }

        let eff_wait_ms = if force_seed {
            0
        } else if !self.emitted_initial {
            wait_ms.min(8)
        } else {
            wait_ms
        };

        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res_opt: Option<IDXGIResource> = None;
            match self
                .duplication
                .AcquireNextFrame(eff_wait_ms, &mut frame_info, &mut res_opt)
            {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    let now_topo_ms = win_monotonic_ms();
                    if should_clear_false_dxgi_sw_cursor_on_idle_move(
                        self.sw_cursor_observed,
                        is_windows_software_cursor_likely(),
                        now_topo_ms,
                        WIN_LAST_REMOTE_MOUSE_MOVE_MS.load(Ordering::Relaxed),
                        self.last_desktop_present_ms,
                    ) {
                        self.sw_cursor_observed = false;
                        self.sw_cursor_hidden_streak = 0;
                        self.hw_pointer_visible = true;
                        LAST_CAPTURE_EMBEDDED_CURSOR.store(false, Ordering::Release);
                    }
                    if now_topo_ms.saturating_sub(self.last_topology_check_ms) >= 1_500 {
                        self.last_topology_check_ms = now_topo_ms;
                        if self.has_topology_or_bounds_changed(false) {
                            return (
                                DxgiCaptureOutcome::Unchanged,
                                DxgiLossReason::ModeOrTopologyChanged,
                                0,
                            );
                        }
                    }
                    if force_seed || !self.emitted_initial {
                        if let Some((out_w, out_h, rgba, tenths)) =
                            self.reemit_cached_staging_rgba(monitor, want_cursor)
                        {
                            self.emitted_initial = true;
                            return (
                                DxgiCaptureOutcome::Frame(out_w, out_h, rgba),
                                DxgiLossReason::None,
                                tenths,
                            );
                        }
                        self.emitted_initial = true;
                        return (DxgiCaptureOutcome::FallbackGdi, DxgiLossReason::None, 0);
                    }
                    return (DxgiCaptureOutcome::Unchanged, DxgiLossReason::None, 0);
                }
                Err(e)
                    if e.code() == DXGI_ERROR_ACCESS_LOST
                        || e.code() == DXGI_ERROR_MODE_CHANGE_IN_PROGRESS =>
                {
                    self.last_acquire_hr = e.code().0;
                    let loss = if e.code() == DXGI_ERROR_MODE_CHANGE_IN_PROGRESS
                        || self.has_topology_or_bounds_changed(true)
                    {
                        DxgiLossReason::ModeOrTopologyChanged
                    } else if !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
                        && is_secure_desktop_active()
                    {
                        DxgiLossReason::DesktopSwitched
                    } else {
                        DxgiLossReason::TransientError
                    };
                    return (DxgiCaptureOutcome::FallbackGdi, loss, 0);
                }
                Err(e) => {
                    self.last_acquire_hr = e.code().0;
                    return (
                        DxgiCaptureOutcome::FallbackGdi,
                        DxgiLossReason::TransientError,
                        0,
                    );
                }
            }

            // Measure true GPU staging + SIMD swizzle duration AFTER VBlank kernel wait returns.
            let t_readback = std::time::Instant::now();
            let release_frame_guard = DxgiFrameReleaseGuard(&self.duplication);

            let now_frame_ms = win_monotonic_ms();
            let no_desktop_present =
                frame_info.LastPresentTime == 0 && frame_info.AccumulatedFrames == 0;
            if !no_desktop_present {
                self.last_desktop_present_ms = now_frame_ms;
            }
            let sw_likely = is_windows_software_cursor_likely();
            let last_switch_ms = WIN_LAST_MODE_SWITCH_MS.load(Ordering::Acquire);
            let in_mode_switch_grace =
                last_switch_ms > 0 && now_frame_ms.saturating_sub(last_switch_ms) < 1_500;
            let host_cloaked = WIN_CURSOR_CLOAKED_FLAG.load(Ordering::Acquire);
            let (cursor_showing, _cur_x, _cur_y) = query_win32_cursor_on_monitor(monitor);
            let (mut hw_vis, mut cursor_baked_in_tex) = update_dxgi_cursor_visibility(
                &mut self.saw_hw_pointer,
                &mut self.sw_cursor_observed,
                &mut self.sw_cursor_hidden_streak,
                frame_info.LastMouseUpdateTime,
                frame_info.PointerPosition.Visible.as_bool(),
                cursor_showing && !host_cloaked,
                sw_likely,
                !no_desktop_present,
                in_mode_switch_grace,
            );
            if no_desktop_present
                && should_clear_false_dxgi_sw_cursor_on_idle_move(
                    self.sw_cursor_observed,
                    sw_likely,
                    now_frame_ms,
                    WIN_LAST_REMOTE_MOUSE_MOVE_MS.load(Ordering::Relaxed),
                    self.last_desktop_present_ms,
                )
            {
                self.sw_cursor_observed = false;
                self.sw_cursor_hidden_streak = 0;
                hw_vis = true;
                cursor_baked_in_tex = false;
            }
            self.hw_pointer_visible = hw_vis;
            LAST_CAPTURE_EMBEDDED_CURSOR
                .store(!want_cursor && cursor_baked_in_tex, Ordering::Release);

            let cursor_mode_toggled = want_cursor != self.last_want_cursor;
            self.last_want_cursor = want_cursor;

            // Exact no-desktop-present check: skip GPU CopyResource when neither LastPresentTime
            // nor AccumulatedFrames indicates a desktop composition update.
            if no_desktop_present {
                let need_cursor_recomposite = !cursor_baked_in_tex
                    && ((want_cursor && cursor_showing && frame_info.LastMouseUpdateTime != 0)
                        || cursor_mode_toggled);
                if (need_cursor_recomposite || force_seed || !self.emitted_initial)
                    && self.staging_seeded
                    && let Some(ref staging) = self.staging
                {
                    let mut st_desc = D3D11_TEXTURE2D_DESC::default();
                    staging.GetDesc(&mut st_desc);
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    let re_frame = if self
                        .context
                        .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                        .is_ok()
                    {
                        let _map_guard = D3d11StagingMapGuard {
                            context: &self.context,
                            texture: staging,
                            subresource: 0,
                        };
                        let raw_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Relaxed);
                        let max_h = compute_win_capture_max_h_for_rotation(
                            st_desc.Width,
                            st_desc.Height,
                            self.rotation,
                            raw_max_h,
                        );
                        read_d3d11_mapped_to_rgba(
                            mapped.pData as *const u8,
                            mapped.RowPitch as usize,
                            st_desc.Width,
                            st_desc.Height,
                            st_desc.Format,
                            max_h,
                            self.hdr_params,
                        )
                        // `_map_guard` drops HERE -> `Unmap(staging, 0)` strictly precedes `ReleaseFrame()`!
                    } else {
                        None
                    };
                    if let Some((mut out_w, mut out_h, mut rgba)) = re_frame {
                        drop(res_opt);
                        drop(release_frame_guard);
                        if matches!(self.rotation, 2..=4)
                        || out_w != self.staging_w
                        || out_h != self.staging_h
                    {
                        self.last_gpu_move_delta = None;
                    }
                    if matches!(self.rotation, 2..=4) {
                            let (rw, rh, rotated) =
                                rotate_rgba_for_dxgi_mode(&rgba, out_w, out_h, self.rotation);
                            return_pooled_rgba_vec(rgba);
                            rgba = rotated;
                            out_w = rw;
                            out_h = rh;
                        }
                        if want_cursor && cursor_showing && !cursor_baked_in_tex {
                            draw_cursor_onto_rgba(monitor, out_w, out_h, &mut rgba);
                        }
                        self.emitted_initial = true;
                        let tenths =
                            (t_readback.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
                        return (
                            DxgiCaptureOutcome::Frame(out_w, out_h, rgba),
                            DxgiLossReason::None,
                            tenths,
                        );
                    }
                }
                if cursor_baked_in_tex && frame_info.LastMouseUpdateTime != 0 {
                    self.staging_seeded = false;
                    self.staging_mirror_rgba.clear();
                }
                drop(res_opt);
                drop(release_frame_guard);
                if force_seed || !self.emitted_initial {
                    self.emitted_initial = true;
                    return (DxgiCaptureOutcome::FallbackGdi, DxgiLossReason::None, 0);
                }
                return (DxgiCaptureOutcome::Unchanged, DxgiLossReason::None, 0);
            }

            let needs_sw_cursor_draw = want_cursor && cursor_showing && !cursor_baked_in_tex;
            let allow_gpu_only = !need_cpu_rgba
                && gpu_direct_dev_ptr != 0
                && self.device.as_raw() as usize == gpu_direct_dev_ptr
                && dxgi_can_handoff_texture(self.hdr_params.is_hdr, self.rotation)
                && !needs_sw_cursor_draw;
            if allow_gpu_only
                && let Some(res) = res_opt.as_ref()
                && let Ok(src_tex) = res.cast::<ID3D11Texture2D>()
            {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                src_tex.GetDesc(&mut desc);
                if desc.Width >= 16
                    && desc.Height >= 16
                    && desc.Format
                        == windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM
                    && let Ok(shared_tex) =
                        kuku_remote::win_enc::SharedD3d11BgraTexture::acquire_or_create(
                            &self.device,
                            desc.Width,
                            desc.Height,
                        )
                {
                    let gpu_move_delta = if frame_info.TotalMetadataBufferSize > 0
                        && frame_info.TotalMetadataBufferSize <= 32_768
                        && (!cursor_baked_in_tex || frame_info.LastMouseUpdateTime == 0)
                        && !cursor_mode_toggled
                    {
                        try_compute_dxgi_dirty_box(
                            &self.duplication,
                            &mut self.meta_scratch,
                            frame_info.TotalMetadataBufferSize,
                            desc.Width,
                            desc.Height,
                        )
                        .1
                    } else {
                        None
                    };
                    self.last_gpu_move_delta = gpu_move_delta;
                    self.context.CopyResource(shared_tex.texture(), &src_tex);
                    self.context.Flush();
                    self.staging_w = desc.Width;
                    self.staging_h = desc.Height;
                    self.last_fmt_raw = desc.Format.0;
                    self.emitted_initial = true;
                    drop(src_tex);
                    drop(res_opt);
                    drop(release_frame_guard);
                    log_win_capture_tier_once(
                        last_logged_tier,
                        1,
                        &format!(
                            "windows vblank capture active tier=DXGI-GPU-ZeroCopy monitor={} adapter=\"{}\" src={}x{} fmt={}",
                            monitor.id, self.adapter_name, desc.Width, desc.Height, desc.Format.0
                        ),
                    );
                    let tenths =
                        (t_readback.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
                    return (
                        DxgiCaptureOutcome::GpuFrame(desc.Width, desc.Height, shared_tex),
                        DxgiLossReason::None,
                        tenths,
                    );
                }
            }

            let staged_info = (|| -> Option<(
                u32,
                u32,
                windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
                Option<windows::Win32::Graphics::Direct3D11::D3D11_BOX>,
            )> {
                let res = res_opt.take()?;
                let src_tex: ID3D11Texture2D = res.cast().ok()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                src_tex.GetDesc(&mut desc);
                let w = desc.Width;
                let h = desc.Height;
                if w == 0 || h == 0 {
                    return None;
                }
                let mut staging_recreated = false;
                if self.staging.is_none()
                    || self.staging_w != w
                    || self.staging_h != h
                    || self.staging_fmt != desc.Format
                {
                    let staging_desc = D3D11_TEXTURE2D_DESC {
                        Width: w,
                        Height: h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: desc.Format,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut st_opt: Option<ID3D11Texture2D> = None;
                    self.device
                        .CreateTexture2D(&staging_desc, None, Some(&mut st_opt))
                        .ok()?;
                    self.staging = st_opt;
                    self.staging_w = w;
                    self.staging_h = h;
                    self.staging_fmt = desc.Format;
                    self.staging_seeded = false;
                    self.staging_mirror_rgba.clear();
                    staging_recreated = true;
                }
                let staging = self.staging.as_ref()?;
                let (partial_box, gpu_move_delta) = if !staging_recreated
                    && self.staging_seeded
                    && frame_info.TotalMetadataBufferSize > 0
                    && frame_info.TotalMetadataBufferSize <= 32_768
                    && (!cursor_baked_in_tex || frame_info.LastMouseUpdateTime == 0)
                    && !cursor_mode_toggled
                {
                    try_compute_dxgi_dirty_box(
                        &self.duplication,
                        &mut self.meta_scratch,
                        frame_info.TotalMetadataBufferSize,
                        w,
                        h,
                    )
                } else {
                    (None, None)
                };
                self.last_gpu_move_delta = gpu_move_delta;
                if let Some(dbox) = partial_box {
                    self.context.CopySubresourceRegion(
                        staging,
                        0,
                        dbox.left,
                        dbox.top,
                        0,
                        &src_tex,
                        0,
                        Some(&dbox as *const _),
                    );
                } else {
                    self.context.CopyResource(staging, &src_tex);
                    self.staging_seeded = true;
                }
                drop(src_tex);
                Some((w, h, desc.Format, partial_box))
            })();

            // Release the DXGI Desktop Duplication frame IMMEDIATELY after GPU-to-staging
            // `CopyResource` so DWM never skips a VBlank waiting on synchronous `Map`/CPU readback.
            drop(res_opt);
            drop(release_frame_guard);

            let readback_opt = staged_info.and_then(|(w, h, fmt, partial_box)| {
                use windows::Win32::Graphics::Dxgi::Common::{
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
                    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                };
                let staging = self.staging.as_ref()?;
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .ok()?;
                let _map_guard = D3d11StagingMapGuard {
                    context: &self.context,
                    texture: staging,
                    subresource: 0,
                };
                let row_pitch = mapped.RowPitch as usize;
                let raw_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Relaxed);
                let max_h =
                    compute_win_capture_max_h_for_rotation(w, h, self.rotation, raw_max_h);
                if let Some(dbox) = partial_box
                    && let Some((ow, oh, buf)) = update_d3d11_partial_box_mirror(
                        mapped.pData as *const u8,
                        row_pitch,
                        w,
                        h,
                        fmt,
                        max_h,
                        self.hdr_params,
                        dbox,
                        &mut self.staging_mirror_rgba,
                    )
                {
                    return Some((ow, oh, buf, fmt.0, row_pitch));
                }
                let res = read_d3d11_mapped_to_rgba(
                    mapped.pData as *const u8,
                    row_pitch,
                    w,
                    h,
                    fmt,
                    max_h,
                    self.hdr_params,
                );
                match res {
                    Some((ow, oh, buf)) => {
                        let is_sdr_8bit = !self.hdr_params.is_hdr
                            && (fmt == DXGI_FORMAT_B8G8R8A8_UNORM
                                || fmt == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                                || fmt == DXGI_FORMAT_R8G8B8A8_UNORM
                                || fmt == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB);
                        if is_sdr_8bit && ow == w && oh == h {
                            if self.staging_mirror_rgba.len() != buf.len() {
                                self.staging_mirror_rgba.resize(buf.len(), 0);
                            }
                            self.staging_mirror_rgba.copy_from_slice(&buf);
                        } else {
                            self.staging_mirror_rgba.clear();
                        }
                        Some((ow, oh, buf, fmt.0, row_pitch))
                    }
                    None => {
                        self.staging_mirror_rgba.clear();
                        None
                    }
                }
            });

            match readback_opt {
                Some((mut out_w, mut out_h, mut rgba, fmt_raw, row_pitch)) => {
                    self.last_row_pitch = row_pitch;
                    self.last_fmt_raw = fmt_raw;
                    if matches!(self.rotation, 2..=4)
                        || out_w != self.staging_w
                        || out_h != self.staging_h
                    {
                        self.last_gpu_move_delta = None;
                    }
                    if matches!(self.rotation, 2..=4) {
                        let (rw, rh, rotated) =
                            rotate_rgba_for_dxgi_mode(&rgba, out_w, out_h, self.rotation);
                        return_pooled_rgba_vec(rgba);
                        rgba = rotated;
                        out_w = rw;
                        out_h = rh;
                    }
                    if want_cursor && cursor_showing && !cursor_baked_in_tex {
                        draw_cursor_onto_rgba(monitor, out_w, out_h, &mut rgba);
                    }
                    self.emitted_initial = true;
                    log_win_capture_tier_once(
                        last_logged_tier,
                        1,
                        &format!(
                            "windows vblank capture active tier=DXGI monitor={} adapter=\"{}\" src={}x{} out={out_w}x{out_h} rot={} pitch={row_pitch} fmt={fmt_raw} hdr={} white={} max_nits={} sw_cursor={cursor_baked_in_tex}",
                            monitor.id,
                            self.adapter_name,
                            self.staging_w,
                            self.staging_h,
                            self.rotation,
                            self.hdr_params.is_hdr,
                            self.hdr_params.sdr_white_milli,
                            self.hdr_params.max_luminance_nits
                        ),
                    );
                    let tenths =
                        (t_readback.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
                    (
                        DxgiCaptureOutcome::Frame(out_w, out_h, rgba),
                        DxgiLossReason::None,
                        tenths,
                    )
                }
                None => (DxgiCaptureOutcome::FallbackGdi, DxgiLossReason::None, 0),
            }
        }
    }
}

struct WinDxgiState {
    duplicator: Option<WinDxgiDuplicator>,
    created_at: Option<std::time::Instant>,
    last_init_fail: Option<std::time::Instant>,
    last_transient_log_ms: u64,
    loss_streak: u8,
    loss_monitor_id: String,
    prefer_wgc_monitor_id: Option<String>,
    last_frame_ms: u64,
    last_stall_probe_ms: u64,
    silent_stall_streak: u8,
    rebind_pending_log: bool,
    pending_post_stall_seed: bool,
}

fn dxgi_transient_fail_backoff(loss_streak: u8) -> std::time::Duration {
    match loss_streak {
        0 | 1 => std::time::Duration::from_secs(2),
        2 => std::time::Duration::from_secs(5),
        3 => std::time::Duration::from_secs(15),
        _ => std::time::Duration::from_secs(30),
    }
}

// ========================================================================
// Tier-2 Windows Graphics Capture (WGC, Win10 1903+ / Win11):
// DWM GPU capture fallback for IddCx virtual/indirect displays, Optimus
// cross-GPU topologies, or DXGI 4-instance limits, with an explicit
// `FrameArrived` event pump and 450ms active-input stall watchdog that
// seamlessly hands back to DXGI/GDI if a driver ever stalls `TryGetNextFrame`!
// ========================================================================
enum WgcCaptureResult {
    Outcome(DxgiCaptureOutcome),
    InitWedged,
    SuspectedStall,
    CursorHideFallback,
}

struct WinWgcCapturer {
    monitor_id: String,
    native_id: u64,
    origin_x: i32,
    origin_y: i32,
    // Declare dependent child COM/WinRT objects BEFORE `context`/`device` so Rust's
    // top-to-bottom field drop order always releases children before the D3D11 device.
    staging: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>,
    session: windows::Graphics::Capture::GraphicsCaptureSession,
    frame_pool: windows::Graphics::Capture::Direct3D11CaptureFramePool,
    d3d_winrt_dev: windows::Graphics::DirectX::Direct3D11::IDirect3DDevice,
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    uses_shared_device: bool,
    frame_arrived_token: i64,
    pool_w: i32,
    pool_h: i32,
    staging_w: u32,
    staging_h: u32,
    staging_fmt: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    hdr_params: WinHdrTonemapParams,
    ccd_target: Option<(u32, i32, u32)>,
    dev_key: Option<String>,
    pool_is_fp16: bool,
    last_hdr_refresh_ms: u64,
    cursor_capture_supported: bool,
    last_cursor_enabled: bool,
    pending_cursor_hide_since_ms: u64,
    created_ms: u64,
    last_frame_ms: u64,
    first_unanswered_input_ms: u64,
    emitted_frames: u64,
    last_hash: u64,
    has_hash: bool,
}

// SAFETY: Exclusively accessed behind `WIN_WGC_CACHE` global mutex.
unsafe impl Send for WinWgcCapturer {}

impl Drop for WinWgcCapturer {
    fn drop(&mut self) {
        let _ = self.frame_pool.RemoveFrameArrived(self.frame_arrived_token);
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
        let _ = self.d3d_winrt_dev.Close();
        self.staging = None;
        unsafe {
            if !self.uses_shared_device {
                self.context.ClearState();
            }
            self.context.Flush();
        }
    }
}

impl WinWgcCapturer {
    fn try_create(
        monitor: &DesktopMonitorInfo,
        want_cursor: bool,
        wake_signal: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    ) -> Option<Self> {
        use windows::core::Interface;
        use windows::Foundation::TypedEventHandler;
        use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
        use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
        use windows::Graphics::DirectX::DirectXPixelFormat;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
            ID3D11Device, ID3D11DeviceContext,
        };
        use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIDevice};
        use windows::Win32::Graphics::Gdi::HMONITOR;
        use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
        use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
        use windows::Win32::System::WinRT::{
            RO_INIT_MULTITHREADED, RoGetActivationFactory, RoInitialize,
        };

        if monitor.native_id == 0 || windows_build_number() < 18362 {
            return None;
        }
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            let mut device_opt: Option<ID3D11Device> = None;
            let mut context_opt: Option<ID3D11DeviceContext> = None;
            let mut uses_shared_device = false;
            if let Some(nv_luid) = kuku_remote::win_enc::preferred_nvenc_adapter_luid()
                && let Ok((sdev, sctx)) =
                    kuku_remote::win_enc::acquire_shared_d3d11_device_for_luid(nv_luid)
            {
                device_opt = Some(sdev);
                context_opt = Some(sctx);
                uses_shared_device = true;
            }
            if device_opt.is_none() || context_opt.is_none() {
                uses_shared_device = false;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device_opt),
                    None,
                    Some(&mut context_opt),
                )
                .ok()?;
            }
            let device = device_opt?;
            let context = context_opt?;
            let dxgi_dev: IDXGIDevice = device.cast().ok()?;
            if let Ok(dxgi_adapter) = dxgi_dev.GetAdapter()
                && let Ok(adapter1) = dxgi_adapter.cast::<IDXGIAdapter1>()
                && let Ok(desc) = adapter1.GetDesc1()
                && is_pure_software_warp_adapter_desc(&desc)
            {
                // Skip WGC on pure software WARP (`Microsoft Basic Render Driver`) on GPU-less
                // Windows Servers so virtual displays use <2ms system-RAM GDI `BitBlt` directly
                // instead of CPU WARP DWM composition competing with CPU H.264 encoding.
                return None;
            }
            let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev).ok()?;
            let d3d_winrt_dev: IDirect3DDevice = inspectable.cast().ok()?;

            let interop: IGraphicsCaptureItemInterop = RoGetActivationFactory(
                windows::core::h!("Windows.Graphics.Capture.GraphicsCaptureItem"),
            )
            .ok()?;
            let hmon = HMONITOR(monitor.native_id as usize as *mut c_void);
            let item: GraphicsCaptureItem = interop.CreateForMonitor(hmon).ok()?;
            let size = item.Size().ok()?;
            if size.Width <= 0 || size.Height <= 0 {
                return None;
            }
            let dev_key = resolve_win_monitor_device(monitor)
                .map(|(_, k)| k)
                .filter(|s| !s.is_empty());
            let (hdr_params, ccd_target) =
                query_windows_monitor_hdr_info(dev_key.as_deref(), None);
            let (frame_pool, pool_is_fp16) = if hdr_params.is_hdr {
                match Direct3D11CaptureFramePool::CreateFreeThreaded(
                    &d3d_winrt_dev,
                    DirectXPixelFormat::R16G16B16A16Float,
                    3,
                    size,
                ) {
                    Ok(pool) => (pool, true),
                    Err(_) => (
                        Direct3D11CaptureFramePool::CreateFreeThreaded(
                            &d3d_winrt_dev,
                            DirectXPixelFormat::B8G8R8A8UIntNormalized,
                            3,
                            size,
                        )
                        .ok()?,
                        false,
                    ),
                }
            } else {
                (
                    Direct3D11CaptureFramePool::CreateFreeThreaded(
                        &d3d_winrt_dev,
                        DirectXPixelFormat::B8G8R8A8UIntNormalized,
                        3,
                        size,
                    )
                    .ok()?,
                    false,
                )
            };
            // Subscribe a live `FrameArrived` handler that wakes our VBlank worker thread
            // immediately whenever DWM composites a new frame into `CreateFreeThreaded`!
            let arrived_handler = TypedEventHandler::<
                Direct3D11CaptureFramePool,
                windows::core::IInspectable,
            >::new(move |_pool, _args| {
                if let Ok(mut ready) = wake_signal.0.lock() {
                    *ready = true;
                    wake_signal.1.notify_all();
                }
                Ok(())
            });
            let frame_arrived_token = frame_pool.FrameArrived(&arrived_handler).ok()?;
            let session = frame_pool.CreateCaptureSession(&item).ok()?;
            let cursor_capture_supported = session.SetIsCursorCaptureEnabled(want_cursor).is_ok();
            let _ = session.SetIsBorderRequired(false);
            session.StartCapture().ok()?;
            let now_ms = win_monotonic_ms();

            Some(Self {
                monitor_id: monitor.id.clone(),
                native_id: monitor.native_id,
                origin_x: monitor.origin_x,
                origin_y: monitor.origin_y,
                device,
                context,
                uses_shared_device,
                d3d_winrt_dev,
                frame_pool,
                session,
                frame_arrived_token,
                pool_w: size.Width,
                pool_h: size.Height,
                staging: None,
                staging_w: 0,
                staging_h: 0,
                staging_fmt: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT::default(),
                hdr_params,
                ccd_target,
                dev_key,
                pool_is_fp16,
                last_hdr_refresh_ms: now_ms,
                cursor_capture_supported,
                last_cursor_enabled: want_cursor,
                pending_cursor_hide_since_ms: 0,
                created_ms: now_ms,
                last_frame_ms: now_ms,
                first_unanswered_input_ms: 0,
                emitted_frames: 0,
                last_hash: 0,
                has_hash: false,
            })
        }
    }

    fn matches_monitor(&self, monitor: &DesktopMonitorInfo) -> bool {
        self.monitor_id == monitor.id
            && self.native_id == monitor.native_id
            && self.origin_x == monitor.origin_x
            && self.origin_y == monitor.origin_y
    }

    fn capture_rgba(
        &mut self,
        want_cursor: bool,
        gpu_direct_dev_ptr: usize,
        need_cpu_rgba: bool,
        last_logged_tier: &mut u8,
    ) -> WgcCaptureResult {
        use windows::core::Interface;
        use windows::Graphics::DirectX::DirectXPixelFormat;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Texture2D,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
        use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;

        if want_cursor != self.last_cursor_enabled {
            let hid_cursor = self.last_cursor_enabled && !want_cursor;
            if self.cursor_capture_supported {
                let _ = self.session.SetIsCursorCaptureEnabled(want_cursor);
            }
            self.last_cursor_enabled = want_cursor;
            self.has_hash = false;
            self.pending_cursor_hide_since_ms = if hid_cursor {
                win_monotonic_ms().max(1)
            } else {
                0
            };
        }

        let now_ms_pre = win_monotonic_ms();
        if now_ms_pre.saturating_sub(self.last_hdr_refresh_ms) >= 1500 {
            self.last_hdr_refresh_ms = now_ms_pre;
            let new_hdr = if let Some(target) = self.ccd_target
                && let Some((is_hdr, white_milli)) = query_windows_ccd_hdr_by_target(target)
            {
                let mut updated = self.hdr_params;
                updated.is_hdr = is_hdr;
                updated.sdr_white_milli = white_milli;
                updated
            } else {
                let (queried, new_target) =
                    query_windows_monitor_hdr_info(self.dev_key.as_deref(), None);
                if new_target.is_some() {
                    self.ccd_target = new_target;
                }
                queried
            };
            if new_hdr != self.hdr_params {
                self.hdr_params = new_hdr;
                self.has_hash = false;
            }
            if new_hdr.is_hdr != self.pool_is_fp16 && self.pool_w > 0 && self.pool_h > 0 {
                let pool_size = windows::Graphics::SizeInt32 {
                    Width: self.pool_w,
                    Height: self.pool_h,
                };
                if new_hdr.is_hdr {
                    if self
                        .frame_pool
                        .Recreate(
                            &self.d3d_winrt_dev,
                            DirectXPixelFormat::R16G16B16A16Float,
                            3,
                            pool_size,
                        )
                        .is_ok()
                    {
                        self.pool_is_fp16 = true;
                    } else {
                        let _ = self.frame_pool.Recreate(
                            &self.d3d_winrt_dev,
                            DirectXPixelFormat::B8G8R8A8UIntNormalized,
                            3,
                            pool_size,
                        );
                        self.pool_is_fp16 = false;
                    }
                } else {
                    let _ = self.frame_pool.Recreate(
                        &self.d3d_winrt_dev,
                        DirectXPixelFormat::B8G8R8A8UIntNormalized,
                        3,
                        pool_size,
                    );
                    self.pool_is_fp16 = false;
                }
            }
        }

        let mut latest = self.frame_pool.TryGetNextFrame().ok();
        if latest.is_none() && !self.has_hash {
            for _ in 0..5 {
                std::thread::sleep(std::time::Duration::from_millis(4));
                latest = self.frame_pool.TryGetNextFrame().ok();
                if latest.is_some() {
                    break;
                }
            }
        }
        while let Ok(newer) = self.frame_pool.TryGetNextFrame() {
            if let Some(old) = latest.replace(newer) {
                let _ = old.Close();
            }
        }
        let now_ms = win_monotonic_ms();
        let Some(frame) = latest else {
            if self.pending_cursor_hide_since_ms != 0
                && now_ms.saturating_sub(self.pending_cursor_hide_since_ms) >= 50
            {
                self.pending_cursor_hide_since_ms = 0;
                self.has_hash = true;
                return WgcCaptureResult::CursorHideFallback;
            }
            // When `SetIsCursorCaptureEnabled(false)` (`last_cursor_enabled == false`, default
            // local-cursor mode), passive mouse hovering (`buttons == 0`) over static UI mutates 0
            // desktop pixels so WGC legitimately emits 0 frames. Only check visual/mutating input
            // (`WIN_LAST_VISUAL_INPUT_AT_MS`, 650ms window) in local-cursor mode!
            let (last_input, stall_ms) = if self.last_cursor_enabled {
                (WIN_LAST_INPUT_AT_MS.load(Ordering::Relaxed), 450u64)
            } else {
                (WIN_LAST_VISUAL_INPUT_AT_MS.load(Ordering::Relaxed), 650u64)
            };
            let input_active = last_input > 0 && now_ms.saturating_sub(last_input) <= stall_ms;
            if !input_active {
                self.first_unanswered_input_ms = 0;
            } else if self.first_unanswered_input_ms == 0 {
                self.first_unanswered_input_ms = now_ms;
            }
            let init_wedge =
                self.emitted_frames == 0 && now_ms.saturating_sub(self.created_ms) >= 800;
            let active_stall = input_active
                && self.first_unanswered_input_ms > 0
                && now_ms.saturating_sub(self.first_unanswered_input_ms) >= stall_ms
                && now_ms.saturating_sub(self.last_frame_ms) >= stall_ms;
            if init_wedge {
                return WgcCaptureResult::InitWedged;
            }
            if active_stall {
                return WgcCaptureResult::SuspectedStall;
            }
            if self.has_hash {
                LAST_CAPTURE_EMBEDDED_CURSOR.store(
                    want_cursor
                        || !self.cursor_capture_supported
                        || self.pending_cursor_hide_since_ms != 0,
                    Ordering::Release,
                );
                return WgcCaptureResult::Outcome(DxgiCaptureOutcome::Unchanged);
            }
            return WgcCaptureResult::Outcome(DxgiCaptureOutcome::FallbackGdi);
        };
        let had_pending_cursor_hide = self.pending_cursor_hide_since_ms != 0;
        self.last_frame_ms = now_ms;
        self.pending_cursor_hide_since_ms = 0;
        self.first_unanswered_input_ms = 0;
        self.emitted_frames = self.emitted_frames.saturating_add(1);
        if let Ok(csz) = frame.ContentSize()
            && csz.Width > 16
            && csz.Height > 16
            && (csz.Width != self.pool_w || csz.Height != self.pool_h)
        {
            let fmt = if self.pool_is_fp16 {
                DirectXPixelFormat::R16G16B16A16Float
            } else {
                DirectXPixelFormat::B8G8R8A8UIntNormalized
            };
            if self
                .frame_pool
                .Recreate(&self.d3d_winrt_dev, fmt, 3, csz)
                .is_err()
                && self.pool_is_fp16
            {
                let _ = self.frame_pool.Recreate(
                    &self.d3d_winrt_dev,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    3,
                    csz,
                );
                self.pool_is_fp16 = false;
            }
            self.pool_w = csz.Width;
            self.pool_h = csz.Height;
        }
        let allow_gpu_only = !need_cpu_rgba
            && gpu_direct_dev_ptr != 0
            && self.device.as_raw() as usize == gpu_direct_dev_ptr
            && !self.hdr_params.is_hdr
            && !self.pool_is_fp16;
        if allow_gpu_only {
            let gpu_out = unsafe {
                if let Ok(surface) = frame.Surface() {
                    let res = (|| -> Option<(u32, u32, kuku_remote::win_enc::SharedD3d11BgraTexture)> {
                        let access: IDirect3DDxgiInterfaceAccess = surface.cast().ok()?;
                        let src_tex: ID3D11Texture2D = access.GetInterface().ok()?;
                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        src_tex.GetDesc(&mut desc);
                        if desc.Width < 16
                            || desc.Height < 16
                            || desc.Format
                                != windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM
                        {
                            return None;
                        }
                        let shared_tex =
                            kuku_remote::win_enc::SharedD3d11BgraTexture::acquire_or_create(
                                &self.device,
                                desc.Width,
                                desc.Height,
                            )
                            .ok()?;
                        self.context.CopyResource(shared_tex.texture(), &src_tex);
                        self.context.Flush();
                        Some((desc.Width, desc.Height, shared_tex))
                    })();
                    let _ = surface.Close();
                    res
                } else {
                    None
                }
            };
            if let Some((gw, gh, shared_tex)) = gpu_out {
                let _ = frame.Close();
                LAST_CAPTURE_EMBEDDED_CURSOR.store(
                    want_cursor || !self.cursor_capture_supported || had_pending_cursor_hide,
                    Ordering::Release,
                );
                self.has_hash = true;
                log_win_capture_tier_once(
                    last_logged_tier,
                    2,
                    &format!(
                        "windows capture active tier=WGC-GPU-ZeroCopy monitor={} src_pool={}x{} out={gw}x{gh} cursor_api={}",
                        self.monitor_id, self.pool_w, self.pool_h, self.cursor_capture_supported
                    ),
                );
                return WgcCaptureResult::Outcome(DxgiCaptureOutcome::GpuFrame(
                    gw, gh, shared_tex,
                ));
            }
        }
        let outcome = unsafe {
            if let Ok(surface) = frame.Surface() {
                let res = (|| -> Option<(u32, u32, Vec<u8>)> {
                    let access: IDirect3DDxgiInterfaceAccess = surface.cast().ok()?;
                    let src_tex: ID3D11Texture2D = access.GetInterface().ok()?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    src_tex.GetDesc(&mut desc);
                    let w = desc.Width;
                    let h = desc.Height;
                    if w < 16 || h < 16 {
                        return None;
                    }
                    if self.staging.is_none()
                        || self.staging_w != w
                        || self.staging_h != h
                        || self.staging_fmt != desc.Format
                    {
                        let staging_desc = D3D11_TEXTURE2D_DESC {
                            Width: w,
                            Height: h,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: desc.Format,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_STAGING,
                            BindFlags: 0,
                            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                            MiscFlags: 0,
                        };
                        let mut st_opt: Option<ID3D11Texture2D> = None;
                        self.device
                            .CreateTexture2D(&staging_desc, None, Some(&mut st_opt))
                            .ok()?;
                        self.staging = st_opt;
                        self.staging_w = w;
                        self.staging_h = h;
                        self.staging_fmt = desc.Format;
                    }
                    let staging = self.staging.as_ref()?;
                    self.context.CopyResource(staging, &src_tex);
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    self.context
                        .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                        .ok()?;
                    let raw_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Relaxed);
                    let max_h = compute_win_capture_max_h(w, h, raw_max_h);
                    let res = read_d3d11_mapped_to_rgba(
                        mapped.pData as *const u8,
                        mapped.RowPitch as usize,
                        w,
                        h,
                        desc.Format,
                        max_h,
                        self.hdr_params,
                    );
                    self.context.Unmap(staging, 0);
                    res
                })();
                let _ = surface.Close();
                res
            } else {
                None
            }
        };
        let _ = frame.Close();
        match outcome {
            Some((out_w, out_h, rgba)) => {
                LAST_CAPTURE_EMBEDDED_CURSOR.store(
                    want_cursor || !self.cursor_capture_supported || had_pending_cursor_hide,
                    Ordering::Release,
                );
                let hash = super::fast_hash_frame_u64(&rgba);
                if self.has_hash && self.last_hash == hash {
                    return_pooled_rgba_vec(rgba);
                    return WgcCaptureResult::Outcome(DxgiCaptureOutcome::Unchanged);
                }
                self.last_hash = hash;
                self.has_hash = true;
                log_win_capture_tier_once(
                    last_logged_tier,
                    2,
                    &format!(
                        "windows capture active tier=WGC monitor={} src_pool={}x{} out={out_w}x{out_h} cursor_api={}",
                        self.monitor_id, self.pool_w, self.pool_h, self.cursor_capture_supported
                    ),
                );
                WgcCaptureResult::Outcome(DxgiCaptureOutcome::Frame(out_w, out_h, rgba))
            }
            None => WgcCaptureResult::Outcome(DxgiCaptureOutcome::FallbackGdi),
        }
    }
}

struct WinWgcState {
    capturer: Option<WinWgcCapturer>,
    last_init_fail: Option<std::time::Instant>,
    stalled_monitor: Option<(String, std::time::Instant)>,
}

extern "system" fn monitor_enum_cb(
    hmonitor: *mut c_void,
    _hdc: *mut c_void,
    _lprect: *mut RECT,
    lparam: isize,
) -> i32 {
    let list = unsafe { &mut *(lparam as *mut Vec<(DesktopMonitorInfo, String)>) };
    let mut info: MONITORINFOEXW = unsafe { zeroed() };
    info.cb_size = size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(hmonitor, &mut info) } != 0 {
        // Under PerMonitorV2, `info.rc_monitor` is the authoritative physical virtual-desktop
        // bounding box matching `SM_XVIRTUALSCREEN..SM_CYVIRTUALSCREEN` and `SendInput`!
        // Query `EnumDisplaySettingsW` strictly for refresh rate (`hz`) and degenerate fallback.
        let rc_w = info.rc_monitor.right - info.rc_monitor.left;
        let rc_h = info.rc_monitor.bottom - info.rc_monitor.top;
        let mut w = rc_w.max(320) as u32;
        let mut h = rc_h.max(240) as u32;
        let mut ox = info.rc_monitor.left;
        let mut oy = info.rc_monitor.top;
        let mut hz = 60u32;
        unsafe {
            let mut dm = windows::Win32::Graphics::Gdi::DEVMODEW {
                dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
                ..Default::default()
            };
            if windows::Win32::Graphics::Gdi::EnumDisplaySettingsW(
                windows::core::PCWSTR(info.sz_device.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_CURRENT_SETTINGS,
                &mut dm,
            )
            .as_bool()
            {
                if (24..=500).contains(&dm.dmDisplayFrequency) {
                    hz = dm.dmDisplayFrequency;
                }
                if (rc_w < 320 || rc_h < 240)
                    && dm.dmPelsWidth >= 320
                    && dm.dmPelsHeight >= 240
                {
                    w = dm.dmPelsWidth;
                    h = dm.dmPelsHeight;
                    ox = dm.Anonymous1.Anonymous2.dmPosition.x;
                    oy = dm.Anonymous1.Anonymous2.dmPosition.y;
                }
            }
        }
        let is_primary = (info.dw_flags & 1) != 0;
        let end_dev = info
            .sz_device
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.sz_device.len());
        let dev_str = String::from_utf16_lossy(&info.sz_device[..end_dev]);
        let is_virtual = is_win_output_virtual(&dev_str);
        list.push((
            DesktopMonitorInfo {
                id: String::new(),
                name: String::new(),
                width: w,
                height: h,
                pixel_width: 0,
                pixel_height: 0,
                origin_x: ox,
                origin_y: oy,
                refresh_rate: hz,
                is_primary,
                is_virtual,
                native_id: hmonitor as usize as u64,
            },
            dev_str,
        ));
    }
    1
}

fn enumerate_sorted_monitors_win32() -> Vec<DesktopMonitorInfo> {
    let mut raw_list: Vec<(DesktopMonitorInfo, String)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            monitor_enum_cb,
            (&mut raw_list as *mut Vec<(DesktopMonitorInfo, String)>) as isize,
        );
    }
    // Sort deterministically (Primary first, then left-to-right, top-to-bottom, device name)
    // so `display-0` and `display-1` NEVER swap across DPI / HDR / hotplug transitions!
    raw_list.sort_by(|a, b| {
        b.0.is_primary
            .cmp(&a.0.is_primary)
            .then_with(|| a.0.origin_x.cmp(&b.0.origin_x))
            .then_with(|| a.0.origin_y.cmp(&b.0.origin_y))
            .then_with(|| a.1.cmp(&b.1))
    });
    raw_list
        .into_iter()
        .enumerate()
        .map(|(idx, (mut m, _))| {
            m.id = format!("display-{idx}");
            m.name = if m.is_virtual {
                format!("Display {} (Virtual)", idx + 1)
            } else if m.is_primary {
                format!("Display {} (Primary)", idx + 1)
            } else {
                format!("Display {}", idx + 1)
            };
            m
        })
        .collect()
}

fn query_virtual_screen_bounds_win32() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

type WinMonitorCacheEntry = Option<(
    std::time::Instant,
    u64,
    (i32, i32, i32, i32),
    u64,
    Vec<DesktopMonitorInfo>,
)>;
static WIN_MONITOR_CACHE: std::sync::OnceLock<std::sync::Mutex<WinMonitorCacheEntry>> =
    std::sync::OnceLock::new();

static WIN_TOPOLOGY_WATCHER_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_DISPLAY_POWER_OFF: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_DISPLAY_POWER_OFF_AT_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_HAS_REMOTE_CONTROLLER: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_EMPTY_MONITORS_SINCE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
type WinLastLiveMonitor = (u32, u32, u32, Option<String>);
static WIN_LAST_LIVE_PHYSICAL_MONITOR: std::sync::OnceLock<std::sync::Mutex<WinLastLiveMonitor>> =
    std::sync::OnceLock::new();
static WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_AUTO_VIRTUAL_DISPLAY_STATE: std::sync::OnceLock<
    std::sync::Mutex<(Option<String>, Option<String>)>,
> = std::sync::OnceLock::new();
static WIN_AUTO_VIRTUAL_DISPLAY_LAST_ATTEMPT_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_AUTO_VD_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
static WIN_VDD_MISSING_WARNED_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

const GUID_CONSOLE_DISPLAY_STATE: windows::core::GUID =
    windows::core::GUID::from_u128(0x6FE69556_704A_47A0_8F24_C28D936FDA47);
// Intentionally do NOT subscribe to `GUID_MONITOR_POWER_ON` (`02731015-4510-4526-99E6-E5A17EBD1AEA`,
// previously misnamed `GUID_LOW_POWER_EPOCH`) or `GUID_SYSTEM_AWAYMODE` (`98A7F580-...`) for suspend
// detection: monitor-on (1) / away-mode events falsely trigger `on_win_host_power_suspending()` on
// active hosts. `RegisterSuspendResumeNotification` (`PBT_APMSUSPEND` / `PBT_APMRESUMESUSPEND` /
// `PBT_APMRESUMEAUTOMATIC`) handles both S3 sleep and S0ix Modern Standby cleanly.
const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const PBT_POWERSETTINGCHANGE: usize = 0x8013;
const AUTO_VIRTUAL_DISPLAY_MARKER: &str = "auto_virtual_display.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WinPowerBroadcastAction {
    Suspend,
    Resume,
    ConsoleDisplayState(u32),
    Ignored,
}

fn classify_win_power_broadcast(
    wparam: usize,
    power_setting: Option<(windows::core::GUID, u32)>,
) -> WinPowerBroadcastAction {
    if wparam == PBT_APMSUSPEND {
        WinPowerBroadcastAction::Suspend
    } else if wparam == PBT_APMRESUMESUSPEND || wparam == PBT_APMRESUMEAUTOMATIC {
        WinPowerBroadcastAction::Resume
    } else if wparam == PBT_POWERSETTINGCHANGE
        && let Some((setting_guid, state)) = power_setting
        && setting_guid == GUID_CONSOLE_DISPLAY_STATE
    {
        WinPowerBroadcastAction::ConsoleDisplayState(state)
    } else {
        WinPowerBroadcastAction::Ignored
    }
}

static WIN_HOST_POWER_SUSPENDED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_LAST_KEEPAWAKE_ARGS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn reapply_win_power_keepawake_for_current_state() {
    let packed = WIN_LAST_KEEPAWAKE_ARGS.load(Ordering::Acquire);
    let listening = (packed >> 32) != 0;
    let active = (packed & 0xFFFF_FFFF) as usize;
    sync_host_power_keepawake(listening, active);
}

fn on_win_host_power_suspending() {
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "power.win",
        "host power suspending (PBT_APMSUSPEND); notifying controllers & cloud signal offline",
    );
    WIN_HOST_POWER_SUSPENDED.store(true, Ordering::Release);
    #[cfg(feature = "role-agent")]
    crate::agent_host::notify_active_host_power_evict(
        "host_power_suspend",
        "被控端已进入休眠，远程连接已自动断开",
    );
    reapply_win_power_keepawake_for_current_state();
    kuku_remote::cloud::notify_host_power_suspending_and_wait(
        std::time::Duration::from_millis(450),
    );
}

fn on_win_host_power_resumed(force_net_reconnect: bool) {
    let was_suspended = WIN_HOST_POWER_SUSPENDED.swap(false, Ordering::AcqRel);
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "power.win",
        &format!(
            "host power resumed was_suspended={was_suspended} force_net_reconnect={force_net_reconnect}"
        ),
    );
    if !was_suspended && !force_net_reconnect {
        return;
    }
    WIN_DISPLAY_POWER_OFF.store(false, Ordering::Release);
    WIN_EMPTY_MONITORS_SINCE_MS.store(0, Ordering::Release);
    WIN_SCREEN_OFF_BLACK_STREAK.store(0, Ordering::Release);
    reapply_win_power_keepawake_for_current_state();
    std::thread::Builder::new()
        .name("kuku-win-netwake".into())
        .spawn(move || {
            if was_suspended {
                kuku_remote::cloud::set_host_power_suspended(false);
            } else {
                kuku_remote::cloud::trigger_signal_reconnect_on_network_change();
            }
        })
        .ok();
    on_win_display_topology_changed();
}

static WIN_LAST_TOPOLOGY_FINGERPRINT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn current_win_monitor_topology_fingerprint() -> u64 {
    super::hash_monitor_topology(&enumerate_sorted_monitors_win32())
}

pub fn is_screen_off_virtual_takeover_active() -> bool {
    WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire)
}

fn on_win_display_topology_changed() {
    WIN_LAST_TOPOLOGY_FINGERPRINT.store(
        current_win_monitor_topology_fingerprint(),
        Ordering::Release,
    );
    if let Some(mc) = WIN_MONITOR_CACHE.get()
        && let Ok(mut g) = mc.lock()
    {
        *g = None;
    }
    WIN_CAPTURE_RESET_EPOCH.fetch_add(1, Ordering::AcqRel);
    WIN_TOPOLOGY_EPOCH.fetch_add(1, Ordering::AcqRel);
    wake_all_win_vblank_workers(true);
    notify_win_frame_waiters();
}

extern "system" fn topology_watch_wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const WM_DISPLAYCHANGE: u32 = 0x007E;
    const WM_DEVICECHANGE: u32 = 0x0219;
    const WM_POWERBROADCAST: u32 = 0x0218;
    const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
    const WM_DPICHANGED: u32 = 0x02E0;
    const SPI_SETWORKAREA: usize = 0x002F;
    const DBT_DEVNODES_CHANGED: usize = 0x0007;
    const WTS_CONSOLE_CONNECT: usize = 0x1;
    const WTS_REMOTE_CONNECT: usize = 0x3;
    const WTS_REMOTE_DISCONNECT: usize = 0x4;

    if msg == WM_WTSSESSION_CHANGE {
        WIN_WTS_DISCONNECTED_CACHE_MS.store(0, Ordering::Release);
        WIN_SECURE_DESK_CACHE_MS.store(0, Ordering::Release);
        if let Some(mc) = WIN_MONITOR_CACHE.get()
            && let Ok(mut g) = mc.lock()
        {
            *g = None;
        }
        invalidate_windows_vdd_cache();
        match wparam {
            WTS_CONSOLE_CONNECT => {
                WIN_VDD_UNAVAILABLE_UNTIL_MS.store(0, Ordering::Release);
                WIN_AUTO_VIRTUAL_DISPLAY_LAST_ATTEMPT_MS.store(0, Ordering::Release);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "win.session",
                    "WM_WTSSESSION_CHANGE: WTS_CONSOLE_CONNECT — refreshing display topology & ensuring headless VDD",
                );
                on_win_display_topology_changed();
                let _ = std::thread::Builder::new()
                    .name("kuku-win-console-vdd".into())
                    .spawn(|| {
                        let _ = ensure_headless_virtual_display_if_needed();
                        on_win_display_topology_changed();
                    });
            }
            WTS_REMOTE_CONNECT => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "win.session",
                    "WM_WTSSESSION_CHANGE: WTS_REMOTE_CONNECT — refreshing display topology",
                );
                on_win_display_topology_changed();
            }
            WTS_REMOTE_DISCONNECT => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "win.session",
                    "WM_WTSSESSION_CHANGE: WTS_REMOTE_DISCONNECT — session disconnected from RDP",
                );
                if WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire) {
                    let _ = std::thread::Builder::new()
                        .name("kuku-win-wts-reattach".into())
                        .spawn(|| {
                            handle_win_wts_disconnected_state("wm_wts_remote_disconnect");
                        });
                }
            }
            _ => {}
        }
        return 0;
    }

    if msg == WM_POWERBROADCAST {
        let power_setting = if wparam == PBT_POWERSETTINGCHANGE && lparam != 0 {
            let p = lparam as *const u8;
            unsafe {
                let setting_guid = std::ptr::read_unaligned(p.cast::<windows::core::GUID>());
                let data_len = u32::from_le_bytes(std::ptr::read_unaligned(
                    p.add(16).cast::<[u8; 4]>(),
                ));
                if data_len >= 4 {
                    let state = u32::from_le_bytes(std::ptr::read_unaligned(
                        p.add(20).cast::<[u8; 4]>(),
                    ));
                    Some((setting_guid, state))
                } else {
                    None
                }
            }
        } else {
            None
        };
        match classify_win_power_broadcast(wparam, power_setting) {
            WinPowerBroadcastAction::Suspend => {
                on_win_host_power_suspending();
                return 1;
            }
            WinPowerBroadcastAction::Resume => {
                on_win_host_power_resumed(true);
                return 1;
            }
            WinPowerBroadcastAction::ConsoleDisplayState(state) => {
                if state == 0 {
                    WIN_DISPLAY_POWER_OFF.store(true, Ordering::Release);
                    WIN_DISPLAY_POWER_OFF_AT_MS
                        .store(win_monotonic_ms().max(1), Ordering::Release);
                    on_win_display_topology_changed();
                    if WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire) {
                        spawn_screen_off_virtual_display_takeover_debounced();
                    }
                } else {
                    WIN_DISPLAY_POWER_OFF.store(false, Ordering::Release);
                    WIN_EMPTY_MONITORS_SINCE_MS.store(0, Ordering::Release);
                    WIN_SCREEN_OFF_BLACK_STREAK.store(0, Ordering::Release);
                    if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
                        std::thread::Builder::new()
                            .name("kuku-win-vdrestore".into())
                            .spawn(|| {
                                restore_auto_virtual_display_if_active();
                                on_win_display_topology_changed();
                            })
                            .ok();
                    } else {
                        on_win_display_topology_changed();
                    }
                }
                return 1;
            }
            WinPowerBroadcastAction::Ignored => {
                if wparam == PBT_POWERSETTINGCHANGE && lparam != 0 {
                    return 1;
                }
            }
        }
    }
    const WM_QUERYENDSESSION: u32 = 0x0011;
    const WM_ENDSESSION: u32 = 0x0016;
    if msg == WM_QUERYENDSESSION {
        return 1;
    } else if msg == WM_ENDSESSION && wparam != 0 {
        #[cfg(feature = "role-agent")]
        if !crate::agent_host::is_host_reboot_in_progress() {
            crate::agent_host::notify_active_host_power_evict(
                "host_power_shutdown",
                "被控端正在关机，远程连接已自动断开",
            );
        }
        kuku_remote::cloud::notify_host_power_suspending_and_wait(
            std::time::Duration::from_millis(300),
        );
        return 0;
    } else if msg == WM_DEVICECHANGE && wparam == DBT_DEVNODES_CHANGED {
        WIN_VDD_UNAVAILABLE_UNTIL_MS.store(0, Ordering::Release);
        let cur_fp = current_win_monitor_topology_fingerprint();
        let prev_fp = WIN_LAST_TOPOLOGY_FINGERPRINT.swap(cur_fp, Ordering::AcqRel);
        if prev_fp != 0 && prev_fp != cur_fp {
            on_win_display_topology_changed();
        }
        if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
            spawn_auto_virtual_display_restore_debounced("devnodes_changed");
        }
    } else if msg == WM_DISPLAYCHANGE || msg == WM_DPICHANGED {
        on_win_display_topology_changed();
        if msg == WM_DISPLAYCHANGE && WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
            spawn_auto_virtual_display_restore_debounced("display_change");
        }
    } else if msg == WM_SETTINGCHANGE && wparam == SPI_SETWORKAREA {
        if let Some(mc) = WIN_MONITOR_CACHE.get()
            && let Ok(mut g) = mc.lock()
        {
            *g = None;
        }
        let cur_fp = current_win_monitor_topology_fingerprint();
        let prev_fp = WIN_LAST_TOPOLOGY_FINGERPRINT.swap(cur_fp, Ordering::AcqRel);
        if prev_fp != 0 && prev_fp != cur_fp {
            on_win_display_topology_changed();
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn win_desktop_switch_event_proc(
    _h_win_event_hook: *mut c_void,
    _event: u32,
    _hwnd: *mut c_void,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    // Invalidate the 16ms desktop cache immediately on `EVENT_SYSTEM_DESKTOPSWITCH` (`0x0020`)
    // and wake all VBlank capture threads in `<1ms` when Windows switches `Default <-> Winlogon`!
    WIN_SECURE_DESK_CACHE_MS.store(0, Ordering::Release);
    wake_all_win_vblank_workers(true);
    notify_win_frame_waiters();
}

/// Spawns a dedicated 0% CPU hidden top-level `WS_POPUP` watcher thread (`KuKuTopologyWatchWnd`)
/// so Windows broadcast display/DPI/hotplug notifications (`WM_DISPLAYCHANGE`, `WM_DPICHANGED`)
/// and `EVENT_SYSTEM_DESKTOPSWITCH` (`Default <-> Winlogon`) wake VBlank capture threads in `<1ms`
/// while keeping VBlank capture threads 100% HWND-free!
fn ensure_win_display_topology_watcher() {
    if cfg!(test) {
        return;
    }
    if WIN_TOPOLOGY_WATCHER_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kuku-win-topo".into())
        .spawn(|| {
            enter_per_monitor_dpi_v2_thread();
            unsafe {
                const WS_POPUP: u32 = 0x8000_0000;
                const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
                const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
                const EVENT_SYSTEM_DESKTOPSWITCH: u32 = 0x0020;
                const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
                let h_inst = GetModuleHandleW(ptr::null());
                let class_name: Vec<u16> = "KuKuTopologyWatchWnd\0".encode_utf16().collect();
                let title: Vec<u16> = "KuKuTopologyWatch\0".encode_utf16().collect();
                let wc = WNDCLASSEXW {
                    cb_size: size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfn_wnd_proc: topology_watch_wnd_proc,
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance: h_inst,
                    h_icon: ptr::null_mut(),
                    h_cursor: ptr::null_mut(),
                    hbr_background: ptr::null_mut(),
                    lpsz_menu_name: ptr::null(),
                    lpsz_class_name: class_name.as_ptr(),
                    h_icon_sm: ptr::null_mut(),
                };
                let _ = RegisterClassExW(&wc);
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP, // intentionally NOT WS_VISIBLE
                    0,
                    0,
                    0,
                    0,
                    ptr::null_mut(), // top-level window receives broadcast WM_DISPLAYCHANGE
                    ptr::null_mut(),
                    h_inst,
                    ptr::null_mut(),
                );
                if hwnd.is_null() {
                    WIN_TOPOLOGY_WATCHER_STARTED.store(false, Ordering::Release);
                    return;
                }
                WIN_LAST_TOPOLOGY_FINGERPRINT.store(
                    current_win_monitor_topology_fingerprint(),
                    Ordering::Release,
                );
                let pwr_notify = RegisterPowerSettingNotification(
                    hwnd,
                    &GUID_CONSOLE_DISPLAY_STATE,
                    0, // DEVICE_NOTIFY_WINDOW_HANDLE
                );
                // Do NOT register `GUID_MONITOR_POWER_ON` or `GUID_SYSTEM_AWAYMODE`; S3 and S0ix
                // Modern Standby suspend/resume are handled by `RegisterSuspendResumeNotification`.
                // Dynamic lookup keeps Windows 7 SP1 Lite binaries compatible while receiving
                // Modern Standby S0ix suspend/resume broadcasts on Windows 8/10/11.
                type RegSuspendResumeFn =
                    unsafe extern "system" fn(*mut c_void, u32) -> *mut c_void;
                type UnregSuspendResumeFn = unsafe extern "system" fn(*mut c_void) -> i32;
                let u32_mod = wide_z("user32.dll");
                let h_u32 = GetModuleHandleW(u32_mod.as_ptr());
                let (susp_notify, unreg_susp_fn) = if !h_u32.is_null() {
                    let p_reg =
                        GetProcAddress(h_u32, c"RegisterSuspendResumeNotification".as_ptr());
                    let p_unreg =
                        GetProcAddress(h_u32, c"UnregisterSuspendResumeNotification".as_ptr());
                    if !p_reg.is_null() && !p_unreg.is_null() {
                        let reg_fn: RegSuspendResumeFn = std::mem::transmute(p_reg);
                        let unreg_fn: UnregSuspendResumeFn = std::mem::transmute(p_unreg);
                        (reg_fn(hwnd, 0), Some(unreg_fn))
                    } else {
                        (ptr::null_mut(), None)
                    }
                } else {
                    (ptr::null_mut(), None)
                };
                type WtsRegSessionFn = unsafe extern "system" fn(*mut c_void, u32) -> i32;
                type WtsUnregSessionFn = unsafe extern "system" fn(*mut c_void) -> i32;
                const NOTIFY_FOR_THIS_SESSION: u32 = 0;
                let wts_mod = wide_z("wtsapi32.dll");
                let mut h_wts = GetModuleHandleW(wts_mod.as_ptr());
                if h_wts.is_null() {
                    h_wts = LoadLibraryW(wts_mod.as_ptr());
                }
                let (wts_reg_ok, wts_unreg_fn) = if !h_wts.is_null() {
                    let p_reg = GetProcAddress(h_wts, c"WTSRegisterSessionNotification".as_ptr());
                    let p_unreg =
                        GetProcAddress(h_wts, c"WTSUnRegisterSessionNotification".as_ptr());
                    if !p_reg.is_null() && !p_unreg.is_null() {
                        let reg_fn: WtsRegSessionFn = std::mem::transmute(p_reg);
                        let unreg_fn: WtsUnregSessionFn = std::mem::transmute(p_unreg);
                        let ok = reg_fn(hwnd, NOTIFY_FOR_THIS_SESSION) != 0;
                        (ok, if ok { Some(unreg_fn) } else { None })
                    } else {
                        (false, None)
                    }
                } else {
                    (false, None)
                };
                let desk_hook = SetWinEventHook(
                    EVENT_SYSTEM_DESKTOPSWITCH,
                    EVENT_SYSTEM_DESKTOPSWITCH,
                    ptr::null_mut(),
                    win_desktop_switch_event_proc,
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );
                let mut msg: WINMSG = zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    let _ = TranslateMessage(&msg);
                    let _ = DispatchMessageW(&msg);
                }
                if wts_reg_ok
                    && let Some(unreg_wts) = wts_unreg_fn
                {
                    let _ = unreg_wts(hwnd);
                }
                if !susp_notify.is_null()
                    && let Some(unreg_fn) = unreg_susp_fn
                {
                    let _ = unreg_fn(susp_notify);
                }
                if !pwr_notify.is_null() {
                    let _ = UnregisterPowerSettingNotification(pwr_notify);
                }
                if !desk_hook.is_null() {
                    let _ = UnhookWinEvent(desk_hook);
                }
                let _ = DestroyWindow(hwnd);
            }
        });
}

pub fn monitor_topology_epoch() -> u64 {
    ensure_win_display_topology_watcher();
    WIN_TOPOLOGY_EPOCH.load(Ordering::Acquire)
}

static LAST_CLONE_EXTEND_ATTEMPT_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static LAST_CLONE_EXTEND_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static LAST_CLONE_SCAN_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static LAST_CLONE_SCAN_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Detects when Windows on a headless / GPU-less server collapses `Microsoft Basic Display Adapter`
/// (or a primary display) and an attached `IddCx` virtual display into **Duplicate/Clone** topology
/// (`EnumDisplayMonitors` sees only 1 `HMONITOR`), and automatically switches the topology to
/// **Extend** (`SDC_TOPOLOGY_EXTEND`) with strict rate-limiting so `WM_DISPLAYCHANGE` never loops.
fn maybe_uncollapse_cloned_virtual_display_win32(list: &[DesktopMonitorInfo]) -> bool {
    if cfg!(test) || list.len() != 1 {
        return false;
    }
    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
    const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;
    const QDC_ONLY_ACTIVE_PATHS: u32 = 0x0000_0002;
    const SDC_TOPOLOGY_EXTEND: u32 = 0x0000_0004;
    const SDC_APPLY: u32 = 0x0000_0080;
    const SDC_ALLOW_CHANGES: u32 = 0x0000_0400;

    let now_ms = win_monotonic_ms().max(1);
    let cur_epoch = WIN_TOPOLOGY_EPOCH.load(Ordering::Acquire);
    let prev_attempt_ms = LAST_CLONE_EXTEND_ATTEMPT_MS.load(Ordering::Acquire);
    let prev_attempt_ep = LAST_CLONE_EXTEND_EPOCH.load(Ordering::Acquire);
    let min_attempt_cooldown_ms = if cur_epoch != prev_attempt_ep {
        5_000
    } else {
        30_000
    };
    if prev_attempt_ms > 0 && now_ms.saturating_sub(prev_attempt_ms) < min_attempt_cooldown_ms {
        return false;
    }
    let prev_scan_ms = LAST_CLONE_SCAN_MS.load(Ordering::Acquire);
    let prev_scan_ep = LAST_CLONE_SCAN_EPOCH.load(Ordering::Acquire);
    if prev_scan_ms > 0
        && cur_epoch == prev_scan_ep
        && now_ms.saturating_sub(prev_scan_ms) < 30_000
    {
        return false;
    }
    LAST_CLONE_SCAN_MS.store(now_ms, Ordering::Release);
    LAST_CLONE_SCAN_EPOCH.store(cur_epoch, Ordering::Release);

    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    let mut snap = super::WinClonedTopologySnapshot {
        headless_virtual_display_enabled: super::is_headless_virtual_display_enabled(),
        ..Default::default()
    };
    unsafe {
        for idx in 0..WIN_ENUM_DISPLAY_DEVICES_CAP {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(windows::core::PCWSTR::null(), idx, &mut dd, 0).as_bool() {
                break;
            }
            if (dd.StateFlags.0 & DISPLAY_DEVICE_MIRRORING_DRIVER) != 0
                || (dd.StateFlags.0 & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) == 0
            {
                continue;
            }
            let end = dd
                .DeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dd.DeviceName.len());
            let dev_name = String::from_utf16_lossy(&dd.DeviceName[..end]);
            if dev_name.is_empty() {
                continue;
            }
            let s_end = dd
                .DeviceString
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dd.DeviceString.len());
            let dev_str = String::from_utf16_lossy(&dd.DeviceString[..s_end]).to_ascii_lowercase();
            let is_basic = dev_str.contains("basic display") || dev_str.contains("basic render");
            let is_virt = !is_basic
                && !is_win_rdp_display_adapter_name(&dev_str)
                && (is_win_output_virtual(&dev_name)
                    || is_indirect_or_virtual_adapter_name(&dev_str));
            snap.attached_total += 1;
            if is_basic {
                snap.attached_basic_display += 1;
            } else if is_virt {
                snap.attached_virtual += 1;
                if is_win_device_kuku_managed_virtual(&dev_name) {
                    snap.attached_kuku_managed_virtual += 1;
                }
            } else {
                snap.attached_real_physical += 1;
            }
        }
    }

    let eligible = snap.attached_kuku_managed_virtual > 0
        || (snap.headless_virtual_display_enabled
            && snap.attached_basic_display > 0
            && snap.attached_real_physical == 0
            && snap.attached_virtual > 0);
    if eligible && snap.attached_total < 2 {
        unsafe {
            let mut num_paths = 0u32;
            let mut num_modes = 0u32;
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
                == 0
                && num_paths >= 2
            {
                let mut paths = vec![WinCcdPathInfo::default(); num_paths as usize];
                let mut modes = vec![WinCcdModeInfo::default(); num_modes as usize];
                if QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut num_paths,
                    paths.as_mut_ptr().cast(),
                    &mut num_modes,
                    modes.as_mut_ptr().cast(),
                    ptr::null_mut(),
                ) == 0
                {
                    paths.truncate(num_paths as usize);
                    let tuples: Vec<(u32, i32, u32, u32)> = paths
                        .iter()
                        .map(|p| {
                            (
                                p.source_info.adapter_low,
                                p.source_info.adapter_high,
                                p.source_info.id,
                                p.target_info.output_technology,
                            )
                        })
                        .collect();
                    snap.ccd_cloned_with_virtual_target =
                        super::ccd_paths_share_source_with_virtual_target(&tuples);
                }
            }
        }
    }

    if !super::should_uncollapse_cloned_win_virtual_display(list.len(), snap) {
        return false;
    }

    if LAST_CLONE_EXTEND_ATTEMPT_MS
        .compare_exchange(prev_attempt_ms, now_ms, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    LAST_CLONE_EXTEND_EPOCH.store(cur_epoch, Ordering::Release);

    let rc = unsafe {
        let primary_rc = SetDisplayConfig(
            0,
            ptr::null(),
            0,
            ptr::null(),
            SDC_APPLY | SDC_TOPOLOGY_EXTEND | SDC_ALLOW_CHANGES,
        );
        if primary_rc != 0 {
            SetDisplayConfig(0, ptr::null(), 0, ptr::null(), SDC_APPLY | SDC_TOPOLOGY_EXTEND)
        } else {
            primary_rc
        }
    };
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "video.virtual_display",
        &format!(
            "auto-switched cloned virtual display topology to extend (attached_total={}, kuku_managed_virtual={}, basic_display={}, virtual={}, ccd_cloned_virtual={})",
            snap.attached_total,
            snap.attached_kuku_managed_virtual,
            snap.attached_basic_display,
            snap.attached_virtual,
            snap.ccd_cloned_with_virtual_target,
        ),
    );
    let _ = rc;
    std::thread::sleep(std::time::Duration::from_millis(60));
    let post_ep = WIN_TOPOLOGY_EPOCH.load(Ordering::Acquire);
    let post_ms = win_monotonic_ms().max(1);
    LAST_CLONE_EXTEND_EPOCH.store(post_ep, Ordering::Release);
    LAST_CLONE_SCAN_EPOCH.store(post_ep, Ordering::Release);
    LAST_CLONE_SCAN_MS.store(post_ms, Ordering::Release);
    true
}

pub fn list_monitors() -> Vec<DesktopMonitorInfo> {
    enter_per_monitor_dpi_v2_thread();
    ensure_win_display_topology_watcher();
    let cur_epoch = WIN_TOPOLOGY_EPOCH.load(Ordering::Acquire);
    let mut cur_vrect = query_virtual_screen_bounds_win32();
    let cache = WIN_MONITOR_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut prev_real: Option<Vec<DesktopMonitorInfo>> = None;
    let mut prev_sig: u64 = 0;
    if let Ok(guard) = cache.lock()
        && let Some((ref ts, cached_ep, cached_vr, cached_sig, ref cached)) = *guard
        && !cached.is_empty()
    {
        prev_sig = cached_sig;
        if cached_ep == cur_epoch
            && cached_vr == cur_vrect
            && ts.elapsed() < std::time::Duration::from_millis(30_000)
        {
            return cached.clone();
        }
        if cached.iter().any(|m| m.native_id != 0) {
            prev_real = Some(cached.clone());
        }
    }
    let mut list = enumerate_sorted_monitors_win32();
    if list.len() == 1 && maybe_uncollapse_cloned_virtual_display_win32(&list) {
        list = enumerate_sorted_monitors_win32();
        cur_vrect = query_virtual_screen_bounds_win32();
    }
    let now_ms = win_monotonic_ms().max(1);
    if !list.is_empty() {
        WIN_EMPTY_MONITORS_SINCE_MS.store(0, Ordering::Release);
        let (real_phys_cnt, virt_cnt, basic_only) = count_windows_display_kinds(&list);
        if basic_only
            && real_phys_cnt == 0
            && virt_cnt == 0
            && super::is_headless_virtual_display_enabled()
            && (WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire)
                || IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed))
            && ensure_auto_virtual_display_for_screen_off("basic_display_only")
        {
            list = enumerate_sorted_monitors_win32();
            cur_vrect = query_virtual_screen_bounds_win32();
        }
        if let Some(phys) = list
            .iter()
            .find(|m| !m.is_virtual && m.native_id != 0 && !is_win_monitor_basic_display(m))
        {
            let dev_opt = resolve_win_monitor_device(phys).map(|(_, k)| k);
            let slot = WIN_LAST_LIVE_PHYSICAL_MONITOR
                .get_or_init(|| std::sync::Mutex::new((1920, 1080, 60, None)));
            if let Ok(mut g) = slot.lock() {
                *g = (
                    phys.width.clamp(800, 3840),
                    phys.height.clamp(600, 2160),
                    phys.refresh_rate.clamp(30, 144),
                    dev_opt,
                );
            }
        }
    } else {
        let empty_since = WIN_EMPTY_MONITORS_SINCE_MS.load(Ordering::Acquire);
        if empty_since == 0 {
            WIN_EMPTY_MONITORS_SINCE_MS.store(now_ms, Ordering::Release);
        }
        let elapsed_empty = if empty_since == 0 {
            0
        } else {
            now_ms.saturating_sub(empty_since)
        };
        let power_off = WIN_DISPLAY_POWER_OFF.load(Ordering::Acquire);
        if !power_off
            && elapsed_empty < 350
            && let Some(real_mons) = prev_real
        {
            return real_mons;
        }
        if (power_off || elapsed_empty >= 350 || prev_real.is_none())
            && ensure_auto_virtual_display_for_screen_off("empty_monitors")
        {
            list = enumerate_sorted_monitors_win32();
        }
        if list.is_empty() {
            list.push(DesktopMonitorInfo {
                id: "display-0".into(),
                name: "Display 1 (Primary)".into(),
                width: 1920,
                height: 1080,
                pixel_width: 0,
                pixel_height: 0,
                origin_x: 0,
                origin_y: 0,
                refresh_rate: 60,
                is_primary: true,
                is_virtual: false,
                native_id: 0,
            });
        }
    }
    let new_sig = super::hash_monitor_topology(&list);
    if list.iter().any(|m| m.native_id != 0) {
        let _ = WIN_LAST_TOPOLOGY_FINGERPRINT.compare_exchange(
            0,
            new_sig,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
    if prev_sig != 0 && new_sig != prev_sig {
        WIN_TOPOLOGY_EPOCH.fetch_add(1, Ordering::AcqRel);
        notify_win_frame_waiters();
    }
    let post_epoch = WIN_TOPOLOGY_EPOCH.load(Ordering::Acquire);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((
            std::time::Instant::now(),
            post_epoch,
            cur_vrect,
            new_sig,
            list.clone(),
        ));
    }
    list
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Clone)]
struct WinSavedDisplayMode {
    device_w: [u16; 32],
    width: u32,
    height: u32,
    frequency: u32,
    orientation: u32,
}

const EDS_ROTATEDMODE_FLAG: u32 = 0x0000_0004;
const DM_DISPLAYORIENTATION_FLAG: u32 = 0x0000_0080;
const CURATED_VDD_LANDSCAPE_PRESETS: &[(u32, u32)] = &[
    (1280, 720),
    (1280, 800),
    (1366, 768),
    (1440, 900),
    (1600, 900),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2048, 1152),
    (2048, 1280),
    (2160, 1440),
    (2240, 1400),
    (2304, 1440),
    (2560, 1080),
    (2560, 1440),
    (2560, 1600),
    (2880, 1800),
    (3000, 2000),
    (3440, 1440),
    (3840, 2160),
];

static WIN_SAVED_MODES: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, WinSavedDisplayMode>>,
> = std::sync::OnceLock::new();
#[derive(Clone, Copy)]
struct WinDisplaySwitchRecord {
    from: (u32, u32),
    at_ms: u64,
}
static WIN_LAST_DISPLAY_SWITCH: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, WinDisplaySwitchRecord>>,
> = std::sync::OnceLock::new();
static WIN_ATTACHED_VIRTUAL_OUTPUTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::OnceLock::new();

fn query_win_current_display_pels(sz_dev: &[u16; 32]) -> Option<(u32, u32)> {
    unsafe {
        let mut dm = windows::Win32::Graphics::Gdi::DEVMODEW {
            dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
            ..Default::default()
        };
        if windows::Win32::Graphics::Gdi::EnumDisplaySettingsW(
            windows::core::PCWSTR(sz_dev.as_ptr()),
            windows::Win32::Graphics::Gdi::ENUM_CURRENT_SETTINGS,
            &mut dm,
        )
        .as_bool()
            && dm.dmPelsWidth >= 320
            && dm.dmPelsHeight >= 240
        {
            Some((dm.dmPelsWidth, dm.dmPelsHeight))
        } else {
            None
        }
    }
}

fn record_win_display_switch_and_check_rapid_revert(
    dev_key: &str,
    from: (u32, u32),
    to: (u32, u32),
) -> bool {
    let now_ms = win_monotonic_ms();
    let prev = WIN_LAST_DISPLAY_SWITCH
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .ok()
        .and_then(|mut g| {
            let prev = g.get(dev_key).copied();
            if to != from {
                g.insert(dev_key.to_owned(), WinDisplaySwitchRecord { from, at_ms: now_ms });
            }
            prev
        });
    prev.is_some_and(|rec| now_ms.saturating_sub(rec.at_ms) < 15_000 && to == rec.from)
}

fn is_win_output_basic_display(dev_name: &str) -> bool {
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    unsafe {
        for dev_idx in 0..WIN_ENUM_DISPLAY_DEVICES_CAP {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(windows::core::PCWSTR::null(), dev_idx, &mut dd, 0).as_bool() {
                break;
            }
            let end = dd.DeviceName.iter().position(|&c| c == 0).unwrap_or(dd.DeviceName.len());
            let name = String::from_utf16_lossy(&dd.DeviceName[..end]);
            if name.eq_ignore_ascii_case(dev_name) {
                let s_end = dd
                    .DeviceString
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(dd.DeviceString.len());
                let desc = String::from_utf16_lossy(&dd.DeviceString[..s_end]).to_ascii_lowercase();
                return desc.contains("basic display") || desc.contains("basic render");
            }
        }
    }
    false
}

fn is_win_monitor_basic_display(monitor: &DesktopMonitorInfo) -> bool {
    if monitor.native_id == 0 {
        return true;
    }
    resolve_win_monitor_device(monitor)
        .is_some_and(|(_, dev_key)| is_win_output_basic_display(&dev_key))
}

fn count_windows_display_kinds(mons: &[DesktopMonitorInfo]) -> (u32, u32, bool) {
    let mut real_phys: u32 = 0;
    let mut virt: u32 = 0;
    let mut basic: u32 = 0;
    for m in mons {
        if m.id == super::ALL_MONITORS_TARGET_ID {
            continue;
        }
        if m.is_virtual {
            virt += 1;
        } else if is_win_monitor_basic_display(m) {
            basic += 1;
        } else {
            real_phys += 1;
        }
    }
    let basic_only = real_phys == 0 && virt == 0 && basic > 0;
    (real_phys, virt, basic_only)
}

fn is_win_output_virtual(dev_name: &str) -> bool {
    if WIN_ATTACHED_VIRTUAL_OUTPUTS
        .get()
        .and_then(|lk| lk.lock().ok())
        .is_some_and(|set| set.iter().any(|d| d.eq_ignore_ascii_case(dev_name)))
    {
        return true;
    }
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    unsafe {
        for dev_idx in 0..WIN_ENUM_DISPLAY_DEVICES_CAP {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(windows::core::PCWSTR::null(), dev_idx, &mut dd, 0).as_bool() {
                break;
            }
            let end = dd.DeviceName.iter().position(|&c| c == 0).unwrap_or(dd.DeviceName.len());
            let name = String::from_utf16_lossy(&dd.DeviceName[..end]);
            if name.eq_ignore_ascii_case(dev_name) {
                let s_end = dd
                    .DeviceString
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(dd.DeviceString.len());
                let desc = String::from_utf16_lossy(&dd.DeviceString[..s_end]).to_ascii_lowercase();
                return !desc.contains("basic display")
                    && !desc.contains("basic render")
                    && !is_win_rdp_display_adapter_name(&desc)
                    && is_indirect_or_virtual_adapter_name(&desc);
            }
        }
    }
    false
}

fn find_windows_idd_installer() -> Option<std::path::PathBuf> {
    let mut helpers = Vec::new();
    if let Some(custom) = std::env::var_os("KUKU_IDD_INSTALLER") {
        helpers.push(std::path::PathBuf::from(custom));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        helpers.push(dir.join("vdd").join("deviceinstaller64.exe"));
        helpers.push(dir.join("VirtualDisplayDriver").join("deviceinstaller64.exe"));
    }
    helpers.push(std::path::PathBuf::from(
        r"C:\ProgramData\KuKuRemote\vdd\deviceinstaller64.exe",
    ));
    helpers.push(std::path::PathBuf::from(
        r"C:\Program Files\VirtualDisplayDriver\deviceinstaller64.exe",
    ));
    helpers.push(std::path::PathBuf::from(
        r"C:\VirtualDisplayDriver\deviceinstaller64.exe",
    ));
    helpers.push(std::path::PathBuf::from(
        r"C:\IddSampleDriver\deviceinstaller64.exe",
    ));
    helpers.into_iter().find(|p| p.is_file())
}

fn find_windows_idd_inf() -> Option<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.join("vdd"));
        dirs.push(dir.join("VirtualDisplayDriver"));
    }
    dirs.push(std::path::PathBuf::from(r"C:\ProgramData\KuKuRemote\vdd"));
    dirs.push(std::path::PathBuf::from(
        r"C:\ProgramData\KuKuRemote\vdd\driver\x64",
    ));
    dirs.push(std::path::PathBuf::from(
        r"C:\ProgramData\KuKuRemote\vdd\driver\arm64",
    ));
    dirs.push(std::path::PathBuf::from(
        r"C:\Program Files\VirtualDisplayDriver",
    ));
    dirs.push(std::path::PathBuf::from(r"C:\VirtualDisplayDriver"));
    dirs.push(std::path::PathBuf::from(r"C:\Program Files\Parsec\vdd"));
    dirs.push(std::path::PathBuf::from(r"C:\Program Files\SudoVDA"));
    for d in dirs {
        for inf in [
            "MttVDD.inf",
            "vdd.inf",
            "IddSampleDriver.inf",
            "ParsecVDA.inf",
            "SudoVDA.inf",
            "mm.inf",
        ] {
            let p = d.join(inf);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn run_windows_idd_toggle(enable: bool) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if let Some(helper) = find_windows_idd_installer() {
        let ok = std::process::Command::new(helper)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["enableidd", if enable { "1" } else { "0" }])
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            invalidate_windows_vdd_cache();
        }
        return ok;
    }
    if enable
        && is_process_elevated_win32()
        && let Some(inf) = find_windows_idd_inf()
    {
        let ok = std::process::Command::new("pnputil")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/add-driver", &inf.to_string_lossy(), "/install"])
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            invalidate_windows_vdd_cache();
        }
        return ok;
    }
    false
}

const WIN_VDD_CACHE_TTL_MS: u64 = 60_000;
// 0 = uncached/invalidated, 1 = cached false, 2 = cached true
static WIN_VDD_CACHE_STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static WIN_VDD_CACHE_TS_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static WIN_VDD_CACHE_TOPOLOGY_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn invalidate_windows_vdd_cache() {
    WIN_VDD_CACHE_STATE.store(0, Ordering::Release);
}

const WIN_ENUM_DISPLAY_DEVICES_CAP: u32 = 128;
const WIN_CDS_FAILURE_LOG_THROTTLE_MS: u64 = 10_000;
#[allow(clippy::type_complexity)]
static WIN_CDS_FAILURE_LOG_TS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<(String, u32, u32, &'static str), u64>>,
> = std::sync::OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WinApplyModeResult {
    Applied,
    NoModes,
    Failed,
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn candidate_refresh_rates_for_mode(target_hz: u32) -> Vec<Option<u32>> {
    let mut rates = Vec::with_capacity(3);
    for hz in [Some(target_hz), Some(60), None] {
        if !rates.contains(&hz) {
            rates.push(hz);
        }
    }
    rates
}

fn should_log_cds_failure(
    dev_name: &str,
    target_w: u32,
    target_h: u32,
    reason: &'static str,
    now_ms: u64,
) -> bool {
    let key = (dev_name.to_ascii_lowercase(), target_w, target_h, reason);
    let lock = WIN_CDS_FAILURE_LOG_TS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let Ok(mut map) = lock.lock() else {
        return false;
    };
    if map.len() > 256 {
        map.retain(|_, ts| now_ms.saturating_sub(*ts) < 60_000);
        if map.len() > 256 {
            map.clear();
        }
    }
    if let Some(last_ms) = map.get(&key)
        && now_ms.saturating_sub(*last_ms) < WIN_CDS_FAILURE_LOG_THROTTLE_MS
    {
        return false;
    }
    map.insert(key, now_ms);
    true
}

struct WinDisplayAdapterEntry {
    dev_name: String,
    desc: String,
    dev_str: String,
    dev_id: String,
    attached: bool,
    primary: bool,
    looks_virtual: bool,
}

struct WinDiagAdapterEntry {
    dev_name: String,
    desc: String,
    dev_id_low: String,
    attached: bool,
    primary: bool,
    is_virtual: bool,
}

struct WinThirdPartyDiagGroup {
    key: String,
    desc: String,
    count: usize,
    first_dev: String,
    last_dev: String,
    any_primary: bool,
}

fn format_win_display_adapters_diag_summary(entries: &[WinDiagAdapterEntry]) -> String {
    if entries.is_empty() {
        return "<none>".to_owned();
    }
    let mut priority_attached = Vec::new();
    let mut priority_non_3p_virt = Vec::new();
    let mut other_unattached = Vec::new();
    // Group identical unattached third-party virtual adapters by lowercased descriptor.
    let mut third_party_groups: Vec<WinThirdPartyDiagGroup> = Vec::new();

    for entry in entries {
        let desc_low = entry.desc.to_ascii_lowercase();
        let is_3p =
            entry.is_virtual && is_third_party_remote_vdd_adapter(&desc_low, &entry.dev_id_low);
        if entry.attached {
            priority_attached.push(format!(
                "{}('{}', att=true, pri={}, virt={})",
                entry.dev_name, entry.desc, entry.primary, entry.is_virtual
            ));
        } else if entry.is_virtual && !is_3p {
            priority_non_3p_virt.push(format!(
                "{}('{}', att=false, pri={}, virt=true)",
                entry.dev_name, entry.desc, entry.primary
            ));
        } else if is_3p {
            if let Some(group) = third_party_groups.iter_mut().find(|g| g.key == desc_low) {
                group.count += 1;
                group.last_dev = entry.dev_name.clone();
                group.any_primary |= entry.primary;
            } else {
                third_party_groups.push(WinThirdPartyDiagGroup {
                    key: desc_low,
                    desc: entry.desc.clone(),
                    count: 1,
                    first_dev: entry.dev_name.clone(),
                    last_dev: entry.dev_name.clone(),
                    any_primary: entry.primary,
                });
            }
        } else {
            other_unattached.push(format!(
                "{}('{}', att=false, pri={}, virt={})",
                entry.dev_name, entry.desc, entry.primary, entry.is_virtual
            ));
        }
    }

    third_party_groups.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));

    let mut out = priority_attached;
    out.extend(priority_non_3p_virt);
    out.extend(other_unattached);
    for group in third_party_groups {
        if group.count == 1 {
            out.push(format!(
                "{}('{}', att=false, pri={}, virt=true, 3p)",
                group.first_dev, group.desc, group.any_primary
            ));
        } else {
            out.push(format!(
                "{} x{} (att=false, virt=true, 3p, {}..{})",
                group.desc, group.count, group.first_dev, group.last_dev
            ));
        }
    }
    out.join(", ")
}

fn probe_windows_virtual_display_driver_uncached() -> bool {
    if crate::win_vdd::is_mtt_vdd_wudf_registered() || find_windows_idd_installer().is_some() {
        return true;
    }
    // Check live enumerated display devices rather than stale third-party service registry keys
    // (uninstalled `ParsecVDA`/`SudoVDA`/`usbmmidd` remnants and competing remote-app VDDs like
    // ToDesk/UU/Sunlogin must never block `MttVDD` auto-install).
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    unsafe {
        for dev_idx in 0..WIN_ENUM_DISPLAY_DEVICES_CAP {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(windows::core::PCWSTR::null(), dev_idx, &mut dd, 0).as_bool() {
                break;
            }
            let desc = utf16_z_to_string(&dd.DeviceString).to_ascii_lowercase();
            let dev_id = utf16_z_to_string(&dd.DeviceID).to_ascii_lowercase();
            if !desc.contains("basic display")
                && !desc.contains("basic render")
                && !is_win_rdp_display_adapter_name(&desc)
                && !is_third_party_remote_vdd_adapter(&desc, &dev_id)
                && is_indirect_or_virtual_adapter_name(&desc)
            {
                return true;
            }
        }
    }
    false
}

fn has_windows_virtual_display_driver() -> bool {
    let cur_epoch = WIN_TOPOLOGY_EPOCH.load(Ordering::Acquire);
    let now_ms = win_monotonic_ms();
    let state = WIN_VDD_CACHE_STATE.load(Ordering::Acquire);
    if (state == 1 || state == 2)
        && WIN_VDD_CACHE_TOPOLOGY_EPOCH.load(Ordering::Acquire) == cur_epoch
        && now_ms.saturating_sub(WIN_VDD_CACHE_TS_MS.load(Ordering::Acquire)) < WIN_VDD_CACHE_TTL_MS
    {
        return state == 2;
    }
    let detected = probe_windows_virtual_display_driver_uncached();
    WIN_VDD_CACHE_TOPOLOGY_EPOCH.store(cur_epoch, Ordering::Release);
    WIN_VDD_CACHE_TS_MS.store(now_ms, Ordering::Release);
    WIN_VDD_CACHE_STATE.store(if detected { 2 } else { 1 }, Ordering::Release);
    detected
}

fn apply_mode_to_windows_display_device(
    dev_name: &str,
    dev_name_w: *const u16,
    target_w: u32,
    target_h: u32,
    target_hz: u32,
    pos_x: i32,
) -> WinApplyModeResult {
    use windows::Win32::Graphics::Gdi::{
        DEVMODE_DISPLAY_ORIENTATION, DEVMODE_FIELD_FLAGS, DEVMODEW, ENUM_CURRENT_SETTINGS,
        ENUM_DISPLAY_SETTINGS_FLAGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsExW,
        EnumDisplaySettingsW,
    };
    const CDS_UPDATEREGISTRY: u32 = 0x0000_0001;
    const CDS_NORESET: u32 = 0x1000_0000;
    const DM_POSITION: u32 = 0x0000_0020;
    const DM_PELSWIDTH: u32 = 0x0008_0000;
    const DM_PELSHEIGHT: u32 = 0x0010_0000;
    const DM_BITSPERPEL: u32 = 0x0004_0000;
    const DM_DISPLAYFREQUENCY: u32 = 0x0040_0000;

    let cur_orient = unsafe {
        let mut cur_dm = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if EnumDisplaySettingsW(
            windows::core::PCWSTR(dev_name_w),
            ENUM_CURRENT_SETTINGS,
            &mut cur_dm,
        )
        .as_bool()
        {
            cur_dm.Anonymous1.Anonymous2.dmDisplayOrientation.0
        } else {
            0
        }
    };
    let mut target_orient: Option<u32> = None;
    let mut best_hz: u32 = 0;
    let mut enum_modes_count: u32 = 0;
    unsafe {
        for idx in 0..2048u32 {
            let mut enum_dm = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !EnumDisplaySettingsExW(
                windows::core::PCWSTR(dev_name_w),
                ENUM_DISPLAY_SETTINGS_MODE(idx),
                &mut enum_dm,
                ENUM_DISPLAY_SETTINGS_FLAGS(EDS_ROTATEDMODE_FLAG),
            )
            .as_bool()
            {
                break;
            }
            enum_modes_count = enum_modes_count.saturating_add(1);
            if enum_dm.dmBitsPerPel >= 24
                && enum_dm.dmPelsWidth == target_w
                && enum_dm.dmPelsHeight == target_h
            {
                let orient = enum_dm.Anonymous1.Anonymous2.dmDisplayOrientation.0;
                let better = target_orient.is_none()
                    || (orient == cur_orient && target_orient != Some(cur_orient))
                    || (orient == 0 && target_orient != Some(cur_orient) && target_orient != Some(0))
                    || (target_orient == Some(orient) && enum_dm.dmDisplayFrequency > best_hz);
                if better {
                    target_orient = Some(orient);
                    best_hz = enum_dm.dmDisplayFrequency;
                }
            }
        }
    }
    if enum_modes_count == 0 {
        if should_log_cds_failure(dev_name, target_w, target_h, "no_modes", win_monotonic_ms()) {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "win.vdd",
                &format!(
                    "ChangeDisplaySettingsExW skipped: dev={dev_name} enum_modes=0 mode={target_w}x{target_h}@{target_hz}"
                ),
            );
        }
        return WinApplyModeResult::NoModes;
    }

    let orient_to_apply = target_orient.or(
        if target_w > target_h && (cur_orient == 1 || cur_orient == 3) {
            Some(0)
        } else {
            None
        },
    );
    let candidate_hz_list = candidate_refresh_rates_for_mode(target_hz);
    let mut attempts: u32 = 0;
    let mut last_stage = "";
    let mut last_rc: i32 = 0;
    let mut last_retry_rc: i32 = 0;
    let mut last_hz: u32 = target_hz;
    let mut last_orient: Option<u32> = None;

    for orient_opt in [orient_to_apply, None] {
        for &candidate_hz in &candidate_hz_list {
            attempts = attempts.saturating_add(1);
            last_hz = candidate_hz.unwrap_or(0);
            last_orient = orient_opt;

            let mut fields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL;
            let mut dm = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                dmBitsPerPel: 32,
                dmPelsWidth: target_w,
                dmPelsHeight: target_h,
                ..Default::default()
            };
            if let Some(orient) = orient_opt {
                dm.Anonymous1.Anonymous2.dmDisplayOrientation =
                    DEVMODE_DISPLAY_ORIENTATION(orient);
                fields |= DM_DISPLAYORIENTATION_FLAG;
            }
            if let Some(hz) = candidate_hz {
                dm.dmDisplayFrequency = hz;
                fields |= DM_DISPLAYFREQUENCY;
            }
            dm.dmFields = DEVMODE_FIELD_FLAGS(fields);
            dm.Anonymous1.Anonymous2.dmPosition.x = pos_x;
            dm.Anonymous1.Anonymous2.dmPosition.y = 0;

            unsafe {
                let staged = ChangeDisplaySettingsExW(
                    dev_name_w,
                    &dm,
                    ptr::null_mut(),
                    CDS_UPDATEREGISTRY | CDS_NORESET,
                    ptr::null_mut(),
                );
                if staged == 0 {
                    let applied = ChangeDisplaySettingsExW(
                        ptr::null(),
                        ptr::null(),
                        ptr::null_mut(),
                        0,
                        ptr::null_mut(),
                    );
                    if applied == 0 {
                        return WinApplyModeResult::Applied;
                    }
                    last_stage = "commit";
                    last_rc = applied;
                } else {
                    last_stage = "staged";
                    last_rc = staged;
                }

                // Retry stripping `DM_DISPLAYORIENTATION | DM_BITSPERPEL` and fall back to a
                // direct `CDS_UPDATEREGISTRY` apply for virtual adapters that reject staged flags.
                let mut minimal_fields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT;
                if candidate_hz.is_some() {
                    minimal_fields |= DM_DISPLAYFREQUENCY;
                }
                let mut minimal_dm = DEVMODEW {
                    dmSize: size_of::<DEVMODEW>() as u16,
                    dmPelsWidth: target_w,
                    dmPelsHeight: target_h,
                    dmFields: DEVMODE_FIELD_FLAGS(minimal_fields),
                    ..Default::default()
                };
                if let Some(hz) = candidate_hz {
                    minimal_dm.dmDisplayFrequency = hz;
                }
                minimal_dm.Anonymous1.Anonymous2.dmPosition.x = pos_x;
                minimal_dm.Anonymous1.Anonymous2.dmPosition.y = 0;

                let retry_rc = ChangeDisplaySettingsExW(
                    dev_name_w,
                    &minimal_dm,
                    ptr::null_mut(),
                    CDS_UPDATEREGISTRY,
                    ptr::null_mut(),
                );
                if retry_rc == 0 {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "win.vdd",
                        &format!(
                            "ChangeDisplaySettingsExW minimal direct apply succeeded dev={dev_name} mode={target_w}x{target_h}@{}",
                            candidate_hz.unwrap_or(0)
                        ),
                    );
                    return WinApplyModeResult::Applied;
                }
                last_retry_rc = retry_rc;
            }
        }
        if orient_to_apply.is_none() {
            break;
        }
    }
    if should_log_cds_failure(dev_name, target_w, target_h, "failed", win_monotonic_ms()) {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "win.vdd",
            &format!(
                "ChangeDisplaySettingsExW failed dev={dev_name} stage={last_stage} rc={last_rc} retry_rc={last_retry_rc} mode={target_w}x{target_h}@{last_hz} orient={last_orient:?} attempts={attempts} enum_modes={enum_modes_count}"
            ),
        );
    }
    WinApplyModeResult::Failed
}

/// Enumerates live GDI display adapter entries (including `DeviceID`) across active display slots.
fn enumerate_win_display_adapter_entries() -> Vec<WinDisplayAdapterEntry> {
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
    const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x0000_0004;
    const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;

    let mut out = Vec::new();
    unsafe {
        for dev_idx in 0..WIN_ENUM_DISPLAY_DEVICES_CAP {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(windows::core::PCWSTR::null(), dev_idx, &mut dd, 0).as_bool() {
                break;
            }
            if (dd.StateFlags.0 & DISPLAY_DEVICE_MIRRORING_DRIVER) != 0 {
                continue;
            }
            let dev_name = utf16_z_to_string(&dd.DeviceName);
            if dev_name.is_empty() {
                continue;
            }
            let desc = utf16_z_to_string(&dd.DeviceString);
            let dev_str = desc.to_ascii_lowercase();
            let dev_id = utf16_z_to_string(&dd.DeviceID).to_ascii_lowercase();
            let looks_virtual = !dev_str.contains("basic display")
                && !dev_str.contains("basic render")
                && !is_win_rdp_display_adapter_name(&dev_str)
                && is_indirect_or_virtual_adapter_name(&dev_str);
            let attached = (dd.StateFlags.0 & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) != 0;
            let primary = (dd.StateFlags.0 & DISPLAY_DEVICE_PRIMARY_DEVICE) != 0;
            out.push(WinDisplayAdapterEntry {
                dev_name,
                desc,
                dev_str,
                dev_id,
                attached,
                primary,
                looks_virtual,
            });
        }
    }
    out
}

/// Enumerates `(device_name, device_string_lower, is_attached_to_desktop, looks_virtual)` across
/// active GDI display slots.
fn enumerate_win_display_adapter_details() -> Vec<(String, String, bool, bool)> {
    enumerate_win_display_adapter_entries()
        .into_iter()
        .map(|entry| (entry.dev_name, entry.dev_str, entry.attached, entry.looks_virtual))
        .collect()
}

fn dump_win_display_adapters_for_diag(reason: &str) {
    let entries: Vec<WinDiagAdapterEntry> = enumerate_win_display_adapter_entries()
        .into_iter()
        .map(|e| WinDiagAdapterEntry {
            dev_name: e.dev_name,
            desc: e.desc,
            dev_id_low: e.dev_id,
            attached: e.attached,
            primary: e.primary,
            is_virtual: e.looks_virtual,
        })
        .collect();
    let joined = format_win_display_adapters_diag_summary(&entries);
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Warn,
        "win.vdd",
        &format!("VIRTUAL_DISPLAY_IDD_MISSING ({reason}) adapters=[{joined}]"),
    );
}

/// Enumerates `(device_name, is_attached_to_desktop, looks_virtual)` across active GDI display slots.
fn enumerate_win_display_adapters_state() -> Vec<(String, bool, bool)> {
    enumerate_win_display_adapter_details()
        .into_iter()
        .map(|(name, _, attached, looks_virtual)| (name, attached, looks_virtual))
        .collect()
}

fn try_attach_idle_windows_output(
    target_w: u32,
    target_h: u32,
    target_hz: u32,
    pos_x: i32,
    prefer_virtual_only: bool,
    failed_devices: &mut std::collections::HashSet<(String, u32, u32)>,
) -> Option<String> {
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
    const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;

    unsafe {
        for dev_idx in 0..WIN_ENUM_DISPLAY_DEVICES_CAP {
            let mut dd = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(windows::core::PCWSTR::null(), dev_idx, &mut dd, 0).as_bool() {
                break;
            }
            if (dd.StateFlags.0 & DISPLAY_DEVICE_MIRRORING_DRIVER) != 0
                || (dd.StateFlags.0 & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) != 0
            {
                continue;
            }
            let dev_name = utf16_z_to_string(&dd.DeviceName);
            if dev_name.is_empty() {
                continue;
            }
            let dev_str = utf16_z_to_string(&dd.DeviceString).to_ascii_lowercase();
            let dev_id = utf16_z_to_string(&dd.DeviceID).to_ascii_lowercase();
            if is_third_party_remote_vdd_adapter(&dev_str, &dev_id) {
                continue;
            }
            let looks_virtual = !dev_str.contains("basic display")
                && !dev_str.contains("basic render")
                && !is_win_rdp_display_adapter_name(&dev_str)
                && is_indirect_or_virtual_adapter_name(&dev_str);
            if prefer_virtual_only && !looks_virtual {
                continue;
            }
            if !prefer_virtual_only
                && (dev_str.contains("basic render") || dev_str.contains("basic display"))
            {
                continue;
            }
            let fail_key = (dev_name.to_ascii_lowercase(), target_w, target_h);
            if failed_devices.contains(&fail_key) {
                continue;
            }

            match apply_mode_to_windows_display_device(
                &dev_name,
                dd.DeviceName.as_ptr(),
                target_w,
                target_h,
                target_hz,
                pos_x,
            ) {
                WinApplyModeResult::Applied => return Some(dev_name),
                WinApplyModeResult::Failed => {
                    failed_devices.insert(fail_key);
                }
                WinApplyModeResult::NoModes => {}
            }
        }
    }
    None
}

/// Adopts an `IddCx` (`MttVDD`, or an already-attached generic non-MttVDD IDD such as
/// `ParsecVDA`/`SudoVDA`/`usbmmidd`/`IddSampleDriver` as fallback) virtual output, switching
/// Duplicate/Clone topology to Extended Desktop when needed and applying the requested
/// `(target_w, target_h, target_hz)` mode. Competing remote-app virtual displays (ToDesk/UU/
/// Sunlogin/Oray/AnyDesk/RustDesk/NetEase/GameViewer) are always excluded, and unattached
/// third-party/generic slots never set `has_unattached_virtual` or trigger `SetDisplayConfig(EXTEND)`.
#[allow(clippy::too_many_arguments)]
fn try_adopt_attached_virtual_windows_output(
    target_w: u32,
    target_h: u32,
    target_hz: u32,
    pos_x: i32,
    before_attached_virtual: &std::collections::HashSet<String>,
    already_tracked: &std::collections::HashSet<String>,
    extend_budget: &mut u8,
    failed_devices: &mut std::collections::HashSet<(String, u32, u32)>,
) -> Option<String> {
    const SDC_TOPOLOGY_EXTEND: u32 = 0x0000_0004;
    const SDC_APPLY: u32 = 0x0000_0080;
    const SDC_ALLOW_CHANGES: u32 = 0x0000_0400;

    let is_preferred_adoptable_entry = |dev_str: &str, dev_id: &str| -> bool {
        !(is_win_rdp_display_adapter_name(dev_str)
            || is_third_party_remote_vdd_adapter(dev_str, dev_id))
    };
    let is_generic_fallback_entry = |dev_str: &str, dev_id: &str| -> bool {
        !is_win_rdp_display_adapter_name(dev_str)
            && !is_competing_remote_app_vdd_adapter(dev_str, dev_id)
            && is_generic_non_mtt_idd_adapter(dev_str, dev_id)
    };

    let mut entries = enumerate_win_display_adapter_entries();
    let attached_total = entries.iter().filter(|e| e.attached).count();
    let has_physical = entries.iter().any(|e| e.attached && !e.looks_virtual);
    let has_any_virtual = entries
        .iter()
        .any(|e| e.looks_virtual && is_preferred_adoptable_entry(&e.dev_str, &e.dev_id));
    let has_unattached_virtual = entries.iter().any(|e| {
        !e.attached && e.looks_virtual && is_preferred_adoptable_entry(&e.dev_str, &e.dev_id)
    });

    // If Windows defaulted a newly hotplugged virtual monitor to Duplicate/Clone mode OR left it
    // unattached under "PC screen only" (`att == false`), switch topology to Extend first!
    // Only consider preferred non-third-party virtual outputs so dormant ToDesk/UU or unattached
    // stale generic IDD slots never trigger bogus `SetDisplayConfig(EXTEND)` calls.
    if has_physical && has_any_virtual && *extend_budget > 0 {
        let live_mons = enumerate_sorted_monitors_win32();
        let overlapping_origins = live_mons.len() >= 2
            && live_mons
                .iter()
                .filter(|m| m.origin_x == 0 && m.origin_y == 0)
                .count()
                >= 2;
        if has_unattached_virtual || live_mons.len() < attached_total || overlapping_origins {
            *extend_budget = extend_budget.saturating_sub(1);
            unsafe {
                let mut rc = SetDisplayConfig(
                    0,
                    ptr::null(),
                    0,
                    ptr::null(),
                    SDC_APPLY | SDC_TOPOLOGY_EXTEND | SDC_ALLOW_CHANGES,
                );
                if rc != 0 {
                    rc = SetDisplayConfig(
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        SDC_APPLY | SDC_TOPOLOGY_EXTEND,
                    );
                }
                if rc != 0 {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "win.vdd",
                        &format!(
                            "SetDisplayConfig(EXTEND) failed rc={rc} live_mons={} attached_total={attached_total} unattached_virtual={has_unattached_virtual}",
                            live_mons.len()
                        ),
                    );
                } else if has_unattached_virtual {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "win.vdd",
                        &format!(
                            "SetDisplayConfig(EXTEND) succeeded to attach hotplugged virtual output (live_mons={} attached_total={attached_total})",
                            live_mons.len()
                        ),
                    );
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
            entries = enumerate_win_display_adapter_entries();
        }
    }

    // Prioritize freshly hotplugged / unclaimed `MttVDD` outputs, then fall back to already-attached
    // generic non-MttVDD IDDs (`ParsecVDA`/`SudoVDA`/`usbmmidd`/`IddSampleDriver`), while never
    // adopting competing remote-app virtual displays (ToDesk/UU/Sunlogin/etc.).
    let candidate = entries
        .iter()
        .find(|e| {
            e.attached
                && e.looks_virtual
                && !before_attached_virtual.contains(&e.dev_name)
                && !already_tracked.contains(&e.dev_name)
                && is_preferred_adoptable_entry(&e.dev_str, &e.dev_id)
        })
        .or_else(|| {
            entries.iter().find(|e| {
                e.attached
                    && e.looks_virtual
                    && !already_tracked.contains(&e.dev_name)
                    && is_preferred_adoptable_entry(&e.dev_str, &e.dev_id)
            })
        })
        .or_else(|| {
            entries.iter().find(|e| {
                e.attached
                    && e.looks_virtual
                    && !before_attached_virtual.contains(&e.dev_name)
                    && !already_tracked.contains(&e.dev_name)
                    && is_generic_fallback_entry(&e.dev_str, &e.dev_id)
            })
        })
        .or_else(|| {
            entries.iter().find(|e| {
                e.attached
                    && e.looks_virtual
                    && !already_tracked.contains(&e.dev_name)
                    && is_generic_fallback_entry(&e.dev_str, &e.dev_id)
            })
        })
        .map(|e| e.dev_name.clone())?;

    let effective_x = if has_physical {
        unsafe {
            (GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN)).max(pos_x)
        }
    } else {
        0
    };
    let dev_w = wide_z(&candidate);
    let fail_key = (candidate.to_ascii_lowercase(), target_w, target_h);
    let mode_res = if failed_devices.contains(&fail_key) {
        WinApplyModeResult::Failed
    } else {
        apply_mode_to_windows_display_device(
            &candidate,
            dev_w.as_ptr(),
            target_w,
            target_h,
            target_hz,
            effective_x,
        )
    };
    if mode_res == WinApplyModeResult::NoModes {
        return None;
    }
    if mode_res == WinApplyModeResult::Failed && failed_devices.insert(fail_key) {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "win.vdd",
            &format!(
                "try_adopt_attached_virtual_windows_output mode_apply_failed dev={candidate} req={target_w}x{target_h}@{target_hz} x={effective_x}"
            ),
        );
    }
    if !has_physical {
        let _ = set_windows_primary_display_device(&candidate);
    }
    Some(candidate)
}

fn set_windows_primary_display_device(dev_name: &str) -> bool {
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, DEVMODE_FIELD_FLAGS, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
    };
    const CDS_UPDATEREGISTRY: u32 = 0x0000_0001;
    const CDS_SET_PRIMARY: u32 = 0x0000_0010;
    const CDS_NORESET: u32 = 0x1000_0000;
    const DM_POSITION: u32 = 0x0000_0020;

    let dev_w = wide_z(dev_name);
    unsafe {
        let mut dm = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !EnumDisplaySettingsW(
            windows::core::PCWSTR(dev_w.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut dm,
        )
        .as_bool()
        {
            return false;
        }
        dm.Anonymous1.Anonymous2.dmPosition.x = 0;
        dm.Anonymous1.Anonymous2.dmPosition.y = 0;
        dm.dmFields |= DEVMODE_FIELD_FLAGS(DM_POSITION);
        let staged = ChangeDisplaySettingsExW(
            dev_w.as_ptr(),
            &dm,
            ptr::null_mut(),
            CDS_SET_PRIMARY | CDS_UPDATEREGISTRY | CDS_NORESET,
            ptr::null_mut(),
        );
        if staged != 0 {
            return false;
        }
        ChangeDisplaySettingsExW(ptr::null(), ptr::null(), ptr::null_mut(), 0, ptr::null_mut()) == 0
    }
}

fn write_auto_virtual_display_marker(virt_dev: &str, prev_primary: Option<&str>) {
    let Some(dir) = WIN_USER_DATA_DIR.get() else {
        return;
    };
    let payload = serde_json::json!({
        "virtual_device": virt_dev,
        "prev_primary": prev_primary,
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join(AUTO_VIRTUAL_DISPLAY_MARKER), bytes);
    }
}

static WIN_SCREEN_OFF_BLACK_STREAK: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(0);
static WIN_VDD_UNAVAILABLE_UNTIL_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn record_win_frame_for_screen_off_detector(is_virtual: bool, rgba: &[u8], dxgi_failed: bool) {
    if is_virtual || !super::is_headless_virtual_display_enabled() {
        WIN_SCREEN_OFF_BLACK_STREAK.store(0, Ordering::Release);
        return;
    }
    let power_off = WIN_DISPLAY_POWER_OFF.load(Ordering::Acquire);
    // Cover both DPMS/console display power-off (`GUID_CONSOLE_DISPLAY_STATE == 0`) AND
    // physical monitor power-button off / cable unplug where Windows never fires a power event
    // but DXGI fails to attach and GDI returns consecutive all-black frames.
    if !(power_off || (dxgi_failed && WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire))) {
        WIN_SCREEN_OFF_BLACK_STREAK.store(0, Ordering::Release);
        return;
    }
    if power_off {
        let off_at = WIN_DISPLAY_POWER_OFF_AT_MS.load(Ordering::Acquire);
        if off_at > 0 && win_monotonic_ms().saturating_sub(off_at) < 900 {
            return;
        }
    }
    if !is_sampled_rgba_all_black(rgba) {
        WIN_SCREEN_OFF_BLACK_STREAK.store(0, Ordering::Release);
        return;
    }
    let streak = WIN_SCREEN_OFF_BLACK_STREAK
        .fetch_add(1, Ordering::AcqRel)
        .saturating_add(1);
    let threshold = if power_off { 2 } else { 4 };
    if streak >= threshold {
        spawn_screen_off_virtual_display_takeover_debounced();
    }
}

fn ensure_auto_virtual_display_for_screen_off(reason: &str) -> bool {
    if cfg!(test) || !super::is_headless_virtual_display_enabled() {
        return false;
    }
    if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
        return true;
    }
    let now_ms = win_monotonic_ms().max(1);
    let last_attempt = WIN_AUTO_VIRTUAL_DISPLAY_LAST_ATTEMPT_MS.load(Ordering::Acquire);
    let backoff_until = WIN_VDD_UNAVAILABLE_UNTIL_MS.load(Ordering::Acquire);
    if (last_attempt > 0 && now_ms.saturating_sub(last_attempt) < 4_000) || now_ms < backoff_until {
        return false;
    }
    let op_lock = WIN_AUTO_VD_LOCK.get_or_init(|| std::sync::Mutex::new(()));
    let Ok(_guard) = op_lock.lock() else {
        return false;
    };
    if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
        return true;
    }
    WIN_AUTO_VIRTUAL_DISPLAY_LAST_ATTEMPT_MS.store(now_ms, Ordering::Release);

    let (w, h, hz, prev_primary_dev) = WIN_LAST_LIVE_PHYSICAL_MONITOR
        .get()
        .and_then(|lk| lk.lock().ok())
        .map(|g| (g.0, g.1, g.2, g.3.clone()))
        .unwrap_or((1920, 1080, 60, None));

    // Allow unattended zero-prompt offline driver provisioning whenever we already hold
    // administrator rights OR `KuKuRemoteService` SYSTEM worker is reachable, so a headless PC
    // works immediately out-of-the-box without requiring the user to pre-open Wireless Display.
    let can_silent_install =
        is_process_elevated_win32() || crate::win_service::is_uac_bridge_available_fast();

    match create_virtual_display_internal(
        w,
        h,
        hz,
        false,
        Some("KuKu-VirtualDisplay"),
        None,
        can_silent_install,
    ) {
        Ok(created_id) => {
            WIN_VDD_UNAVAILABLE_UNTIL_MS.store(0, Ordering::Release);
            let mons = enumerate_sorted_monitors_win32();
            let (real_phys_cnt, _, _) = count_windows_display_kinds(&mons);
            let virt_dev_opt = mons
                .iter()
                .find(|m| m.id == created_id || m.is_virtual)
                .and_then(|m| resolve_win_monitor_device(m).map(|(_, k)| k))
                .or_else(|| {
                    WIN_ATTACHED_VIRTUAL_OUTPUTS
                        .get()
                        .and_then(|lk| lk.lock().ok())
                        .and_then(|s| s.iter().next().cloned())
                });
            if let Some(ref virt_dev) = virt_dev_opt {
                if WIN_DISPLAY_POWER_OFF.load(Ordering::Acquire) || real_phys_cnt == 0 {
                    let _ = set_windows_primary_display_device(virt_dev);
                }
                let st_lock = WIN_AUTO_VIRTUAL_DISPLAY_STATE
                    .get_or_init(|| std::sync::Mutex::new((None, None)));
                if let Ok(mut sg) = st_lock.lock() {
                    *sg = (Some(virt_dev.clone()), prev_primary_dev.clone());
                }
                write_auto_virtual_display_marker(virt_dev, prev_primary_dev.as_deref());
            }
            WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.store(true, Ordering::Release);
            reset_win_capture_caches();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.virtual_display",
                &format!(
                    "Windows headless/screen-off virtual display takeover active ({reason}, silent_install={can_silent_install}): {created_id} ({w}x{h}@{hz}Hz)"
                ),
            );
            true
        }
        Err(err) => {
            WIN_VDD_UNAVAILABLE_UNTIL_MS.store(now_ms.saturating_add(30_000), Ordering::Release);
            let prev_warn = WIN_VDD_MISSING_WARNED_MS.load(Ordering::Relaxed);
            if now_ms.saturating_sub(prev_warn) >= 30_000
                && WIN_VDD_MISSING_WARNED_MS
                    .compare_exchange(prev_warn, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "video.virtual_display",
                    &format!("screen-off virtual display takeover unavailable ({reason}): {err}"),
                );
            }
            false
        }
    }
}

pub fn ensure_headless_virtual_display_if_needed() -> bool {
    if cfg!(test) || !super::is_headless_virtual_display_enabled() {
        return false;
    }
    if is_windows_remote_rdp_session() {
        return false;
    }
    if IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        let _ = sync_calling_thread_to_input_desktop();
    }
    let mons = enumerate_sorted_monitors_win32();
    let (real_phys_cnt, virt_cnt, basic_only) = count_windows_display_kinds(&mons);
    if real_phys_cnt > 0 || virt_cnt > 0 {
        return virt_cnt > 0;
    }
    if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
        WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.store(false, Ordering::Release);
        WIN_AUTO_VIRTUAL_DISPLAY_LAST_ATTEMPT_MS.store(0, Ordering::Release);
    }
    let reason = if basic_only {
        "startup_basic_display_only"
    } else {
        "startup_headless_no_monitor"
    };
    ensure_auto_virtual_display_for_screen_off(reason)
}

pub fn on_headless_virtual_display_pref_changed(enabled: bool) {
    if cfg!(test) {
        return;
    }
    if enabled {
        std::thread::Builder::new()
            .name("kuku-win-headless-check".into())
            .spawn(|| {
                let _ = ensure_headless_virtual_display_if_needed();
            })
            .ok();
    } else if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
        std::thread::Builder::new()
            .name("kuku-win-headless-off".into())
            .spawn(|| {
                restore_auto_virtual_display_if_active();
            })
            .ok();
    }
}

pub fn virtual_display_host_status() -> super::VirtualDisplayHostStatus {
    let probe = crate::win_vdd::probe_windows_vdd_environment();
    let mons = enumerate_sorted_monitors_win32();
    let (real_phys_cnt, virt_cnt, basic_only) = count_windows_display_kinds(&mons);
    let any_driver = probe.wudf_registered || has_windows_virtual_display_driver();
    let driver_active = probe.pipe_reachable || virt_cnt > 0;
    let can_silent_install =
        is_process_elevated_win32() || crate::win_service::is_uac_bridge_available_fast();
    let driver_name = if probe.wudf_registered || probe.pipe_reachable {
        format!("MttVDD {}", crate::win_vdd::VDD_RELEASE_VERSION)
    } else if any_driver {
        "Indirect Display Driver (IDD)".to_owned()
    } else {
        String::new()
    };

    let (status_code, detail) = if !probe.os_compatible {
        (
            "os_too_old".to_owned(),
            format!(
                "Windows build {} / IddCx.dll={} does not meet IddCx0102 minimum (Win10 1809+ build 17763)",
                probe.os_build, probe.iddcx_present
            ),
        )
    } else if driver_active {
        (
            "ready".to_owned(),
            format!(
                "D3D11 SwapChain · GPU: {} · {} physical / {} virtual",
                probe.preferred_gpu, real_phys_cnt, virt_cnt
            ),
        )
    } else if any_driver {
        (
            "driver_disabled".to_owned(),
            format!(
                "Driver registered ({}) but inactive; will wake automatically when needed",
                driver_name
            ),
        )
    } else {
        (
            "driver_missing".to_owned(),
            format!(
                "Offline-bundled MttVDD {} ready to install (GPU: {})",
                crate::win_vdd::VDD_RELEASE_VERSION,
                probe.preferred_gpu
            ),
        )
    };

    super::VirtualDisplayHostStatus {
        supported: true,
        platform: "windows".to_owned(),
        driver_installed: any_driver,
        driver_active,
        driver_name,
        os_compatible: probe.os_compatible,
        os_build: probe.os_build,
        iddcx_present: probe.iddcx_present,
        preferred_gpu: probe.preferred_gpu,
        physical_display_count: real_phys_cnt,
        virtual_display_count: virt_cnt,
        basic_display_only: basic_only,
        headless_takeover_active: WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire),
        headless_auto_enabled: super::is_headless_virtual_display_enabled(),
        can_silent_install,
        status_code,
        detail,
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
    let probe = crate::win_vdd::probe_windows_vdd_environment();
    if !probe.os_compatible {
        return Err(format!(
            "VIRTUAL_DISPLAY_OS_UNSUPPORTED: Windows build {} lacks IddCx0102 support (requires Win10 1809+)",
            probe.os_build
        ));
    }
    if activate_now {
        let w = width.unwrap_or(1920).clamp(800, 3840);
        let h = height.unwrap_or(1080).clamp(600, 2160);
        let hd = hi_dpi.unwrap_or(false);
        let _ = create_virtual_display(w, h, 60, hd, Some("KuKu-VirtualDisplay"), None)?;
    } else {
        let mons = enumerate_sorted_monitors_win32();
        let (real_phys_cnt, virt_cnt, _) = count_windows_display_kinds(&mons);
        // On a headless host with 0 real physical displays and headless mode ON, activate 1 screen
        // immediately; on a normal PC with a physical monitor, pre-stage the driver at count=0.
        let initial_count = if virt_cnt > 0 {
            virt_cnt
        } else if real_phys_cnt == 0 && super::is_headless_virtual_display_enabled() {
            1
        } else {
            0
        };
        crate::win_vdd::ensure_windows_vdd_provisioned_and_active(1920, 1080, 60, initial_count)?;
        invalidate_windows_vdd_cache();
        reset_win_capture_caches();
    }
    Ok(virtual_display_host_status())
}

const fn should_keep_auto_virtual_display_active(
    has_live_physical: bool,
    had_prev_primary_physical: bool,
    headless_enabled: bool,
    has_remote_controller: bool,
) -> bool {
    if has_live_physical {
        return false;
    }
    if had_prev_primary_physical {
        has_remote_controller
    } else {
        headless_enabled
    }
}

fn spawn_auto_virtual_display_restore_debounced(reason: &'static str) {
    static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if cfg!(test) || !WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    if PENDING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kuku-win-vdrestore-hp".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            PENDING.store(false, Ordering::Release);
            if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "video.virtual_display",
                    &format!("checking auto virtual display restore on {reason}"),
                );
                restore_auto_virtual_display_if_active();
                on_win_display_topology_changed();
            }
        });
}

pub fn restore_auto_virtual_display_if_active() {
    if cfg!(test) || !WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let op_lock = WIN_AUTO_VD_LOCK.get_or_init(|| std::sync::Mutex::new(()));
    let Ok(_guard) = op_lock.lock() else {
        return;
    };
    if !WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let (virt_dev_opt, prev_primary_opt) = WIN_AUTO_VIRTUAL_DISPLAY_STATE
        .get()
        .and_then(|lk| lk.lock().ok())
        .map(|g| (g.0.clone(), g.1.clone()))
        .unwrap_or((None, None));

    // Wait briefly on display wake for the physical monitor to finish hotplugging/reattaching so we
    // never leave Windows with 0 active displays when detaching the temporary virtual head.
    // Also probe `QDC_ALL_PATHS` because USB-C DisplayPort monitors can reconnect as
    // `target_available == 1` while keeping `DISPLAYCONFIG_PATH_ACTIVE == 0` under MttVDD topology.
    let mut restored_primary = false;
    let mut has_live_physical = false;
    let mut has_connected_inactive_physical = false;
    for attempt in 0..4u8 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        let mons = enumerate_sorted_monitors_win32();
        has_live_physical = mons
            .iter()
            .any(|m| !m.is_virtual && !is_win_monitor_basic_display(m));
        if has_live_physical {
            if let Some(ref prev_primary) = prev_primary_opt {
                restored_primary = set_windows_primary_display_device(prev_primary);
                if restored_primary {
                    break;
                }
            }
            if let Some(phys_mon) = mons
                .iter()
                .find(|m| !m.is_virtual && !is_win_monitor_basic_display(m))
                && let Some((_, phys_dev)) = resolve_win_monitor_device(phys_mon)
                && set_windows_primary_display_device(&phys_dev)
            {
                restored_primary = true;
                break;
            }
        } else {
            has_connected_inactive_physical = has_connected_physical_ccd_target();
            if has_connected_inactive_physical && attempt >= 1 {
                break;
            }
        }
    }

    let has_physical_present = has_live_physical || has_connected_inactive_physical;
    // Keep the virtual display alive ONLY when:
    // 1. The host is truly headless (`prev_primary_opt.is_none()`) with headless mode enabled, OR
    // 2. A physical monitor existed (`prev_primary_opt.is_some()`) and a remote controller is
    //    still connected (`WIN_HAS_REMOTE_CONTROLLER`), so screen-off streaming stays active.
    // Once all controllers disconnect on a host that had a physical monitor, OR any real physical
    // target (active or inactive USB-C DP in CCD `QDC_ALL_PATHS`) returns, tear down the temporary
    // virtual display cleanly.
    if should_keep_auto_virtual_display_active(
        has_physical_present,
        prev_primary_opt.is_some(),
        super::is_headless_virtual_display_enabled(),
        WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire),
    ) {
        return;
    }

    if let Some(st_lock) = WIN_AUTO_VIRTUAL_DISPLAY_STATE.get()
        && let Ok(mut g) = st_lock.lock()
    {
        g.0 = None;
        g.1 = None;
    }
    WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.store(false, Ordering::Release);
    WIN_SCREEN_OFF_BLACK_STREAK.store(0, Ordering::Release);
    if let Some(virt_dev) = virt_dev_opt {
        let _ = detach_windows_virtual_output_by_name(&virt_dev);
    }
    let reengaged = reengage_windows_physical_displays_if_dark("auto_vd_restore");
    if !restored_primary && reengaged {
        if let Some(ref prev_primary) = prev_primary_opt {
            restored_primary = set_windows_primary_display_device(prev_primary);
        }
        if !restored_primary {
            let mons = enumerate_sorted_monitors_win32();
            if let Some(phys_mon) = mons
                .iter()
                .find(|m| !m.is_virtual && !is_win_monitor_basic_display(m))
                && let Some((_, phys_dev)) = resolve_win_monitor_device(phys_mon)
            {
                let _ = set_windows_primary_display_device(&phys_dev);
            }
        }
    }
    if let Some(dir) = WIN_USER_DATA_DIR.get() {
        let _ = std::fs::remove_file(dir.join(AUTO_VIRTUAL_DISPLAY_MARKER));
    }
    reset_win_capture_caches();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "video.virtual_display",
        &format!(
            "restored physical display and detached temporary screen-off virtual display (live_phys={has_live_physical}, ccd_inactive_phys={has_connected_inactive_physical}, reengaged={reengaged})"
        ),
    );
}

fn spawn_screen_off_virtual_display_takeover_debounced() {
    static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire)
        || !WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire)
    {
        return;
    }
    let now_ms = win_monotonic_ms().max(1);
    let last_attempt = WIN_AUTO_VIRTUAL_DISPLAY_LAST_ATTEMPT_MS.load(Ordering::Acquire);
    let backoff_until = WIN_VDD_UNAVAILABLE_UNTIL_MS.load(Ordering::Acquire);
    if (last_attempt > 0 && now_ms.saturating_sub(last_attempt) < 4_000) || now_ms < backoff_until {
        return;
    }
    if PENDING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kuku-win-vdtakeover".into())
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(380));
            PENDING.store(false, Ordering::Release);
            if WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire)
                && super::is_headless_virtual_display_enabled()
                && (WIN_DISPLAY_POWER_OFF.load(Ordering::Acquire)
                    || {
                        let mons = enumerate_sorted_monitors_win32();
                        let (real_phys, virt_cnt, _) = count_windows_display_kinds(&mons);
                        mons.is_empty() || (real_phys == 0 && virt_cnt == 0)
                    }
                    || WIN_SCREEN_OFF_BLACK_STREAK.load(Ordering::Acquire) >= 4)
            {
                let _ = ensure_auto_virtual_display_for_screen_off("console_display_off");
            }
        });
}

fn is_win_device_kuku_managed_virtual(dev_key: &str) -> bool {
    if dev_key.is_empty() {
        return false;
    }
    let in_manual = WIN_ATTACHED_VIRTUAL_OUTPUTS
        .get()
        .and_then(|lk| lk.lock().ok())
        .is_some_and(|set| set.iter().any(|d| d.eq_ignore_ascii_case(dev_key)));
    if in_manual {
        return true;
    }
    if WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire)
        && WIN_AUTO_VIRTUAL_DISPLAY_STATE
            .get()
            .and_then(|lk| lk.lock().ok())
            .is_some_and(|g| {
                g.0.as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(dev_key))
            })
    {
        return true;
    }
    // Across process restarts or prelogin service handoffs, treat any live MttVDD output as managed
    // when KuKu Remote provisioned and owns the `MttVDD` installation (`kuku_managed_vdd.json`).
    crate::win_vdd::is_kuku_managed_mtt_vdd()
        && enumerate_win_display_adapter_details().iter().any(|(name, desc, attached, virt)| {
            *attached
                && *virt
                && name.eq_ignore_ascii_case(dev_key)
                && is_mtt_vdd_adapter_string(desc)
        })
}

/// Returns `true` ONLY when `monitor` is a virtual display that KuKu Remote itself created or
/// adopted in the active session (`WIN_ATTACHED_VIRTUAL_OUTPUTS` / `WIN_AUTO_VIRTUAL_DISPLAY_STATE` /
/// KuKu-managed `MttVDD`), excluding pre-existing permanent third-party virtual displays.
pub fn is_managed_virtual_monitor(monitor: &DesktopMonitorInfo) -> bool {
    if !monitor.is_virtual || monitor.id == super::ALL_MONITORS_TARGET_ID {
        return false;
    }
    resolve_win_monitor_device(monitor)
        .is_some_and(|(_, dev_key)| is_win_device_kuku_managed_virtual(&dev_key))
}

fn detach_windows_virtual_output_by_name(dev_name: &str) -> Result<(), String> {
    const CDS_UPDATEREGISTRY: u32 = 0x0000_0001;
    const CDS_NORESET: u32 = 0x1000_0000;
    const DM_POSITION: u32 = 0x0000_0020;
    const DM_PELSWIDTH: u32 = 0x0008_0000;
    const DM_PELSHEIGHT: u32 = 0x0010_0000;

    let remaining = WIN_ATTACHED_VIRTUAL_OUTPUTS
        .get()
        .and_then(|lk| lk.lock().ok())
        .map(|g| {
            g.iter()
                .filter(|d| !d.eq_ignore_ascii_case(dev_name))
                .count() as u32
        })
        .unwrap_or(0);

    let mtt_torn_down = if remaining == 0 && crate::win_vdd::is_kuku_managed_mtt_vdd() {
        crate::win_vdd::disable_mtt_vdd_driver()
    } else if remaining > 0 && crate::win_vdd::is_mtt_vdd_pipe_reachable() {
        crate::win_vdd::set_mtt_vdd_display_count(remaining)
    } else {
        false
    };

    if mtt_torn_down {
        if let Some(lk) = WIN_ATTACHED_VIRTUAL_OUTPUTS.get()
            && let Ok(mut g) = lk.lock()
        {
            g.retain(|d| !d.eq_ignore_ascii_case(dev_name));
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
        invalidate_windows_vdd_cache();
        let _ = reengage_windows_physical_displays_if_dark("vdd_detach");
        reset_win_capture_caches();
        return Ok(());
    }

    unsafe {
        let dev_w = wide_z(dev_name);
        let dm = windows::Win32::Graphics::Gdi::DEVMODEW {
            dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
            dmPelsWidth: 0,
            dmPelsHeight: 0,
            dmFields: windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(
                DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT,
            ),
            ..Default::default()
        };
        let _ = ChangeDisplaySettingsExW(
            dev_w.as_ptr(),
            &dm,
            ptr::null_mut(),
            CDS_UPDATEREGISTRY | CDS_NORESET,
            ptr::null_mut(),
        );
        let _ = ChangeDisplaySettingsExW(ptr::null(), ptr::null(), ptr::null_mut(), 0, ptr::null_mut());
    }
    if let Some(lk) = WIN_ATTACHED_VIRTUAL_OUTPUTS.get()
        && let Ok(mut g) = lk.lock()
    {
        let still_attached = enumerate_win_display_adapters_state()
            .into_iter()
            .any(|(n, att, _)| att && n.eq_ignore_ascii_case(dev_name));
        if !still_attached {
            g.retain(|d| !d.eq_ignore_ascii_case(dev_name));
        }
    }
    let has_unmanaged_virtual = enumerate_sorted_monitors_win32()
        .iter()
        .any(|m| m.is_virtual && !is_managed_virtual_monitor(m));
    if remaining == 0 && !has_unmanaged_virtual {
        let _ = run_windows_idd_toggle(false);
    }
    invalidate_windows_vdd_cache();
    reset_win_capture_caches();
    Ok(())
}

pub fn create_virtual_display(
    width: u32,
    height: u32,
    refresh_rate: u32,
    hi_dpi: bool,
    name: Option<&str>,
    scale_percent: Option<u32>,
) -> Result<String, String> {
    create_virtual_display_internal(
        width,
        height,
        refresh_rate,
        hi_dpi,
        name,
        scale_percent,
        true,
    )
}

fn create_virtual_display_internal(
    width: u32,
    height: u32,
    refresh_rate: u32,
    hi_dpi: bool,
    _name: Option<&str>,
    scale_percent: Option<u32>,
    allow_auto_install: bool,
) -> Result<String, String> {
    let target_w = width.clamp(800, 7680);
    let target_h = height.clamp(600, 4320);
    let target_hz = refresh_rate.clamp(30, 144);

    let already_tracked: std::collections::HashSet<String> = WIN_ATTACHED_VIRTUAL_OUTPUTS
        .get()
        .and_then(|lk| lk.lock().ok())
        .map(|g| g.clone())
        .unwrap_or_default();
    let before_entries = enumerate_win_display_adapter_entries();
    let before_attached_virtual: std::collections::HashSet<String> = before_entries
        .iter()
        .filter(|e| {
            e.attached
                && e.looks_virtual
                && !is_win_rdp_display_adapter_name(&e.dev_str)
                && !is_competing_remote_app_vdd_adapter(&e.dev_str, &e.dev_id)
        })
        .map(|e| e.dev_name.clone())
        .collect();
    let has_attached_generic_idd = before_entries.iter().any(|e| {
        e.attached
            && e.looks_virtual
            && !is_win_rdp_display_adapter_name(&e.dev_str)
            && !is_competing_remote_app_vdd_adapter(&e.dev_str, &e.dev_id)
            && is_generic_non_mtt_idd_adapter(&e.dev_str, &e.dev_id)
    });
    let has_unclaimed_virtual = before_attached_virtual
        .iter()
        .any(|d| !already_tracked.contains(d));
    let desired_mtt_count = if has_unclaimed_virtual {
        (before_attached_virtual.len() as u32).max(1)
    } else {
        ((before_attached_virtual.len() + 1) as u32).clamp(1, 4)
    };

    let started_at = std::time::Instant::now();
    let deadline = started_at + std::time::Duration::from_secs(32);
    let mut provisioned_mtt = false;
    let mut attempted_provision_mtt = false;
    if !has_windows_virtual_display_driver() {
        if !allow_auto_install {
            if !has_attached_generic_idd {
                dump_win_display_adapters_for_diag("driver_not_installed");
                return Err("VIRTUAL_DISPLAY_IDD_MISSING: no Windows Virtual Display Driver (MttVDD / IddSampleDriver / ParsecVDD / SudoVDA) installed on the host".into());
            }
        } else {
            attempted_provision_mtt = true;
            crate::win_vdd::ensure_windows_vdd_provisioned_and_active(
                target_w,
                target_h,
                target_hz,
                desired_mtt_count,
            )?;
            invalidate_windows_vdd_cache();
            provisioned_mtt = true;
        }
    } else {
        if crate::win_vdd::is_mtt_vdd_wudf_registered() {
            attempted_provision_mtt = true;
            if let Err(err) = crate::win_vdd::ensure_windows_vdd_provisioned_and_active(
                target_w,
                target_h,
                target_hz,
                desired_mtt_count,
            ) {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "win.vdd",
                    &format!(
                        "ensure_windows_vdd_provisioned_and_active failed elapsed_ms={}: {err}",
                        started_at.elapsed().as_millis()
                    ),
                );
                let has_adoptable_virtual_output = enumerate_win_display_adapter_entries()
                    .iter()
                    .any(|e| {
                        e.looks_virtual
                            && !is_win_rdp_display_adapter_name(&e.dev_str)
                            && !is_competing_remote_app_vdd_adapter(&e.dev_str, &e.dev_id)
                            && (e.attached
                                || !is_generic_non_mtt_idd_adapter(&e.dev_str, &e.dev_id))
                    });
                if !has_adoptable_virtual_output {
                    invalidate_windows_vdd_cache();
                    dump_win_display_adapters_for_diag("mtt_provision_failed_no_vdd_output");
                    return Err(format!(
                        "VIRTUAL_DISPLAY_PROVISION_FAILED: MttVDD is registered but ensure_windows_vdd_provisioned_and_active failed with zero adoptable virtual outputs: {err}"
                    ));
                }
            } else {
                provisioned_mtt = true;
            }
            invalidate_windows_vdd_cache();
        }
        if !provisioned_mtt {
            let _ = run_windows_idd_toggle(true);
        }
    }
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "win.vdd",
        &format!(
            "create_virtual_display phase=provision elapsed_ms={} provisioned_mtt={provisioned_mtt} attempted_provision_mtt={attempted_provision_mtt} target={target_w}x{target_h}@{target_hz}",
            started_at.elapsed().as_millis(),
        ),
    );

    for pass in 0..2u8 {
        if std::time::Instant::now() >= deadline {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Error,
                "win.vdd",
                &format!(
                    "create_virtual_display phase=timeout elapsed_ms={} pass={pass} target={target_w}x{target_h}@{target_hz}",
                    started_at.elapsed().as_millis(),
                ),
            );
            dump_win_display_adapters_for_diag("create_timeout");
            return Err(format!(
                "VIRTUAL_DISPLAY_TIMEOUT: exceeded 32s deadline after {}ms while creating {target_w}x{target_h}@{target_hz}",
                started_at.elapsed().as_millis(),
            ));
        }
        if pass == 1 {
            if !allow_auto_install || provisioned_mtt || attempted_provision_mtt {
                break;
            }
            // Stale third-party registry remnants produced 0 virtual outputs; auto-provision MttVDD!
            attempted_provision_mtt = true;
            let pass1_prov_start = std::time::Instant::now();
            crate::win_vdd::ensure_windows_vdd_provisioned_and_active(
                target_w,
                target_h,
                target_hz,
                desired_mtt_count,
            )?;
            invalidate_windows_vdd_cache();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "win.vdd",
                &format!(
                    "create_virtual_display phase=pass1_provision elapsed_ms={} total_elapsed_ms={}",
                    pass1_prov_start.elapsed().as_millis(),
                    started_at.elapsed().as_millis(),
                ),
            );
        }

        let pass_started = std::time::Instant::now();
        let mut extend_budget: u8 = 2;
        let mut failed_devices: std::collections::HashSet<(String, u32, u32)> =
            std::collections::HashSet::new();
        let max_attempts = if allow_auto_install { 24u8 } else { 6u8 };
        for attempt in 0..max_attempts {
            if std::time::Instant::now() >= deadline {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Error,
                    "win.vdd",
                    &format!(
                        "create_virtual_display phase=timeout elapsed_ms={} pass={pass} attempt={attempt} extend_used={}",
                        started_at.elapsed().as_millis(),
                        2u8.saturating_sub(extend_budget),
                    ),
                );
                dump_win_display_adapters_for_diag("create_timeout");
                return Err(format!(
                    "VIRTUAL_DISPLAY_TIMEOUT: exceeded 32s deadline after {}ms while creating {target_w}x{target_h}@{target_hz}",
                    started_at.elapsed().as_millis(),
                ));
            }
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(140));
            }
            let has_attached = !enumerate_sorted_monitors_win32().is_empty();
            let pos_x = if has_attached {
                unsafe {
                    (GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN))
                        .max(1920)
                }
            } else {
                0
            };

            let mut applied_w = target_w;
            let mut applied_h = target_h;
            let extend_before = extend_budget;
            let mut acquired = try_attach_idle_windows_output(
                target_w,
                target_h,
                target_hz,
                pos_x,
                true,
                &mut failed_devices,
            )
            .or_else(|| {
                try_adopt_attached_virtual_windows_output(
                    target_w,
                    target_h,
                    target_hz,
                    pos_x,
                    &before_attached_virtual,
                    &already_tracked,
                    &mut extend_budget,
                    &mut failed_devices,
                )
            });
            if acquired.is_none()
                && attempt >= 4
                && (target_w != 1920 || target_h != 1080)
            {
                let mut zero_extend_budget = 0u8;
                let fallback_extend_budget = if extend_budget < extend_before {
                    &mut zero_extend_budget
                } else {
                    &mut extend_budget
                };
                acquired = try_attach_idle_windows_output(
                    1920,
                    1080,
                    60,
                    pos_x,
                    true,
                    &mut failed_devices,
                )
                .or_else(|| {
                    try_adopt_attached_virtual_windows_output(
                        1920,
                        1080,
                        60,
                        pos_x,
                        &before_attached_virtual,
                        &already_tracked,
                        fallback_extend_budget,
                        &mut failed_devices,
                    )
                });
                if acquired.is_some() {
                    applied_w = 1920;
                    applied_h = 1080;
                }
            }

            if let Some(dev_name) = acquired {
                let set = WIN_ATTACHED_VIRTUAL_OUTPUTS
                    .get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
                if let Ok(mut g) = set.lock() {
                    g.insert(dev_name.clone());
                }
                if let Some(pct) = scale_percent {
                    for retry in 0..6u8 {
                        if apply_windows_monitor_scale_percent(&dev_name, pct, false).is_ok() {
                            break;
                        }
                        if retry < 5 {
                            std::thread::sleep(std::time::Duration::from_millis(80));
                        }
                    }
                } else if hi_dpi {
                    for retry in 0..4u8 {
                        if apply_windows_monitor_hidpi_scale(
                            &dev_name, applied_w, applied_h, true, false,
                        )
                        .is_ok()
                        {
                            break;
                        }
                        if retry < 3 {
                            std::thread::sleep(std::time::Duration::from_millis(80));
                        }
                    }
                }
                WIN_VDD_UNAVAILABLE_UNTIL_MS.store(0, Ordering::Release);
                reset_win_capture_caches();
                let mons = enumerate_sorted_monitors_win32();
                let new_id = mons
                    .iter()
                    .find(|m| {
                        m.is_virtual
                            && resolve_win_monitor_device(m)
                                .is_some_and(|(_, k)| k.eq_ignore_ascii_case(&dev_name))
                    })
                    .or_else(|| mons.iter().rev().find(|m| m.is_virtual))
                    .or_else(|| mons.last())
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| "display-1".into());
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "win.vdd",
                    &format!(
                        "create_virtual_display phase=acquired elapsed_ms={} pass_elapsed_ms={} pass={pass} attempt={attempt} dev={dev_name} mode={applied_w}x{applied_h} extend_used={}",
                        started_at.elapsed().as_millis(),
                        pass_started.elapsed().as_millis(),
                        2u8.saturating_sub(extend_budget),
                    ),
                );
                return Ok(new_id);
            }
        }
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "win.vdd",
            &format!(
                "create_virtual_display phase=pass_exhausted pass={pass} pass_elapsed_ms={} total_elapsed_ms={} extend_used={}",
                pass_started.elapsed().as_millis(),
                started_at.elapsed().as_millis(),
                2u8.saturating_sub(extend_budget),
            ),
        );
    }

    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Warn,
        "win.vdd",
        &format!(
            "create_virtual_display phase=no_idle_output total_elapsed_ms={}",
            started_at.elapsed().as_millis(),
        ),
    );
    dump_win_display_adapters_for_diag("no_idle_output_after_init");
    Err("VIRTUAL_DISPLAY_IDD_MISSING: no idle Windows virtual display output found after driver initialization".into())
}

pub fn remove_virtual_display(target_id: &str) -> Result<(), String> {
    const CDS_UPDATEREGISTRY: u32 = 0x0000_0001;
    const CDS_NORESET: u32 = 0x1000_0000;
    const DM_POSITION: u32 = 0x0000_0020;
    const DM_PELSWIDTH: u32 = 0x0008_0000;
    const DM_PELSHEIGHT: u32 = 0x0010_0000;

    let trimmed = target_id.trim();
    if trimmed == super::ALL_MONITORS_TARGET_ID {
        return Err(
            "VIRTUAL_DISPLAY_PHYSICAL_PROTECTED: combined desktop target cannot be removed".into(),
        );
    }
    let remove_all = trimmed.eq_ignore_ascii_case("all") || trimmed.is_empty();
    let kuku_managed_mtt = crate::win_vdd::is_kuku_managed_mtt_vdd();
    let protected_headless_auto_dev: Option<String> =
        if remove_all && WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
            WIN_AUTO_VIRTUAL_DISPLAY_STATE
                .get()
                .and_then(|lk| lk.lock().ok())
                .and_then(|g| g.0.clone())
        } else {
            None
        };

    let to_detach: Vec<String> = if remove_all {
        let mut items: Vec<String> = WIN_ATTACHED_VIRTUAL_OUTPUTS
            .get()
            .and_then(|lk| lk.lock().ok())
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default();
        if kuku_managed_mtt && protected_headless_auto_dev.is_none() {
            for (name, desc, attached, virt) in enumerate_win_display_adapter_details() {
                if attached
                    && virt
                    && is_mtt_vdd_adapter_string(&desc)
                    && !items.iter().any(|d| d.eq_ignore_ascii_case(&name))
                {
                    items.push(name);
                }
            }
        }
        if let Some(ref keep_dev) = protected_headless_auto_dev {
            items.retain(|d| !d.eq_ignore_ascii_case(keep_dev));
        }
        items
    } else {
        let mons = enumerate_sorted_monitors_win32();
        let mon = mons
            .iter()
            .find(|m| m.id == trimmed)
            .or_else(|| mons.iter().rev().find(|m| is_managed_virtual_monitor(m)))
            .ok_or_else(|| "VIRTUAL_DISPLAY_NOT_FOUND: no virtual display found".to_owned())?;
        if !is_managed_virtual_monitor(mon) {
            return Err(
                "VIRTUAL_DISPLAY_UNMANAGED_PROTECTED: refusing to detach pre-existing third-party virtual display not created by KuKu Remote"
                    .to_owned(),
            );
        }
        let (_, dev_key) = resolve_win_monitor_device(mon).ok_or_else(|| {
            "VIRTUAL_DISPLAY_REMOVE_FAILED: unable to resolve virtual display device".to_owned()
        })?;
        vec![dev_key]
    };

    if to_detach.is_empty() {
        // Even if GDI outputs already vanished (or after restart), ensure a KuKu-managed
        // MttVDD pipe isn't lingering idle when no headless auto-display is active.
        if remove_all
            && kuku_managed_mtt
            && protected_headless_auto_dev.is_none()
            && crate::win_vdd::is_mtt_vdd_pipe_reachable()
            && crate::win_vdd::disable_mtt_vdd_driver()
        {
            std::thread::sleep(std::time::Duration::from_millis(120));
            invalidate_windows_vdd_cache();
            reset_win_capture_caches();
        }
        return Ok(());
    }

    let remaining_tracked = WIN_ATTACHED_VIRTUAL_OUTPUTS
        .get()
        .and_then(|lk| lk.lock().ok())
        .map(|g| {
            g.iter()
                .filter(|d| !to_detach.iter().any(|td| td.eq_ignore_ascii_case(d)))
                .count() as u32
        })
        .unwrap_or(0);

    let live_virt_count = enumerate_win_display_adapters_state()
        .iter()
        .filter(|(_, att, virt)| *att && *virt)
        .count() as u32;
    let desired_remaining = if remove_all && kuku_managed_mtt && protected_headless_auto_dev.is_none()
    {
        0
    } else {
        remaining_tracked.max(live_virt_count.saturating_sub(to_detach.len() as u32))
    };

    let prune_detached_state = |detached_list: &[String]| {
        if let Some(lk) = WIN_ATTACHED_VIRTUAL_OUTPUTS.get()
            && let Ok(mut g) = lk.lock()
        {
            g.retain(|d| !detached_list.iter().any(|td| td.eq_ignore_ascii_case(d)));
        }
        if let Some(st_lock) = WIN_AUTO_VIRTUAL_DISPLAY_STATE.get()
            && let Ok(mut g) = st_lock.lock()
            && g.0
                .as_deref()
                .is_some_and(|d| detached_list.iter().any(|td| td.eq_ignore_ascii_case(d)))
        {
            g.0 = None;
            g.1 = None;
            WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.store(false, Ordering::Release);
            if let Some(dir) = WIN_USER_DATA_DIR.get() {
                let _ = std::fs::remove_file(dir.join(AUTO_VIRTUAL_DISPLAY_MARKER));
            }
        }
    };

    if desired_remaining == 0 && kuku_managed_mtt {
        if crate::win_vdd::disable_mtt_vdd_driver() {
            prune_detached_state(&to_detach);
            std::thread::sleep(std::time::Duration::from_millis(120));
            invalidate_windows_vdd_cache();
            let _ = reengage_windows_physical_displays_if_dark("vdd_detach");
            reset_win_capture_caches();
            return Ok(());
        }
    } else if desired_remaining > 0
        && crate::win_vdd::is_mtt_vdd_pipe_reachable()
        && crate::win_vdd::set_mtt_vdd_display_count(desired_remaining)
    {
        prune_detached_state(&to_detach);
        std::thread::sleep(std::time::Duration::from_millis(120));
        invalidate_windows_vdd_cache();
        reset_win_capture_caches();
        return Ok(());
    }

    unsafe {
        for dev in &to_detach {
            let dev_w = wide_z(dev);
            let dm = windows::Win32::Graphics::Gdi::DEVMODEW {
                dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
                dmPelsWidth: 0,
                dmPelsHeight: 0,
                dmFields: windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(
                    DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT,
                ),
                ..Default::default()
            };
            let _ = ChangeDisplaySettingsExW(
                dev_w.as_ptr(),
                &dm,
                ptr::null_mut(),
                CDS_UPDATEREGISTRY | CDS_NORESET,
                ptr::null_mut(),
            );
        }
        let _ =
            ChangeDisplaySettingsExW(ptr::null(), ptr::null(), ptr::null_mut(), 0, ptr::null_mut());
    }
    let live_after = enumerate_win_display_adapters_state();
    let actually_detached: Vec<String> = to_detach
        .iter()
        .filter(|dev| {
            !live_after
                .iter()
                .any(|(n, att, _)| *att && n.eq_ignore_ascii_case(dev))
        })
        .cloned()
        .collect();
    prune_detached_state(&actually_detached);
    let has_unmanaged_virtual = enumerate_sorted_monitors_win32()
        .iter()
        .any(|m| m.is_virtual && !is_managed_virtual_monitor(m));
    if remaining_tracked == 0 && !has_unmanaged_virtual {
        let _ = run_windows_idd_toggle(false);
    }
    invalidate_windows_vdd_cache();
    reset_win_capture_caches();
    Ok(())
}

#[cfg(not(test))]
pub fn cleanup_orphaned_kuku_virtual_displays_on_startup() {
    if !crate::win_vdd::is_kuku_managed_mtt_vdd()
        || !crate::win_vdd::is_mtt_vdd_pipe_reachable()
        || WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire)
    {
        return;
    }
    let mons = enumerate_sorted_monitors_win32();
    let (real_phys_cnt, virt_cnt, _) = count_windows_display_kinds(&mons);
    if real_phys_cnt > 0 && virt_cnt > 0 {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.virtual_display",
            &format!(
                "cleaning up {virt_cnt} orphaned KuKu-managed virtual display(s) on startup (real_phys={real_phys_cnt})"
            ),
        );
        let _ = remove_virtual_display("all");
    }
}

pub fn query_session_lock_state() -> (bool, bool) {
    const DESKTOP_SWITCHDESKTOP: u32 = 0x0100;
    unsafe {
        let h_desk = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
        if h_desk.is_null() {
            return (true, true);
        }
        let _ = CloseDesktop(h_desk);
    }
    (true, false)
}

fn is_excluded_password_change_label(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    lower == "new"
        || lower.starts_with("new ")
        || lower.ends_with(" new")
        || lower.starts_with("neu ")
        || lower.starts_with("neue ")
        || lower.contains("newpassword")
        || lower.contains("new_password")
        || lower.contains("confirm")
        || lower.contains("新密码")
        || lower.contains("新密碼")
        || lower.contains("确认")
        || lower.contains("確認")
        || lower.contains("新しい")
        || lower.contains("bestätig")
        || lower.contains("nouveau")
        || lower.contains("confirmer")
        || lower.contains("nueva")
        || lower.contains("confirmar")
}

// Only the authenticated desktop worker calls this module. The existing desktop probe
// cannot distinguish UAC from a locked Windows session.
mod desktop_unlock {
    use super::{
        GetForegroundWindow, GetWindowThreadProcessId, bind_fresh_thread_to_active_input_desktop,
        is_excluded_password_change_label, make_unicode_input, query_active_input_desktop_name,
        send_inputs, send_vk_chord, send_vk_tap,
    };
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSActive, WTSConnected, WTSFreeMemory,
        WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
    };
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern,
        UIA_EditControlTypeId, UIA_ValuePatternId,
    };
    use windows::core::{BSTR, PWSTR};

    fn locked_or_prelogin() -> bool {
        let mut buffer = PWSTR::null();
        let mut bytes = 0;
        // SAFETY: WTS owns the returned buffer until WTSFreeMemory. Check its size
        // and info level before reading the level-1 union member.
        unsafe {
            if WTSQuerySessionInformationW(
                None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buffer, &mut bytes,
            ).is_err() || buffer.is_null() {
                return false;
            }
            let ok = bytes as usize >= std::mem::size_of::<WTSINFOEXW>() && {
                let info = &*buffer.0.cast::<WTSINFOEXW>();
                info.Level == 1 && {
                    let state = info.Data.WTSInfoExLevel1;
                    let is_locked_user = state.SessionState == WTSActive
                        && state.UserName[0] != 0
                        && state.SessionFlags == WTS_SESSIONSTATE_LOCK as i32;
                    // Fresh-boot / signed-out Winlogon screen has no logged-in user yet.
                    // UAC always runs inside a logged-in session with foreground consent.exe.
                    let is_prelogin = (state.SessionState == WTSActive
                        || state.SessionState == WTSConnected)
                        && state.UserName[0] == 0;
                    is_locked_user || is_prelogin
                }
            };
            WTSFreeMemory(buffer.0.cast());
            ok
        }
    }

    fn logon_foreground(pid: u32) -> bool {
        let mut foreground_pid = 0;
        let mut image = [0u16; 1024];
        let mut system = [0u16; 512];
        let mut len = image.len() as u32;
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut foreground_pid);
            if pid == 0 || pid != foreground_pid {
                return false;
            }
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let query = QueryFullProcessImageNameW(
                process, PROCESS_NAME_WIN32, PWSTR(image.as_mut_ptr()), &mut len,
            );
            let _ = CloseHandle(process);
            let n = GetSystemDirectoryW(Some(&mut system)) as usize;
            query.is_ok() && n > 0 && n < system.len()
                && String::from_utf16_lossy(&image[..len as usize]).eq_ignore_ascii_case(
                    &format!("{}\\LogonUI.exe", String::from_utf16_lossy(&system[..n])),
                )
        }
    }

    fn password_box(ui: &IUIAutomation) -> Option<IUIAutomationElement> {
        if !locked_or_prelogin()
            || !query_active_input_desktop_name()?.eq_ignore_ascii_case("Winlogon")
        {
            return None;
        }
        unsafe {
            let field = ui.GetFocusedElement().ok()?;
            if !logon_foreground(field.CurrentProcessId().ok()? as u32)
                || field.CurrentControlType().ok()? != UIA_EditControlTypeId
                || !field.CurrentIsPassword().ok()?.as_bool()
                || !field.CurrentHasKeyboardFocus().ok()?.as_bool()
                || !field.CurrentIsEnabled().ok()?.as_bool()
                || field.CurrentIsOffscreen().ok()?.as_bool()
            {
                return None;
            }
            // Accept focused LogonUI.exe password-masked credential boxes (Password and Windows
            // Hello PIN across all locales), failing closed only on password-change fields.
            let name = field
                .CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default();
            (!is_excluded_password_change_label(&name)).then_some(field)
        }
    }

    fn any_edit_focused(ui: &IUIAutomation) -> bool {
        unsafe {
            ui.GetFocusedElement()
                .ok()
                .and_then(|el| el.CurrentControlType().ok())
                .is_some_and(|ct| ct == UIA_EditControlTypeId)
        }
    }

    fn inject_secret_via_unicode_send_input(secret: &str) -> bool {
        const MAX_UNITS_PER_CHUNK: usize = 16;
        let mut chunk = Vec::with_capacity(MAX_UNITS_PER_CHUNK * 2);
        let mut units_in_chunk = 0usize;
        let flush_chunk = |buf: &mut Vec<super::INPUT>| -> bool {
            if buf.is_empty() {
                return true;
            }
            let ok = send_inputs(buf);
            for inp in buf.iter_mut() {
                inp.u.ki.w_scan = 0;
            }
            buf.clear();
            ok
        };

        for ch in secret.chars() {
            let mut u16_buf = [0u16; 2];
            let encoded = ch.encode_utf16(&mut u16_buf);
            let enc_len = encoded.len();
            if units_in_chunk + enc_len > MAX_UNITS_PER_CHUNK {
                if !flush_chunk(&mut chunk) {
                    u16_buf = [0u16; 2];
                    let _ = u16_buf;
                    return false;
                }
                units_in_chunk = 0;
            }
            if enc_len == 2 {
                let (hi, lo) = (encoded[0], encoded[1]);
                chunk.push(make_unicode_input(hi, false));
                chunk.push(make_unicode_input(lo, false));
                chunk.push(make_unicode_input(lo, true));
                chunk.push(make_unicode_input(hi, true));
            } else {
                let u = encoded[0];
                chunk.push(make_unicode_input(u, false));
                chunk.push(make_unicode_input(u, true));
            }
            u16_buf = [0u16; 2];
            let _ = u16_buf;
            units_in_chunk += enc_len;
        }
        flush_chunk(&mut chunk)
    }

    fn run(password: Option<&str>) -> Option<()> {
        const UNLOCK_BUDGET: std::time::Duration = std::time::Duration::from_millis(3500);
        let started = std::time::Instant::now();
        let ui: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
        let mut field = password_box(&ui);
        if field.is_none() && password.is_none() && locked_or_prelogin() {
            // Dismiss the Windows 10/11 lock curtain with VK_SPACE (bare VK_SHIFT does not
            // dismiss Spotlight/clock curtains) only when no edit control is focused, then wait
            // up to 2.0s for LogonUI.exe to slide up and focus the credential box.
            if started.elapsed() >= std::time::Duration::from_secs(3)
                || !query_active_input_desktop_name()?.eq_ignore_ascii_case("Winlogon")
            {
                return None;
            }
            if !any_edit_focused(&ui) && !send_vk_tap(0x20) {
                return None;
            }
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                field = password_box(&ui);
                if field.is_some() || !locked_or_prelogin() {
                    break;
                }
            }
        }
        let field = field?;
        // Windows 10/11 XAML LogonUI.exe PasswordBoxAutomationPeer often omits or blocks
        // writable UIA ValuePattern; only fail closed if ValuePattern explicitly reports ReadOnly.
        let writable_value_pattern: Option<IUIAutomationValuePattern> = unsafe {
            match field.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
                Ok(val) => {
                    if val.CurrentIsReadOnly().ok().is_some_and(|ro| ro.as_bool()) {
                        return None;
                    }
                    Some(val)
                }
                Err(_) => None,
            }
        };
        if let Some(secret) = password {
            let still_focused = || {
                let current = password_box(&ui)?;
                (unsafe { ui.CompareElements(&field, &current).ok()?.as_bool() }
                    && started.elapsed() < UNLOCK_BUDGET)
                    .then_some(())
            };
            still_focused()?;
            let mut injected = false;
            if let Some(ref value) = writable_value_pattern {
                injected = unsafe { value.SetValue(&BSTR::from(secret)).is_ok() };
            }
            if !injected {
                // On the isolated WinSta0\Winlogon desktop with verified LogonUI.exe PasswordBox
                // focus, clear any partial text and inject Unicode key events directly without
                // touching the clipboard, immediately zeroizing the INPUT buffer.
                let _ = send_vk_chord(&[0x11, 0x41]);
                let _ = send_vk_tap(0x08);
                std::thread::sleep(std::time::Duration::from_millis(15));
                still_focused()?;
                if !inject_secret_via_unicode_send_input(secret) {
                    return None;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
            // Windows Hello numeric PIN auto-submits immediately upon the final digit; only tap
            // Enter if LogonUI.exe still holds focus on WinSta0\Winlogon.
            if locked_or_prelogin()
                && query_active_input_desktop_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("Winlogon"))
                && password_box(&ui).is_some()
            {
                send_vk_tap(0x0d).then_some(())?;
            }
        }
        Some(())
    }

    pub(crate) fn unlock_password_field(password: Option<&str>) -> bool {
        let mode = if password.is_some() { "submit" } else { "probe" };
        // Bind before COM can create any thread-owned windows.
        if !locked_or_prelogin()
            || !bind_fresh_thread_to_active_input_desktop()
                .is_some_and(|name| name.eq_ignore_ascii_case("Winlogon"))
        {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "host.unlock",
                &format!("win_unlock mode={mode} ok=false reason=skip_not_winlogon"),
            );
            return false;
        }
        unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "host.unlock",
                    &format!("win_unlock mode={mode} ok=false reason=com_init_failed"),
                );
                return false;
            }
            let result = run(password).is_some();
            CoUninitialize();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "host.unlock",
                &format!("win_unlock mode={mode} ok={result}"),
            );
            result
        }
    }
}

pub(crate) use desktop_unlock::unlock_password_field;

struct WinUiWalkCtx {
    mon_x: i32,
    mon_y: i32,
    mon_w: i32,
    mon_h: i32,
    max_nodes: usize,
    clickable_only: bool,
    focused_hwnd: *mut c_void,
    depth: u8,
    truncated: bool,
    nodes: Vec<kuku_proto::UiNodeSummary>,
}

fn read_hwnd_text_bounded(hwnd: *mut c_void) -> String {
    let mut buf = [0u16; 192];
    let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
        .trim()
        .chars()
        .take(160)
        .collect()
}

fn read_hwnd_class(hwnd: *mut c_void) -> String {
    let mut buf = [0u16; 96];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return "Window".into();
    }
    String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
        .trim()
        .to_owned()
}

fn map_win32_class_role(cls: &str, is_password: bool) -> (&'static str, bool) {
    if is_password {
        return ("PasswordField", true);
    }
    let lower = cls.to_ascii_lowercase();
    if lower.contains("button") {
        ("Button", true)
    } else if lower.contains("edit") || lower.contains("richedit") {
        ("TextField", true)
    } else if lower.contains("combobox") {
        ("ComboBox", true)
    } else if lower.contains("syslistview") || lower.contains("listbox") {
        ("List", true)
    } else if lower.contains("systreeview") {
        ("Tree", true)
    } else if lower.contains("systabcontrol") {
        ("TabGroup", true)
    } else if lower.contains("toolbar") {
        ("Toolbar", true)
    } else if lower.contains("static") {
        ("StaticText", false)
    } else {
        ("Window", true)
    }
}

extern "system" fn enum_win_ui_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
    let ctx = unsafe { &mut *(lparam as *mut WinUiWalkCtx) };
    if ctx.nodes.len() >= ctx.max_nodes {
        ctx.truncated = true;
        return 0;
    }
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return 1;
    }
    let cls = read_hwnd_class(hwnd);
    if cls == "KuKuPrivacyCurtainWnd" || cls == "KuKuTopologyWatchWnd" {
        return 1;
    }
    let mut r = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut r) } == 0 {
        return 1;
    }
    let w64 = i64::from(r.right) - i64::from(r.left);
    let h64 = i64::from(r.bottom) - i64::from(r.top);
    if w64 < 4 || h64 < 4 {
        return 1;
    }
    let lx64 = i64::from(r.left) - i64::from(ctx.mon_x);
    let ly64 = i64::from(r.top) - i64::from(ctx.mon_y);
    let mon_w64 = i64::from(ctx.mon_w);
    let mon_h64 = i64::from(ctx.mon_h);
    let ix0 = lx64.max(0);
    let iy0 = ly64.max(0);
    let ix1 = (lx64 + w64).min(mon_w64);
    let iy1 = (ly64 + h64).min(mon_h64);
    if ix1 - ix0 < 2 || iy1 - iy0 < 2 {
        return 1;
    }
    let lx = ix0 as i32;
    let ly = iy0 as i32;
    let w = (ix1 - ix0) as i32;
    let h = (iy1 - iy0) as i32;
    const GWL_STYLE: i32 = -16;
    const ES_PASSWORD: i32 = 0x0020;
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
    let is_password = cls.to_ascii_lowercase().contains("edit") && (style & ES_PASSWORD) != 0;
    let (role, clickable) = map_win32_class_role(&cls, is_password);
    let raw_txt = if is_password {
        String::new()
    } else {
        read_hwnd_text_bounded(hwnd)
    };
    if ctx.clickable_only && !clickable && raw_txt.is_empty() && !is_password {
        return 1;
    }
    let id = format!("hwnd_{}", ctx.nodes.len());
    ctx.nodes.push(kuku_proto::UiNodeSummary {
        id,
        role: role.into(),
        title: if role == "TextField" || role == "PasswordField" {
            cls
        } else {
            raw_txt.clone()
        },
        value: if is_password {
            "[REDACTED]".into()
        } else if role == "TextField" {
            raw_txt
        } else {
            String::new()
        },
        bounds: [lx, ly, w, h],
        enabled: unsafe { IsWindowEnabled(hwnd) != 0 },
        focused: hwnd == ctx.focused_hwnd,
        clickable,
        depth: ctx.depth,
    });
    1
}

extern "system" fn enum_top_level_with_children_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
    let ctx = unsafe { &mut *(lparam as *mut WinUiWalkCtx) };
    if ctx.nodes.len() >= ctx.max_nodes {
        ctx.truncated = true;
        return 0;
    }
    let prev_len = ctx.nodes.len();
    ctx.depth = 0;
    let cont = enum_win_ui_cb(hwnd, lparam);
    if cont == 0 {
        return 0;
    }
    if ctx.nodes.len() > prev_len && !ctx.truncated {
        ctx.depth = 1;
        unsafe {
            EnumChildWindows(hwnd, enum_win_ui_cb, lparam);
        }
        ctx.depth = 0;
    }
    if ctx.nodes.len() >= ctx.max_nodes {
        ctx.truncated = true;
        0
    } else {
        1
    }
}

pub fn inspect_ui_tree(
    monitor: &DesktopMonitorInfo,
    max_depth: u8,
    max_nodes: u16,
    clickable_only: bool,
) -> Result<(String, u32, u32, Vec<kuku_proto::UiNodeSummary>, bool), String> {
    enter_per_monitor_dpi_v2_thread();
    let fg = unsafe { GetForegroundWindow() };
    let focused = unsafe { GetFocus() };
    let root_title = if !fg.is_null() {
        let t = read_hwnd_text_bounded(fg);
        if t.is_empty() {
            read_hwnd_class(fg)
        } else {
            t
        }
    } else {
        "Windows Desktop".into()
    };
    let mut ctx = WinUiWalkCtx {
        mon_x: monitor.origin_x,
        mon_y: monitor.origin_y,
        mon_w: monitor.width.max(1) as i32,
        mon_h: monitor.height.max(1) as i32,
        max_nodes: max_nodes.clamp(8, 256) as usize,
        clickable_only,
        focused_hwnd: if focused.is_null() { fg } else { focused },
        depth: 0,
        truncated: false,
        nodes: Vec::with_capacity(64),
    };
    if !fg.is_null() {
        let _ = enum_win_ui_cb(fg, (&mut ctx as *mut WinUiWalkCtx) as isize);
        if !ctx.nodes.is_empty() && max_depth > 0 {
            ctx.depth = 1;
            unsafe {
                EnumChildWindows(fg, enum_win_ui_cb, (&mut ctx as *mut WinUiWalkCtx) as isize);
            }
        }
    }
    if ctx.nodes.is_empty() {
        ctx.depth = 0;
        let walk_cb: extern "system" fn(*mut c_void, isize) -> i32 = if max_depth > 0 {
            enum_top_level_with_children_cb
        } else {
            enum_win_ui_cb
        };
        unsafe {
            EnumWindows(walk_cb, (&mut ctx as *mut WinUiWalkCtx) as isize);
        }
    }
    Ok((
        root_title,
        monitor.width,
        monitor.height,
        ctx.nodes,
        ctx.truncated,
    ))
}

fn reset_win_capture_caches() {
    LAST_CAPTURE_EMBEDDED_CURSOR.store(false, Ordering::Release);
    WIN_LAST_MODE_SWITCH_MS.store(win_monotonic_ms().max(1), Ordering::Release);
    if let Some(det) = WIN_SMART_RELATIVE_DETECTOR.get()
        && let Ok(mut g) = det.lock()
    {
        *g = super::WinSmartRelativeCursorDetector::default();
    }
    if let Some(mc) = WIN_MONITOR_CACHE.get()
        && let Ok(mut g) = mc.lock()
    {
        *g = None;
    }
    if let Some(patch) = WIN_CURSOR_PATCH_CACHE.get()
        && let Ok(mut g) = patch.lock()
    {
        g.release_resources();
    }
    WIN_CAPTURE_RESET_EPOCH.fetch_add(1, Ordering::AcqRel);
    WIN_TOPOLOGY_EPOCH.fetch_add(1, Ordering::AcqRel);
    wake_all_win_vblank_workers(true);
    notify_win_frame_waiters();
}

fn resolve_win_monitor_device(monitor: &DesktopMonitorInfo) -> Option<([u16; 32], String)> {
    let mut info: MONITORINFOEXW = unsafe { zeroed() };
    info.cb_size = size_of::<MONITORINFOEXW>() as u32;
    let hmon = monitor.native_id as usize as *mut c_void;
    if !hmon.is_null() && unsafe { GetMonitorInfoW(hmon, &mut info) } != 0 {
        let end = info
            .sz_device
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.sz_device.len());
        let key = String::from_utf16_lossy(&info.sz_device[..end]);
        if !key.is_empty() {
            return Some((info.sz_device, key));
        }
    }
    None
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdPathSourceInfo {
    adapter_low: u32,
    adapter_high: i32,
    id: u32,
    mode_info_idx: u32,
    status_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdPathTargetInfo {
    adapter_low: u32,
    adapter_high: i32,
    id: u32,
    mode_info_idx: u32,
    output_technology: u32,
    rotation: u32,
    scaling: u32,
    refresh_num: u32,
    refresh_den: u32,
    scan_line_ordering: u32,
    target_available: i32,
    status_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdPathInfo {
    source_info: WinCcdPathSourceInfo,
    target_info: WinCcdPathTargetInfo,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdModeInfo {
    info_type: u32,
    id: u32,
    adapter_low: u32,
    adapter_high: i32,
    payload: [u64; 6],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdDeviceInfoHeader {
    info_type: i32,
    size: u32,
    adapter_low: u32,
    adapter_high: i32,
    id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinCcdSourceDeviceName {
    header: WinCcdDeviceInfoHeader,
    view_gdi_device_name: [u16; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinCcdAdapterDeviceName {
    header: WinCcdDeviceInfoHeader,
    adapter_device_path: [u16; 128],
}

fn is_win_ccd_target_physical_connected(
    output_technology: u32,
    target_available: i32,
    adapter_device_path: &str,
) -> bool {
    const DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST: u32 = 15;
    const DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED: u32 = 16;
    const DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL: u32 = 17;
    const DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER: u32 = u32::MAX;

    if target_available == 0 {
        return false;
    }
    if matches!(
        output_technology,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER
    ) {
        return false;
    }
    let low = adapter_device_path.to_ascii_lowercase();
    !(low.contains("root#")
        || low.contains("swd#")
        || low.contains("mttvdd")
        || low.contains("vdd")
        || low.contains("idd")
        || low.contains("parsec")
        || low.contains("sudovda")
        || low.contains("uuvdd")
        || low.contains("basicdisplay")
        || low.contains("rdp")
        || low.contains("virtual"))
}

fn has_connected_physical_ccd_target() -> bool {
    const QDC_ALL_PATHS: u32 = 0x0000_0001;
    const DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME: i32 = 4;

    unsafe {
        let mut num_paths = 0u32;
        let mut num_modes = 0u32;
        if GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &mut num_paths, &mut num_modes) != 0
            || num_paths == 0
        {
            return false;
        }
        let mut paths = vec![WinCcdPathInfo::default(); num_paths as usize];
        let mut modes = vec![WinCcdModeInfo::default(); num_modes as usize];
        if QueryDisplayConfig(
            QDC_ALL_PATHS,
            &mut num_paths,
            paths.as_mut_ptr().cast(),
            &mut num_modes,
            modes.as_mut_ptr().cast(),
            ptr::null_mut(),
        ) != 0
        {
            return false;
        }
        paths.truncate(num_paths as usize);
        for p in &paths {
            if p.target_info.target_available == 0 {
                continue;
            }
            let mut adapter_name = WinCcdAdapterDeviceName {
                header: WinCcdDeviceInfoHeader {
                    info_type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
                    size: size_of::<WinCcdAdapterDeviceName>() as u32,
                    adapter_low: p.target_info.adapter_low,
                    adapter_high: p.target_info.adapter_high,
                    id: 0,
                },
                adapter_device_path: [0u16; 128],
            };
            let adapter_path = if DisplayConfigGetDeviceInfo(
                (&mut adapter_name as *mut WinCcdAdapterDeviceName).cast(),
            ) == 0
            {
                let len = adapter_name
                    .adapter_device_path
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(adapter_name.adapter_device_path.len());
                String::from_utf16_lossy(&adapter_name.adapter_device_path[..len])
            } else {
                String::new()
            };
            if is_win_ccd_target_physical_connected(
                p.target_info.output_technology,
                p.target_info.target_available,
                &adapter_path,
            ) {
                return true;
            }
        }
    }
    false
}

fn reengage_windows_physical_displays_if_dark(reason: &str) -> bool {
    if cfg!(test) {
        return false;
    }
    let has_active_phys = enumerate_sorted_monitors_win32()
        .iter()
        .any(|m| !m.is_virtual && !is_win_monitor_basic_display(m));
    if has_active_phys {
        return false;
    }
    if !has_connected_physical_ccd_target() {
        return false;
    }
    const SDC_TOPOLOGY_INTERNAL: u32 = 0x0000_0001;
    const SDC_TOPOLOGY_EXTEND: u32 = 0x0000_0004;
    const SDC_TOPOLOGY_EXTERNAL: u32 = 0x0000_0008;
    const SDC_APPLY: u32 = 0x0000_0080;
    const SDC_ALLOW_CHANGES: u32 = 0x0000_0400;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

    let mut recovered = false;
    for topo in [
        SDC_TOPOLOGY_EXTEND,
        SDC_TOPOLOGY_EXTERNAL,
        SDC_TOPOLOGY_INTERNAL,
    ] {
        unsafe {
            let _ = SetDisplayConfig(
                0,
                ptr::null(),
                0,
                ptr::null(),
                SDC_APPLY | topo | SDC_ALLOW_CHANGES,
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
        if enumerate_sorted_monitors_win32()
            .iter()
            .any(|m| !m.is_virtual && !is_win_monitor_basic_display(m))
        {
            recovered = true;
            break;
        }
    }
    unsafe {
        let _ = SetThreadExecutionState(ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
    }
    wake_sleeping_windows_display();
    kuku_proto::record_diag(
        if recovered {
            kuku_proto::DiagLevel::Info
        } else {
            kuku_proto::DiagLevel::Warn
        },
        "video.virtual_display",
        &format!(
            "re-engaged inactive Windows physical CCD display output (reason={reason}, recovered={recovered})"
        ),
    );
    recovered
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdDpiScaleGet {
    header: WinCcdDeviceInfoHeader,
    min_scale_rel: i32,
    cur_scale_rel: i32,
    max_scale_rel: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdDpiScaleSet {
    header: WinCcdDeviceInfoHeader,
    scale_rel: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdAdvancedColorInfo {
    header: WinCcdDeviceInfoHeader,
    flags: u32,
    color_encoding: u32,
    bits_per_color_channel: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinCcdSdrWhiteLevel {
    header: WinCcdDeviceInfoHeader,
    sdr_white_level: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WinHdrTonemapParams {
    sdr_white_milli: u32,
    max_luminance_nits: u32,
    is_hdr10_pq: bool,
    is_hdr: bool,
}

impl WinHdrTonemapParams {
    const fn sdr_default() -> Self {
        Self {
            sdr_white_milli: 1000,
            max_luminance_nits: 0,
            is_hdr10_pq: false,
            is_hdr: false,
        }
    }
}

fn refresh_windows_sdr_white_level(target: (u32, i32, u32)) -> Option<u32> {
    const DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL: i32 = 11;
    let mut white = WinCcdSdrWhiteLevel {
        header: WinCcdDeviceInfoHeader {
            info_type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            size: size_of::<WinCcdSdrWhiteLevel>() as u32,
            adapter_low: target.0,
            adapter_high: target.1,
            id: target.2,
        },
        sdr_white_level: 0,
    };
    let rc = unsafe { DisplayConfigGetDeviceInfo((&mut white as *mut WinCcdSdrWhiteLevel).cast()) };
    if rc == 0 && white.sdr_white_level > 0 {
        Some(white.sdr_white_level.clamp(500, 20_000))
    } else {
        None
    }
}

fn query_windows_ccd_hdr_by_target(target: (u32, i32, u32)) -> Option<(bool, u32)> {
    const DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO: i32 = 9;
    let mut adv = WinCcdAdvancedColorInfo {
        header: WinCcdDeviceInfoHeader {
            info_type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            size: size_of::<WinCcdAdvancedColorInfo>() as u32,
            adapter_low: target.0,
            adapter_high: target.1,
            id: target.2,
        },
        ..Default::default()
    };
    let rc = unsafe { DisplayConfigGetDeviceInfo((&mut adv as *mut WinCcdAdvancedColorInfo).cast()) };
    if rc != 0 {
        return None;
    }
    let adv_supported = (adv.flags & 0x01) != 0;
    let adv_enabled = (adv.flags & 0x02) != 0;
    let wide_color_enforced = (adv.flags & 0x04) != 0;
    let is_hdr = adv_supported && adv_enabled && !wide_color_enforced;
    let white_milli = refresh_windows_sdr_white_level(target).unwrap_or(1000);
    Some((is_hdr, white_milli))
}

fn query_windows_monitor_hdr_info(
    dev_key: Option<&str>,
    dxgi_output: Option<&windows::Win32::Graphics::Dxgi::IDXGIOutput>,
) -> (WinHdrTonemapParams, Option<(u32, i32, u32)>) {
    const QDC_ONLY_ACTIVE_PATHS: u32 = 0x0000_0002;
    const DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME: i32 = 1;
    const DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO: i32 = 9;
    const DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL: i32 = 11;

    let mut params = WinHdrTonemapParams::sdr_default();
    let mut ccd_target: Option<(u32, i32, u32)> = None;

    if let Some(key) = dev_key.filter(|s| !s.is_empty()) {
        unsafe {
            let mut num_paths = 0u32;
            let mut num_modes = 0u32;
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
                == 0
                && num_paths > 0
            {
                let mut paths = vec![WinCcdPathInfo::default(); num_paths as usize];
                let mut modes = vec![WinCcdModeInfo::default(); num_modes as usize];
                if QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut num_paths,
                    paths.as_mut_ptr().cast(),
                    &mut num_modes,
                    modes.as_mut_ptr().cast(),
                    ptr::null_mut(),
                ) == 0
                {
                    paths.truncate(num_paths as usize);
                    for p in &paths {
                        let mut src_name = WinCcdSourceDeviceName {
                            header: WinCcdDeviceInfoHeader {
                                info_type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                                size: size_of::<WinCcdSourceDeviceName>() as u32,
                                adapter_low: p.source_info.adapter_low,
                                adapter_high: p.source_info.adapter_high,
                                id: p.source_info.id,
                            },
                            view_gdi_device_name: [0u16; 32],
                        };
                        if DisplayConfigGetDeviceInfo(
                            (&mut src_name as *mut WinCcdSourceDeviceName).cast(),
                        ) != 0
                        {
                            continue;
                        }
                        let len = src_name
                            .view_gdi_device_name
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(src_name.view_gdi_device_name.len());
                        let name = String::from_utf16_lossy(&src_name.view_gdi_device_name[..len]);
                        if !name.eq_ignore_ascii_case(key) {
                            continue;
                        }
                        let target = (
                            p.target_info.adapter_low,
                            p.target_info.adapter_high,
                            p.target_info.id,
                        );
                        ccd_target = Some(target);
                        let mut adv = WinCcdAdvancedColorInfo {
                            header: WinCcdDeviceInfoHeader {
                                info_type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                                size: size_of::<WinCcdAdvancedColorInfo>() as u32,
                                adapter_low: target.0,
                                adapter_high: target.1,
                                id: target.2,
                            },
                            ..Default::default()
                        };
                        if DisplayConfigGetDeviceInfo(
                            (&mut adv as *mut WinCcdAdvancedColorInfo).cast(),
                        ) == 0
                        {
                            let adv_supported = (adv.flags & 0x01) != 0;
                            let adv_enabled = (adv.flags & 0x02) != 0;
                            let wide_color_enforced = (adv.flags & 0x04) != 0;
                            if adv_supported && adv_enabled && !wide_color_enforced {
                                params.is_hdr = true;
                            }
                        }
                        let mut white = WinCcdSdrWhiteLevel {
                            header: WinCcdDeviceInfoHeader {
                                info_type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                                size: size_of::<WinCcdSdrWhiteLevel>() as u32,
                                adapter_low: target.0,
                                adapter_high: target.1,
                                id: target.2,
                            },
                            sdr_white_level: 0,
                        };
                        if DisplayConfigGetDeviceInfo(
                            (&mut white as *mut WinCcdSdrWhiteLevel).cast(),
                        ) == 0
                            && white.sdr_white_level > 0
                        {
                            params.sdr_white_milli = white.sdr_white_level.clamp(500, 20_000);
                        }
                        break;
                    }
                }
            }
        }
    }

    if let Some(out) = dxgi_output {
        use windows::core::Interface;
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
            DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
        };
        use windows::Win32::Graphics::Dxgi::IDXGIOutput6;
        if let Ok(out6) = out.cast::<IDXGIOutput6>()
            && let Ok(desc1) = unsafe { out6.GetDesc1() }
        {
            if desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                params.is_hdr = true;
                params.is_hdr10_pq = true;
            } else if desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709 {
                params.is_hdr = true;
                params.is_hdr10_pq = false;
            }
            if desc1.MaxLuminance.is_finite() && desc1.MaxLuminance >= 80.0 {
                params.max_luminance_nits = (desc1.MaxLuminance.round() as u32).clamp(80, 10_000);
            }
        }
    }

    (params, ccd_target)
}

struct WinCcdMonitorDpiInfo {
    cur_percent: u32,
    min_rel: i32,
    cur_rel: i32,
    max_rel: i32,
    adapter_low: u32,
    adapter_high: i32,
    source_id: u32,
}

static WIN_SAVED_DPI_SCALES: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, u32>>,
> = std::sync::OnceLock::new();

fn save_windows_dpi_scale_if_absent(dev_key: &str, cur_percent: u32) -> bool {
    let lk = WIN_SAVED_DPI_SCALES
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(mut g) = lk.lock()
        && !g.contains_key(dev_key)
    {
        g.insert(dev_key.to_owned(), cur_percent);
        return true;
    }
    false
}

fn has_saved_windows_dpi_scale(dev_key: &str) -> bool {
    WIN_SAVED_DPI_SCALES
        .get()
        .and_then(|lk| lk.lock().ok())
        .is_some_and(|g| g.contains_key(dev_key))
}

fn has_any_saved_windows_dpi_scales() -> bool {
    WIN_SAVED_DPI_SCALES
        .get()
        .and_then(|lk| lk.lock().ok())
        .is_some_and(|g| !g.is_empty())
}

fn compute_target_ccd_rel_and_expected_percent(
    min_rel: i32,
    max_rel: i32,
    target_percent: u32,
) -> (i32, u32) {
    let desired_rel = super::resolve_win_ccd_target_rel(min_rel, max_rel, target_percent);
    let expected_percent =
        super::compute_win_ccd_scale_summary(min_rel, desired_rel, max_rel).current_percent;
    (desired_rel, expected_percent)
}

fn is_windows_remote_rdp_session() -> bool {
    const SM_REMOTESESSION: i32 = 0x1000;
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

fn query_windows_monitor_effective_dpi_percent(hmon: *mut c_void) -> Option<u32> {
    if hmon.is_null() {
        return None;
    }
    type GetDpiForMonitorFn =
        unsafe extern "system" fn(*mut c_void, i32, *mut u32, *mut u32) -> i32;
    static GET_DPI_FOR_MONITOR_FN: std::sync::OnceLock<Option<GetDpiForMonitorFn>> =
        std::sync::OnceLock::new();
    let func = *GET_DPI_FOR_MONITOR_FN.get_or_init(|| unsafe {
        let shcore = wide_z("shcore.dll");
        let mut hmod = GetModuleHandleW(shcore.as_ptr());
        if hmod.is_null() {
            hmod = LoadLibraryW(shcore.as_ptr());
        }
        if hmod.is_null() {
            return None;
        }
        let proc = GetProcAddress(hmod, c"GetDpiForMonitor".as_ptr());
        if proc.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*const c_void, GetDpiForMonitorFn>(proc))
        }
    });
    let get_dpi = func?;
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    // MDT_EFFECTIVE_DPI = 0
    if unsafe { get_dpi(hmon, 0, &mut dpi_x, &mut dpi_y) } == 0 && (dpi_x > 0 || dpi_y > 0) {
        let dpi = dpi_x.max(dpi_y);
        let raw_pct = (dpi * 100 + 48) / 96;
        let rounded_25 = (((raw_pct + 12) / 25) * 25).clamp(100, 500);
        Some(rounded_25)
    } else {
        None
    }
}

fn query_windows_monitor_effective_dpi_hi(hmon: *mut c_void) -> Option<bool> {
    query_windows_monitor_effective_dpi_percent(hmon).map(|pct| pct > 100)
}

fn query_windows_monitor_dpi_scale(dev_key: &str) -> Option<WinCcdMonitorDpiInfo> {
    const QDC_ONLY_ACTIVE_PATHS: u32 = 0x0000_0002;
    const DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME: i32 = 1;
    const DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE: i32 = -3;

    unsafe {
        let mut num_paths = 0u32;
        let mut num_modes = 0u32;
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes) != 0
            || num_paths == 0
        {
            return None;
        }
        let mut paths = vec![WinCcdPathInfo::default(); num_paths as usize];
        let mut modes = vec![WinCcdModeInfo::default(); num_modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut num_paths,
            paths.as_mut_ptr().cast(),
            &mut num_modes,
            modes.as_mut_ptr().cast(),
            ptr::null_mut(),
        ) != 0
        {
            return None;
        }
        paths.truncate(num_paths as usize);
        for p in &paths {
            let mut src_name = WinCcdSourceDeviceName {
                header: WinCcdDeviceInfoHeader {
                    info_type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<WinCcdSourceDeviceName>() as u32,
                    adapter_low: p.source_info.adapter_low,
                    adapter_high: p.source_info.adapter_high,
                    id: p.source_info.id,
                },
                view_gdi_device_name: [0u16; 32],
            };
            if DisplayConfigGetDeviceInfo((&mut src_name as *mut WinCcdSourceDeviceName).cast()) != 0
            {
                continue;
            }
            let len = src_name
                .view_gdi_device_name
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(src_name.view_gdi_device_name.len());
            let name = String::from_utf16_lossy(&src_name.view_gdi_device_name[..len]);
            if !name.eq_ignore_ascii_case(dev_key) {
                continue;
            }
            let mut dpi_get = WinCcdDpiScaleGet {
                header: WinCcdDeviceInfoHeader {
                    info_type: DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE,
                    size: size_of::<WinCcdDpiScaleGet>() as u32,
                    adapter_low: p.source_info.adapter_low,
                    adapter_high: p.source_info.adapter_high,
                    id: p.source_info.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo((&mut dpi_get as *mut WinCcdDpiScaleGet).cast()) != 0 {
                continue;
            }
            let summary = super::compute_win_ccd_scale_summary(
                dpi_get.min_scale_rel,
                dpi_get.cur_scale_rel,
                dpi_get.max_scale_rel,
            );
            return Some(WinCcdMonitorDpiInfo {
                cur_percent: summary.current_percent,
                min_rel: dpi_get.min_scale_rel,
                cur_rel: dpi_get.cur_scale_rel,
                max_rel: dpi_get.max_scale_rel,
                adapter_low: p.source_info.adapter_low,
                adapter_high: p.source_info.adapter_high,
                source_id: p.source_info.id,
            });
        }
    }
    None
}

fn set_windows_monitor_dpi_rel(info: &WinCcdMonitorDpiInfo, target_rel: i32) -> bool {
    const DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE: i32 = -4;
    let clamped = target_rel.clamp(info.min_rel, info.max_rel);
    let pkt = WinCcdDpiScaleSet {
        header: WinCcdDeviceInfoHeader {
            info_type: DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE,
            size: size_of::<WinCcdDpiScaleSet>() as u32,
            adapter_low: info.adapter_low,
            adapter_high: info.adapter_high,
            id: info.source_id,
        },
        scale_rel: clamped,
    };
    unsafe { DisplayConfigSetDeviceInfo((&pkt as *const WinCcdDpiScaleSet).cast()) == 0 }
}

fn apply_windows_monitor_hidpi_scale(
    dev_key: &str,
    width: u32,
    height: u32,
    enable_hi_dpi: bool,
    save_for_restore: bool,
) -> Result<bool, String> {
    if is_windows_remote_rdp_session() {
        return Err(
            "HIDPI_UNSUPPORTED_RDP: Windows 远程桌面 (RDP) 会话中系统禁止动态修改 DPI 缩放".into(),
        );
    }
    let Some(info) = query_windows_monitor_dpi_scale(dev_key) else {
        return Err("HIDPI_UNSUPPORTED: 当前显示器驱动不支持动态调节 Windows DPI 缩放".into());
    };
    if info.max_rel <= info.min_rel {
        let cur_hi = info.cur_percent > 100;
        if cur_hi == enable_hi_dpi {
            return Ok(cur_hi);
        }
        return Err(
            "HIDPI_MODE_UNAVAILABLE: 当前显示器分辨率过低或驱动无可用 HiDPI 缩放档位".into(),
        );
    }
    let desired_rel = if enable_hi_dpi {
        let desired_pct: u32 = if width >= 3200 || height >= 1800 {
            200
        } else if width >= 1920 || height >= 1080 {
            150
        } else {
            125
        };
        let target_idx = super::WIN_CCD_DPI_PERCENT_STEPS
            .iter()
            .position(|&p| p >= desired_pct)
            .unwrap_or(2) as i32;
        let rec_idx = (-info.min_rel).clamp(0, 11);
        let candidate_rel = (target_idx - rec_idx).clamp(info.min_rel, info.max_rel);
        if candidate_rel <= info.min_rel && info.max_rel > info.min_rel {
            info.min_rel + 1
        } else {
            candidate_rel
        }
    } else {
        info.min_rel
    };
    if desired_rel != info.cur_rel && !set_windows_monitor_dpi_rel(&info, desired_rel) {
        return Err(
            "HIDPI_MODE_UNAVAILABLE: Windows 系统拒绝修改当前显示器的 DPI 缩放比例".into(),
        );
    }
    if save_for_restore {
        let _ = save_windows_dpi_scale_if_absent(dev_key, info.cur_percent);
    }
    let hi_now = query_windows_monitor_dpi_scale(dev_key)
        .map(|fresh| fresh.cur_percent > 100)
        .unwrap_or(false);
    if hi_now != enable_hi_dpi {
        return Err("HIDPI_MODE_UNAVAILABLE: Windows 显示器 DPI 缩放状态未生效".into());
    }
    Ok(hi_now)
}

fn apply_windows_monitor_scale_percent(
    dev_key: &str,
    target_percent: u32,
    save_for_restore: bool,
) -> Result<u32, String> {
    if is_windows_remote_rdp_session() {
        return Err(
            "HIDPI_UNSUPPORTED_RDP: Windows 远程桌面 (RDP) 会话中系统禁止动态修改 DPI 缩放".into(),
        );
    }
    let Some(info) = query_windows_monitor_dpi_scale(dev_key) else {
        return Err(
            "DISPLAY_SCALE_UNSUPPORTED: 当前显示器驱动不支持动态调节 Windows 系统缩放倍率".into(),
        );
    };
    if info.max_rel <= info.min_rel {
        if info.cur_percent == target_percent {
            return Ok(info.cur_percent);
        }
        return Err(
            "DISPLAY_SCALE_UNAVAILABLE: 当前显示器分辨率或驱动无可用系统缩放档位".into(),
        );
    }
    let (desired_rel, _) =
        compute_target_ccd_rel_and_expected_percent(info.min_rel, info.max_rel, target_percent);
    if desired_rel != info.cur_rel && !set_windows_monitor_dpi_rel(&info, desired_rel) {
        return Err(
            "DISPLAY_SCALE_UNAVAILABLE: Windows 系统拒绝修改当前显示器的系统缩放倍率".into(),
        );
    }
    if save_for_restore {
        let _ = save_windows_dpi_scale_if_absent(dev_key, info.cur_percent);
    }
    let applied_pct = query_windows_monitor_dpi_scale(dev_key)
        .map(|fresh| fresh.cur_percent)
        .unwrap_or(info.cur_percent);
    Ok(applied_pct)
}

fn apply_scale_after_resolution_change(
    dev_key: &str,
    target_percent: u32,
    save_for_restore: bool,
    resolution_changed: bool,
) -> Result<u32, String> {
    if is_windows_remote_rdp_session() {
        return Err(
            "HIDPI_UNSUPPORTED_RDP: Windows 远程桌面 (RDP) 会话中系统禁止动态修改 DPI 缩放".into(),
        );
    }
    if resolution_changed {
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    let info = match query_windows_monitor_dpi_scale(dev_key) {
        Some(info) => info,
        None => {
            std::thread::sleep(std::time::Duration::from_millis(80));
            query_windows_monitor_dpi_scale(dev_key).ok_or_else(|| {
                "DISPLAY_SCALE_UNSUPPORTED: 当前显示器驱动不支持动态调节 Windows 系统缩放倍率"
                    .to_owned()
            })?
        }
    };
    if info.max_rel <= info.min_rel {
        if info.cur_percent == target_percent {
            return Ok(info.cur_percent);
        }
        return Err(
            "DISPLAY_SCALE_UNAVAILABLE: 当前显示器分辨率或驱动无可用系统缩放档位".into(),
        );
    }
    if save_for_restore {
        let _ = save_windows_dpi_scale_if_absent(dev_key, info.cur_percent);
    }
    let (desired_rel, expected_percent) =
        compute_target_ccd_rel_and_expected_percent(info.min_rel, info.max_rel, target_percent);
    // Always force-write SET_DPI_SCALE after a mode switch even if pre-settle `desired_rel == info.cur_rel`,
    // because Windows CCD may asynchronously reset DPI to the new resolution's recommended default.
    let mut last_write_ok = set_windows_monitor_dpi_rel(&info, desired_rel);
    let mut latest_pct = info.cur_percent;
    for attempt in 0..=2u8 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if let Some(fresh) = query_windows_monitor_dpi_scale(dev_key) {
            latest_pct = fresh.cur_percent;
            if fresh.cur_percent == expected_percent && last_write_ok {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "video.display",
                    &format!(
                        "verified monitor scale after mode switch target={target_percent}% expected={expected_percent}% actual={}% attempt={attempt} dev={dev_key}",
                        fresh.cur_percent
                    ),
                );
                return Ok(fresh.cur_percent);
            }
            if attempt < 2 {
                let (retry_rel, _) = compute_target_ccd_rel_and_expected_percent(
                    fresh.min_rel,
                    fresh.max_rel,
                    target_percent,
                );
                last_write_ok = set_windows_monitor_dpi_rel(&fresh, retry_rel);
            }
        }
    }
    if !last_write_ok {
        return Err(
            "DISPLAY_SCALE_UNAVAILABLE: Windows 系统拒绝修改当前显示器的系统缩放倍率".into(),
        );
    }
    kuku_proto::record_diag(
        if latest_pct == expected_percent {
            kuku_proto::DiagLevel::Info
        } else {
            kuku_proto::DiagLevel::Warn
        },
        "video.display",
        &format!(
            "monitor scale after mode switch settled at {latest_pct}% (target={target_percent}%, expected={expected_percent}%, dev={dev_key})"
        ),
    );
    Ok(latest_pct)
}

fn restore_windows_monitor_dpi_scale(dev_key: &str) {
    let saved_percent = WIN_SAVED_DPI_SCALES
        .get()
        .and_then(|lk| lk.lock().ok())
        .and_then(|mut g| g.remove(dev_key));
    if let Some(target_percent) = saved_percent
        && let Some(info) = query_windows_monitor_dpi_scale(dev_key)
    {
        let (desired_rel, expected_percent) =
            compute_target_ccd_rel_and_expected_percent(info.min_rel, info.max_rel, target_percent);
        let _ = set_windows_monitor_dpi_rel(&info, desired_rel);
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.display",
            &format!(
                "restored monitor DPI scale target={target_percent}% expected={expected_percent}% (rel={desired_rel}, dev={dev_key})"
            ),
        );
    }
}

fn restore_all_windows_dpi_scales() {
    let drained: Vec<(String, u32)> = WIN_SAVED_DPI_SCALES
        .get()
        .and_then(|lk| lk.lock().ok())
        .map(|mut g| g.drain().collect())
        .unwrap_or_default();
    for (dev_key, target_percent) in drained {
        if let Some(info) = query_windows_monitor_dpi_scale(&dev_key) {
            let (desired_rel, expected_percent) = compute_target_ccd_rel_and_expected_percent(
                info.min_rel,
                info.max_rel,
                target_percent,
            );
            let _ = set_windows_monitor_dpi_rel(&info, desired_rel);
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.display",
                &format!(
                    "restored monitor DPI scale on cleanup target={target_percent}% expected={expected_percent}% (rel={desired_rel}, dev={dev_key})"
                ),
            );
        }
    }
}

pub fn list_monitor_display_modes(
    monitor: &DesktopMonitorInfo,
) -> Result<kuku_proto::DisplayModesSnapshot, String> {
    enter_per_monitor_dpi_v2_thread();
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
    let Some((sz_dev, dev_key)) = resolve_win_monitor_device(monitor) else {
        let cur = (monitor.width, monitor.height);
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
    };

    let dpi_info = query_windows_monitor_dpi_scale(&dev_key);
    let current_hi_dpi = dpi_info
        .as_ref()
        .map(|d| d.cur_percent > 100)
        .or_else(|| {
            query_windows_monitor_effective_dpi_hi(monitor.native_id as usize as *mut c_void)
        })
        .unwrap_or(false);

    let mut cur = (monitor.width, monitor.height);
    unsafe {
        let mut dm = windows::Win32::Graphics::Gdi::DEVMODEW {
            dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
            ..Default::default()
        };
        if windows::Win32::Graphics::Gdi::EnumDisplaySettingsW(
            windows::core::PCWSTR(sz_dev.as_ptr()),
            windows::Win32::Graphics::Gdi::ENUM_CURRENT_SETTINGS,
            &mut dm,
        )
        .as_bool()
            && dm.dmPelsWidth >= 320
            && dm.dmPelsHeight >= 240
        {
            cur = (dm.dmPelsWidth, dm.dmPelsHeight);
        }
    }

    let orig = WIN_SAVED_MODES
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .ok()
        .and_then(|g| g.get(&dev_key).map(|m| (m.width, m.height)))
        .unwrap_or(cur);

    let mut unique: Vec<(u32, u32)> = Vec::new();
    unsafe {
        for idx in 0..2048u32 {
            let mut dm = windows::Win32::Graphics::Gdi::DEVMODEW {
                dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
                ..Default::default()
            };
            if !windows::Win32::Graphics::Gdi::EnumDisplaySettingsExW(
                windows::core::PCWSTR(sz_dev.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(idx),
                &mut dm,
                windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_FLAGS(EDS_ROTATEDMODE_FLAG),
            )
            .as_bool()
            {
                break;
            }
            if dm.dmBitsPerPel >= 24 && dm.dmPelsWidth >= 600 && dm.dmPelsHeight >= 600 {
                let pair = (dm.dmPelsWidth, dm.dmPelsHeight);
                if !unique.contains(&pair) {
                    unique.push(pair);
                }
            }
        }
    }
    if monitor.is_virtual && crate::win_vdd::is_mtt_vdd_wudf_registered() {
        for &preset in CURATED_VDD_LANDSCAPE_PRESETS {
            if !unique.contains(&preset) {
                unique.push(preset);
            }
        }
        if cur.0 < cur.1 {
            let landscape_swap = (cur.1, cur.0);
            if !unique.contains(&landscape_swap) {
                unique.push(landscape_swap);
            }
        }
    }
    if !unique.contains(&orig) {
        unique.push(orig);
    }
    if !unique.contains(&cur) {
        unique.push(cur);
    }
    unique.sort_by_key(|a| std::cmp::Reverse(a.0 as u64 * a.1 as u64));
    let is_rdp = is_windows_remote_rdp_session();
    let (current_scale_percent, recommended_scale_percent, scale_options) = if !is_rdp
        && let Some(ref d) = dpi_info
    {
        let summary = super::compute_win_ccd_scale_summary(d.min_rel, d.cur_rel, d.max_rel);
        let opts = if summary.options.len() > 1 {
            summary.options
        } else {
            Vec::new()
        };
        (
            Some(summary.current_percent),
            Some(summary.recommended_percent),
            opts,
        )
    } else {
        (
            dpi_info.as_ref().map(|d| d.cur_percent).or_else(|| {
                query_windows_monitor_effective_dpi_percent(
                    monitor.native_id as usize as *mut c_void,
                )
            }),
            None,
            Vec::new(),
        )
    };
    let has_hd_mode = unique.iter().any(|&(w, h)| w >= 1280 && h >= 720);
    let supports_hi_dpi = !is_rdp
        && (dpi_info.as_ref().is_some_and(|d| {
            d.max_rel > d.min_rel || (has_hd_mode && (cur.0 < 1280 || cur.1 < 720))
        }) || current_hi_dpi);
    let is_curated_vdd = monitor.is_virtual && crate::win_vdd::is_mtt_vdd_wudf_registered();
    let landscape_swap = if cur.0 < cur.1 {
        Some((cur.1, cur.0))
    } else {
        None
    };
    let mut prioritized = unique.clone();
    prioritized.sort_by_key(|m| {
        let tier = if *m == cur || *m == orig {
            0u8
        } else if is_curated_vdd
            && (CURATED_VDD_LANDSCAPE_PRESETS.contains(m) || landscape_swap == Some(*m))
        {
            1u8
        } else {
            2u8
        };
        (tier, std::cmp::Reverse(m.0 as u64 * m.1 as u64))
    });
    prioritized.truncate(40);
    prioritized.sort_by_key(|a| std::cmp::Reverse(a.0 as u64 * a.1 as u64));
    let modes = prioritized
        .into_iter()
        .map(|(w, h)| kuku_proto::DisplayResolutionOption {
            width: w,
            height: h,
            is_native: (w, h) == orig,
            has_hi_dpi: supports_hi_dpi && w >= 1280 && h >= 720,
            has_lo_dpi: true,
        })
        .collect();
    Ok(kuku_proto::DisplayModesSnapshot {
        current: cur,
        original: orig,
        modes,
        current_hi_dpi,
        supports_hi_dpi,
        current_scale_percent,
        recommended_scale_percent,
        scale_options,
    })
}

static WIN_USER_DATA_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

const ACTIVE_DISPLAY_OVERRIDE_MARKER: &str = "active_display_override.json";

fn should_clear_false_dxgi_sw_cursor_on_idle_move(
    sw_cursor_observed: bool,
    sw_cursor_likely: bool,
    now_ms: u64,
    last_remote_move_ms: u64,
    last_desktop_present_ms: u64,
) -> bool {
    sw_cursor_observed
        && !sw_cursor_likely
        && last_remote_move_ms > 0
        && now_ms.saturating_sub(last_remote_move_ms) <= 1_500
        && last_remote_move_ms >= last_desktop_present_ms.saturating_add(120)
        && now_ms.saturating_sub(last_desktop_present_ms) >= 220
}

#[allow(clippy::too_many_arguments)]
fn update_dxgi_cursor_visibility(
    saw_hw_pointer: &mut bool,
    sw_cursor_observed: &mut bool,
    sw_cursor_hidden_streak: &mut u8,
    last_mouse_update_time: i64,
    pointer_visible: bool,
    cursor_showing: bool,
    sw_cursor_likely: bool,
    desktop_present: bool,
    in_mode_switch_grace: bool,
) -> (bool, bool) {
    if in_mode_switch_grace && !sw_cursor_likely {
        *sw_cursor_observed = false;
        *sw_cursor_hidden_streak = 0;
        if last_mouse_update_time != 0 && pointer_visible {
            *saw_hw_pointer = true;
        }
    } else if last_mouse_update_time != 0 {
        if pointer_visible {
            *saw_hw_pointer = true;
            *sw_cursor_observed = false;
            *sw_cursor_hidden_streak = 0;
        } else if cursor_showing {
            if sw_cursor_likely {
                *saw_hw_pointer = false;
                *sw_cursor_observed = true;
                *sw_cursor_hidden_streak = 2;
            } else if desktop_present {
                *sw_cursor_hidden_streak = sw_cursor_hidden_streak.saturating_add(1);
                if *sw_cursor_hidden_streak >= 2 {
                    *saw_hw_pointer = false;
                    *sw_cursor_observed = true;
                }
            }
        } else {
            *sw_cursor_hidden_streak = 0;
        }
    }
    // Note: `SendInput` and cross-adapter `IddCx` VDDs (`<HardwareCursor>true</HardwareCursor>`)
    // legitimately leave `LastMouseUpdateTime == 0` without baking the cursor into the texture.
    let hw_pointer_visible =
        *saw_hw_pointer || (!*sw_cursor_observed && !sw_cursor_likely);
    let cursor_baked_in_tex = cursor_showing && !hw_pointer_visible;
    (hw_pointer_visible, cursor_baked_in_tex)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PersistedDisplayOverride {
    device: String,
    width: u32,
    height: u32,
    frequency: u32,
    #[serde(default)]
    dpi_scale_percent: Option<u32>,
}

fn build_persisted_display_overrides(
    saved_map: &std::collections::HashMap<String, WinSavedDisplayMode>,
    dpi_scales: Option<&std::collections::HashMap<String, u32>>,
) -> Vec<PersistedDisplayOverride> {
    let mut out: Vec<PersistedDisplayOverride> = saved_map
        .iter()
        .map(|(dev, saved)| PersistedDisplayOverride {
            device: dev.clone(),
            width: saved.width,
            height: saved.height,
            frequency: saved.frequency,
            dpi_scale_percent: dpi_scales.and_then(|m| m.get(dev).copied()),
        })
        .collect();
    out.sort_by(|a, b| a.device.cmp(&b.device));
    out
}

fn parse_persisted_display_overrides(raw: &str) -> Option<Vec<PersistedDisplayOverride>> {
    if let Ok(entries) = serde_json::from_str::<Vec<PersistedDisplayOverride>>(raw) {
        return Some(entries);
    }
    if let Ok(devs) = serde_json::from_str::<Vec<String>>(raw) {
        return Some(
            devs.into_iter()
                .filter(|d| !d.trim().is_empty())
                .map(|device| PersistedDisplayOverride {
                    device,
                    width: 0,
                    height: 0,
                    frequency: 0,
                    dpi_scale_percent: None,
                })
                .collect(),
        );
    }
    None
}

fn sync_display_override_crash_marker(
    saved_map: &std::collections::HashMap<String, WinSavedDisplayMode>,
) {
    let Some(dir) = WIN_USER_DATA_DIR.get() else {
        return;
    };
    let marker_path = dir.join(ACTIVE_DISPLAY_OVERRIDE_MARKER);
    if saved_map.is_empty() {
        let _ = std::fs::remove_file(marker_path);
        return;
    }
    let dpi_guard = WIN_SAVED_DPI_SCALES.get().and_then(|lk| lk.lock().ok());
    let entries = build_persisted_display_overrides(saved_map, dpi_guard.as_deref());
    if let Ok(bytes) = serde_json::to_vec(&entries) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(marker_path, bytes);
    }
}

pub fn init_user_data_dir_and_recover_display_overrides(data_dir: &std::path::Path) {
    let _ = WIN_USER_DATA_DIR.get_or_init(|| data_dir.to_path_buf());
    recover_crashed_display_overrides_from_marker(data_dir);
}

pub fn recover_crashed_display_overrides_from_marker(data_dir: &std::path::Path) {
    let vd_marker = data_dir.join(AUTO_VIRTUAL_DISPLAY_MARKER);
    if let Ok(vd_raw) = std::fs::read_to_string(&vd_marker) {
        let _ = std::fs::remove_file(&vd_marker);
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&vd_raw) {
            if let Some(prev_primary) = v.get("prev_primary").and_then(|x| x.as_str())
                && !prev_primary.trim().is_empty()
            {
                let _ = set_windows_primary_display_device(prev_primary);
            }
            if let Some(virt_dev) = v.get("virtual_device").and_then(|x| x.as_str())
                && !virt_dev.trim().is_empty()
            {
                let _ = detach_windows_virtual_output_by_name(virt_dev);
            }
        }
    }
    let marker_path = data_dir.join(ACTIVE_DISPLAY_OVERRIDE_MARKER);
    let Ok(raw) = std::fs::read_to_string(&marker_path) else {
        return;
    };
    let Some(entries) = parse_persisted_display_overrides(&raw) else {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "video.display",
            "crash marker active_display_override.json could not be parsed; removing",
        );
        let _ = std::fs::remove_file(&marker_path);
        return;
    };
    let mut restored_any = false;
    for entry in entries {
        let dev = entry.device.trim();
        if dev.is_empty() {
            continue;
        }
        let dev_w = wide_z(dev);
        let mut sz_dev = [0u16; 32];
        let copy_len = dev_w.len().min(sz_dev.len());
        sz_dev[..copy_len].copy_from_slice(&dev_w[..copy_len]);
        sz_dev[31] = 0;

        let pre_pels = query_win_current_display_pels(&sz_dev);
        let actual_pels = if entry.width > 0 && entry.height > 0 {
            let saved = WinSavedDisplayMode {
                device_w: sz_dev,
                width: entry.width,
                height: entry.height,
                frequency: entry.frequency,
                orientation: 0,
            };
            unsafe {
                restore_single_saved_display_mode(&saved);
            }
            let mut pels = query_win_current_display_pels(&sz_dev);
            if pels.is_some_and(|p| p != (entry.width, entry.height)) {
                std::thread::sleep(std::time::Duration::from_millis(80));
                unsafe {
                    restore_single_saved_display_mode(&saved);
                }
                pels = query_win_current_display_pels(&sz_dev);
            }
            restored_any = true;
            pels
        } else {
            // Legacy `Vec<String>` fallback: `lp_dev_mode = NULL, dwflags = 0` instructs win32k to
            // snap the output back to the user's Windows Registry display mode.
            let rc = unsafe {
                ChangeDisplaySettingsExW(
                    dev_w.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                )
            };
            if rc == 0 {
                restored_any = true;
            }
            query_win_current_display_pels(&sz_dev)
        };
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.display",
            &format!(
                "crash marker recovery dev={dev} target={}x{}@{}Hz pre={pre_pels:?} actual={actual_pels:?} dpi={:?}",
                entry.width, entry.height, entry.frequency, entry.dpi_scale_percent
            ),
        );
        if let Some(pct) = entry.dpi_scale_percent {
            if actual_pels != pre_pels {
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            match apply_windows_monitor_scale_percent(dev, pct, false) {
                Ok(applied_pct) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.display",
                        &format!(
                            "crash marker recovery restored DPI scale target={pct}% actual={applied_pct}% dev={dev}"
                        ),
                    );
                }
                Err(err) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "video.display",
                        &format!(
                            "crash marker recovery DPI scale {pct}% skipped on {dev}: {err}"
                        ),
                    );
                }
            }
        }
    }
    let _ = std::fs::remove_file(&marker_path);
    if restored_any {
        reset_win_capture_caches();
    }
}

unsafe fn restore_single_saved_display_mode(saved: &WinSavedDisplayMode) {
    const DM_PELSWIDTH: u32 = 0x0008_0000;
    const DM_PELSHEIGHT: u32 = 0x0010_0000;
    const DM_DISPLAYFREQUENCY: u32 = 0x0040_0000;

    unsafe {
        let orient_fields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYORIENTATION_FLAG;
        let initial_fields = if saved.frequency > 0 {
            orient_fields | DM_DISPLAYFREQUENCY
        } else {
            orient_fields
        };
        let mut dm = windows::Win32::Graphics::Gdi::DEVMODEW {
            dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
            dmPelsWidth: saved.width,
            dmPelsHeight: saved.height,
            dmDisplayFrequency: saved.frequency,
            dmFields: windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(initial_fields),
            ..Default::default()
        };
        dm.Anonymous1.Anonymous2.dmDisplayOrientation =
            windows::Win32::Graphics::Gdi::DEVMODE_DISPLAY_ORIENTATION(saved.orientation);
        // Dynamic non-registry mode (`dwFlags = 0`, NEVER `CDS_UPDATEREGISTRY`) so power loss,
        // hard kill, or reboot never alters the user's permanent Windows Registry display mode.
        let mut rc = ChangeDisplaySettingsExW(
            saved.device_w.as_ptr(),
            &dm,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
        );
        if rc != 0 && saved.frequency > 0 {
            dm.dmFields = windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(orient_fields);
            rc = ChangeDisplaySettingsExW(
                saved.device_w.as_ptr(),
                &dm,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            );
        }
        if rc != 0 {
            // Fallback without forcing orientation (e.g., legacy crash marker without orientation)
            let no_orient_fields = if saved.frequency > 0 {
                DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY
            } else {
                DM_PELSWIDTH | DM_PELSHEIGHT
            };
            dm.dmFields = windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(no_orient_fields);
            rc = ChangeDisplaySettingsExW(
                saved.device_w.as_ptr(),
                &dm,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            );
            if rc != 0 && saved.frequency > 0 {
                dm.dmFields = windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(
                    DM_PELSWIDTH | DM_PELSHEIGHT,
                );
                rc = ChangeDisplaySettingsExW(
                    saved.device_w.as_ptr(),
                    &dm,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                );
            }
        }
        if rc != 0 {
            let _ = ChangeDisplaySettingsExW(
                saved.device_w.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            );
        }
    }
}

fn find_windows_hidpi_promotion_mode(
    sz_dev: &[u16; 32],
    cur_pels: (u32, u32),
) -> Option<(u32, u32)> {
    let cur_below_hd = cur_pels.0 < 1280 || cur_pels.1 < 720;
    let mut hd_modes: Vec<(u32, u32)> = Vec::new();
    unsafe {
        for idx in 0..2048u32 {
            let mut dm = windows::Win32::Graphics::Gdi::DEVMODEW {
                dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
                ..Default::default()
            };
            if !windows::Win32::Graphics::Gdi::EnumDisplaySettingsW(
                windows::core::PCWSTR(sz_dev.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(idx),
                &mut dm,
            )
            .as_bool()
            {
                break;
            }
            if dm.dmBitsPerPel >= 24 && dm.dmPelsWidth >= 1280 && dm.dmPelsHeight >= 720 {
                let pair = (dm.dmPelsWidth, dm.dmPelsHeight);
                if pair == cur_pels {
                    continue;
                }
                if !cur_below_hd && (pair.0 < cur_pels.0 || pair.1 < cur_pels.1) {
                    continue;
                }
                if !hd_modes.contains(&pair) {
                    hd_modes.push(pair);
                }
            }
        }
    }
    if hd_modes.contains(&(1920, 1080)) {
        return Some((1920, 1080));
    }
    if let Some(best_le_fhd) = hd_modes
        .iter()
        .copied()
        .filter(|&(w, h)| w <= 1920 && h <= 1080)
        .max_by_key(|&(w, h)| (w as u64) * (h as u64))
    {
        return Some(best_le_fhd);
    }
    hd_modes
        .into_iter()
        .min_by_key(|&(w, h)| (w as u64) * (h as u64))
}

fn normalize_mtt_vdd_custom_mode(width: u32, height: u32, preferred_hz: u32) -> (u32, u32, u32) {
    let w = (width.clamp(800, 7680)) & !1;
    let h = (height.clamp(600, 4320)) & !1;
    let hz = preferred_hz.clamp(60, 144);
    (w, h, hz)
}

fn should_inject_mtt_vdd_custom_mode(
    exact_hz: u32,
    is_virtual: bool,
    wudf_registered: bool,
) -> bool {
    exact_hz == 0 && is_virtual && wudf_registered
}

type WinEnumeratedMode = (u32, u32, u32, u32);

fn enumerate_win_display_modes(
    sz_dev: &[u16; 32],
    match_w: u32,
    match_h: u32,
) -> (u32, u32, Vec<WinEnumeratedMode>) {
    let mut exact_hz: u32 = 0;
    let mut exact_orient: u32 = 0;
    let mut candidates: Vec<WinEnumeratedMode> = Vec::new();
    for idx in 0..2048u32 {
        let mut dm = windows::Win32::Graphics::Gdi::DEVMODEW {
            dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
            ..Default::default()
        };
        let ok = unsafe {
            windows::Win32::Graphics::Gdi::EnumDisplaySettingsExW(
                windows::core::PCWSTR(sz_dev.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(idx),
                &mut dm,
                windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_FLAGS(EDS_ROTATEDMODE_FLAG),
            )
            .as_bool()
        };
        if !ok {
            break;
        }
        if dm.dmBitsPerPel >= 24 && dm.dmPelsWidth >= 600 && dm.dmPelsHeight >= 600 {
            let dm_orient = unsafe { dm.Anonymous1.Anonymous2.dmDisplayOrientation.0 };
            if dm.dmPelsWidth == match_w && dm.dmPelsHeight == match_h {
                let better = exact_hz == 0
                    || (dm_orient == 0 && exact_orient != 0)
                    || (dm_orient == exact_orient && dm.dmDisplayFrequency > exact_hz);
                if better {
                    exact_hz = dm.dmDisplayFrequency;
                    exact_orient = dm_orient;
                }
            }
            candidates.push((
                dm.dmPelsWidth,
                dm.dmPelsHeight,
                dm.dmDisplayFrequency,
                dm_orient,
            ));
        }
    }
    (exact_hz, exact_orient, candidates)
}

pub fn set_monitor_display_resolution(
    monitor: &DesktopMonitorInfo,
    width: u32,
    height: u32,
    hi_dpi: Option<bool>,
    permanent: bool,
    scale_percent: Option<u32>,
) -> Result<kuku_proto::AppliedDisplayResolution, String> {
    const DM_PELSWIDTH: u32 = 0x0008_0000;
    const DM_PELSHEIGHT: u32 = 0x0010_0000;
    const DM_DISPLAYFREQUENCY: u32 = 0x0040_0000;
    const ENUM_REGISTRY_MODE: u32 = 0xFFFF_FFFE;
    const CDS_UPDATEREGISTRY: u32 = 0x0000_0001;

    enter_per_monitor_dpi_v2_thread();
    if monitor.id == super::ALL_MONITORS_TARGET_ID {
        return Err(
            "COMBINED_DESKTOP_FIXED_TOPOLOGY: display resolution cannot be changed on combined All Displays view"
                .into(),
        );
    }
    let (sz_dev, dev_key) = resolve_win_monitor_device(monitor)
        .ok_or_else(|| "找不到指定的 Windows 显示器句柄".to_owned())?;
    let saved_lock =
        WIN_SAVED_MODES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let persist_os = permanent && !monitor.is_virtual;

    let has_saved_mode = saved_lock
        .lock()
        .ok()
        .is_some_and(|g| g.contains_key(&dev_key));

    if (width == 0 || height == 0)
        && (has_saved_mode || (hi_dpi.is_none() && scale_percent.is_none()))
    {
        let pre_restore_pels =
            query_win_current_display_pels(&sz_dev).unwrap_or((monitor.width, monitor.height));
        let saved_opt = saved_lock.lock().ok().and_then(|mut g| {
            let removed = g.remove(&dev_key);
            sync_display_override_crash_marker(&g);
            removed
        });
        let diag_verb = if saved_opt.is_some() {
            "mode restore"
        } else {
            "mode reset"
        };
        let fallback_pels = saved_opt
            .as_ref()
            .map(|s| (s.width, s.height))
            .unwrap_or((monitor.width, monitor.height));
        unsafe {
            if let Some(saved) = saved_opt {
                if persist_os {
                    let orient_fields =
                        DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYORIENTATION_FLAG;
                    let mut dm = windows::Win32::Graphics::Gdi::DEVMODEW {
                        dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
                        dmPelsWidth: saved.width,
                        dmPelsHeight: saved.height,
                        dmDisplayFrequency: saved.frequency,
                        dmFields: windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(
                            orient_fields | DM_DISPLAYFREQUENCY,
                        ),
                        ..Default::default()
                    };
                    dm.Anonymous1.Anonymous2.dmDisplayOrientation =
                        windows::Win32::Graphics::Gdi::DEVMODE_DISPLAY_ORIENTATION(
                            saved.orientation,
                        );
                    if ChangeDisplaySettingsExW(
                        saved.device_w.as_ptr(),
                        &dm,
                        ptr::null_mut(),
                        CDS_UPDATEREGISTRY,
                        ptr::null_mut(),
                    ) != 0
                    {
                        dm.dmFields =
                            windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(orient_fields);
                        if ChangeDisplaySettingsExW(
                            saved.device_w.as_ptr(),
                            &dm,
                            ptr::null_mut(),
                            CDS_UPDATEREGISTRY,
                            ptr::null_mut(),
                        ) != 0
                        {
                            restore_single_saved_display_mode(&saved);
                        }
                    }
                } else {
                    restore_single_saved_display_mode(&saved);
                }
            } else {
                let _ = ChangeDisplaySettingsExW(
                    sz_dev.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                );
            }
        }
        let actual_pels = query_win_current_display_pels(&sz_dev).unwrap_or(fallback_pels);
        let applied_scale_pct = if let Some(req_pct) = scale_percent {
            if actual_pels != pre_restore_pels {
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            match apply_windows_monitor_scale_percent(
                &dev_key,
                req_pct,
                !monitor.is_virtual && !persist_os,
            ) {
                Ok(applied_pct) => {
                    if persist_os
                        && let Some(lk) = WIN_SAVED_DPI_SCALES.get()
                        && let Ok(mut g) = lk.lock()
                    {
                        g.remove(&dev_key);
                    }
                    Some(applied_pct)
                }
                Err(err) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "video.display",
                        &format!(
                            "post-restore DPI scale {req_pct}% skipped on {dev_key}: {err}"
                        ),
                    );
                    None
                }
            }
        } else {
            if has_saved_windows_dpi_scale(&dev_key) {
                if actual_pels != pre_restore_pels {
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
                restore_windows_monitor_dpi_scale(&dev_key);
            }
            None
        };
        let rapid_revert = record_win_display_switch_and_check_rapid_revert(
            &dev_key,
            pre_restore_pels,
            actual_pels,
        );
        if actual_pels != pre_restore_pels || rapid_revert {
            kuku_proto::record_diag(
                if rapid_revert {
                    kuku_proto::DiagLevel::Warn
                } else {
                    kuku_proto::DiagLevel::Info
                },
                "video.display",
                &format!(
                    "{diag_verb} {}x{} -> {}x{} (rapid_revert={rapid_revert}, dev={dev_key})",
                    pre_restore_pels.0, pre_restore_pels.1, actual_pels.0, actual_pels.1
                ),
            );
        }
        if actual_pels != pre_restore_pels || applied_scale_pct.is_some() {
            reset_win_capture_caches();
        }
        let scale_now = applied_scale_pct.or_else(|| {
            query_windows_monitor_dpi_scale(&dev_key)
                .map(|d| d.cur_percent)
                .or_else(|| {
                    query_windows_monitor_effective_dpi_percent(
                        monitor.native_id as usize as *mut c_void,
                    )
                })
        });
        let hi_now = scale_now.is_some_and(|p| p > 100);
        return Ok(kuku_proto::AppliedDisplayResolution {
            logical: actual_pels,
            pixel: actual_pels,
            hi_dpi: hi_now,
            scale_percent: scale_now,
        });
    }

    // Pure live HiDPI DPI-scale toggle or explicit OS system scale adjustment:
    let cur_pels = query_win_current_display_pels(&sz_dev)
        .unwrap_or((monitor.width.max(800), monitor.height.max(600)));
    let mut req_w = width;
    let mut req_h = height;
    let mut promoted_for_hidpi = false;
    if (width == 0 || height == 0) || (width == cur_pels.0 && height == cur_pels.1) {
        if let Some(req_pct) = scale_percent {
            let applied_pct = apply_windows_monitor_scale_percent(
                &dev_key,
                req_pct,
                !monitor.is_virtual && !persist_os,
            )?;
            if persist_os {
                if let Some(lk) = WIN_SAVED_DPI_SCALES.get()
                    && let Ok(mut g) = lk.lock()
                {
                    g.remove(&dev_key);
                }
                if let Ok(mut guard) = saved_lock.lock() {
                    guard.remove(&dev_key);
                    sync_display_override_crash_marker(&guard);
                }
            }
            reset_win_capture_caches();
            return Ok(kuku_proto::AppliedDisplayResolution {
                logical: cur_pels,
                pixel: cur_pels,
                hi_dpi: applied_pct > 100,
                scale_percent: Some(applied_pct),
            });
        } else if let Some(explicit_hi) = hi_dpi {
            let needs_hd_promo = explicit_hi
                && !is_windows_remote_rdp_session()
                && (cur_pels.0 < 1280
                    || cur_pels.1 < 720
                    || query_windows_monitor_dpi_scale(&dev_key)
                        .is_some_and(|d| d.max_rel <= d.min_rel));
            let promo_opt = if needs_hd_promo {
                find_windows_hidpi_promotion_mode(&sz_dev, cur_pels)
            } else {
                None
            };
            if let Some((promo_w, promo_h)) = promo_opt {
                req_w = promo_w;
                req_h = promo_h;
                promoted_for_hidpi = true;
            } else {
                let hi_now = apply_windows_monitor_hidpi_scale(
                    &dev_key,
                    cur_pels.0,
                    cur_pels.1,
                    explicit_hi,
                    !monitor.is_virtual && !persist_os,
                )?;
                if persist_os {
                    if let Some(lk) = WIN_SAVED_DPI_SCALES.get()
                        && let Ok(mut g) = lk.lock()
                    {
                        g.remove(&dev_key);
                    }
                    if let Ok(mut guard) = saved_lock.lock() {
                        guard.remove(&dev_key);
                        sync_display_override_crash_marker(&guard);
                    }
                }
                reset_win_capture_caches();
                let scale_now = query_windows_monitor_dpi_scale(&dev_key).map(|d| d.cur_percent);
                return Ok(kuku_proto::AppliedDisplayResolution {
                    logical: cur_pels,
                    pixel: cur_pels,
                    hi_dpi: hi_now,
                    scale_percent: scale_now,
                });
            }
        }
    }

    // Save current native/registry baseline mode and pre-switch DPI scale before first
    // temporary resolution change (`!persist_os`)
    let mut newly_saved = false;
    let mut newly_saved_dpi = false;
    if !persist_os && !monitor.is_virtual {
        if (scale_percent.is_some() || hi_dpi.is_some())
            && !has_saved_windows_dpi_scale(&dev_key)
            && let Some(pre_dpi) = query_windows_monitor_dpi_scale(&dev_key)
        {
            newly_saved_dpi = save_windows_dpi_scale_if_absent(&dev_key, pre_dpi.cur_percent);
        }
        if let Ok(mut guard) = saved_lock.lock()
            && !guard.contains_key(&dev_key)
        {
        unsafe {
            let mut cur_dm = windows::Win32::Graphics::Gdi::DEVMODEW {
                dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
                ..Default::default()
            };
            let got_cur = windows::Win32::Graphics::Gdi::EnumDisplaySettingsW(
                windows::core::PCWSTR(sz_dev.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_CURRENT_SETTINGS,
                &mut cur_dm,
            )
            .as_bool()
                && cur_dm.dmPelsWidth >= 320
                && cur_dm.dmPelsHeight >= 240;
            let mut reg_dm = windows::Win32::Graphics::Gdi::DEVMODEW {
                dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
                ..Default::default()
            };
            let got_reg = windows::Win32::Graphics::Gdi::EnumDisplaySettingsW(
                windows::core::PCWSTR(sz_dev.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(ENUM_REGISTRY_MODE),
                &mut reg_dm,
            )
            .as_bool()
                && reg_dm.dmPelsWidth >= 320
                && reg_dm.dmPelsHeight >= 240;
            let base_dm = if got_cur {
                Some(cur_dm)
            } else if got_reg {
                Some(reg_dm)
            } else {
                None
            };
            if let Some(dm) = base_dm {
                guard.insert(
                    dev_key.clone(),
                    WinSavedDisplayMode {
                        device_w: sz_dev,
                        width: dm.dmPelsWidth,
                        height: dm.dmPelsHeight,
                        frequency: dm.dmDisplayFrequency.max(60),
                        orientation: dm.Anonymous1.Anonymous2.dmDisplayOrientation.0,
                    },
                );
                sync_display_override_crash_marker(&guard);
                newly_saved = true;
            }
        }
        }
    }

    // Pick best matching mode + refresh rate (up to 144Hz+) for target `(req_w, req_h)`.
    // If `(req_w, req_h)` is not an exact DEVMODEW on an active `MttVDD` virtual monitor (e.g.
    // foldable client match `2480x2200` / `2200x2480`), dynamically inject it into `vdd_settings.xml`
    // and reload the driver before falling back to closest aspect-ratio & pixel-density snapping.
    let mut chosen_w = req_w;
    let mut chosen_h = req_h;
    unsafe {
        let cur_orient = {
            let mut cur_dm = windows::Win32::Graphics::Gdi::DEVMODEW {
                dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
                ..Default::default()
            };
            if windows::Win32::Graphics::Gdi::EnumDisplaySettingsW(
                windows::core::PCWSTR(sz_dev.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_CURRENT_SETTINGS,
                &mut cur_dm,
            )
            .as_bool()
            {
                cur_dm.Anonymous1.Anonymous2.dmDisplayOrientation.0
            } else {
                0
            }
        };
        let (mut exact_hz, mut exact_orient, mut candidates) =
            enumerate_win_display_modes(&sz_dev, req_w, req_h);

        if should_inject_mtt_vdd_custom_mode(
            exact_hz,
            monitor.is_virtual,
            crate::win_vdd::is_mtt_vdd_wudf_registered(),
        ) {
            let fallback_hz = candidates
                .iter()
                .map(|&(_, _, hz, _)| hz)
                .max()
                .unwrap_or(monitor.refresh_rate);
            let (inj_w, inj_h, inj_hz) =
                normalize_mtt_vdd_custom_mode(req_w, req_h, fallback_hz);
            let desired_mtt_count = (enumerate_win_display_adapters_state()
                .iter()
                .filter(|(_, att, virt)| *att && *virt)
                .count() as u32)
                .clamp(1, 4);
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.display",
                &format!(
                    "MttVDD missing mode {req_w}x{req_h}; dynamically injecting {inj_w}x{inj_h}@{inj_hz}Hz (count={desired_mtt_count})"
                ),
            );
            if let Err(err) = crate::win_vdd::ensure_windows_vdd_provisioned_and_active(
                inj_w,
                inj_h,
                inj_hz,
                desired_mtt_count,
            ) {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "video.display",
                    &format!("MttVDD dynamic mode injection failed for {inj_w}x{inj_h}: {err}"),
                );
            } else {
                for attempt in 0..8u8 {
                    if attempt > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                    let (refreshed_exact_hz, refreshed_exact_orient, refreshed_candidates) =
                        enumerate_win_display_modes(&sz_dev, inj_w, inj_h);
                    if !refreshed_candidates.is_empty() {
                        candidates = refreshed_candidates;
                    }
                    if refreshed_exact_hz > 0 {
                        exact_hz = refreshed_exact_hz;
                        exact_orient = refreshed_exact_orient;
                        chosen_w = inj_w;
                        chosen_h = inj_h;
                        break;
                    }
                }
            }
        }

        let mut best_hz: u32 = exact_hz;
        let mut best_orient: u32 = exact_orient;
        if exact_hz == 0 && !candidates.is_empty() {
            let mut best_pen = f64::INFINITY;
            for (mw, mh, mhz, morient) in candidates {
                let orient_pen = if morient == 0 { 0.0 } else { 0.00001 };
                let pen = super::score_display_mode_fit(req_w, req_h, mw, mh)
                    - ((mhz.min(144) as f64) * 0.0001)
                    + orient_pen;
                if pen < best_pen {
                    best_pen = pen;
                    chosen_w = mw;
                    chosen_h = mh;
                    best_hz = mhz;
                    best_orient = morient;
                }
            }
        }

        let target_orient = if exact_hz > 0 || best_hz > 0 {
            best_orient
        } else if chosen_w > chosen_h && (cur_orient == 1 || cur_orient == 3) {
            0
        } else {
            cur_orient
        };
        let set_orient = target_orient != cur_orient;
        let orient_flag = if set_orient {
            DM_DISPLAYORIENTATION_FLAG
        } else {
            0
        };
        let base_fields = DM_PELSWIDTH | DM_PELSHEIGHT | orient_flag;
        let (freq, fields) = if best_hz >= 50 {
            (best_hz, base_fields | DM_DISPLAYFREQUENCY)
        } else {
            (0, base_fields)
        };
        let mut target_dm = windows::Win32::Graphics::Gdi::DEVMODEW {
            dmSize: size_of::<windows::Win32::Graphics::Gdi::DEVMODEW>() as u16,
            dmPelsWidth: chosen_w,
            dmPelsHeight: chosen_h,
            dmDisplayFrequency: freq,
            dmFields: windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(fields),
            ..Default::default()
        };
        if set_orient {
            target_dm.Anonymous1.Anonymous2.dmDisplayOrientation =
                windows::Win32::Graphics::Gdi::DEVMODE_DISPLAY_ORIENTATION(target_orient);
        }

        // Physical temporary changes use `dwflags = 0` (session-only, never touching Registry);
        // permanent physical changes AND virtual (`MttVDD`) displays use `CDS_UPDATEREGISTRY`
        // (with `0` fallback) so IddCx/DWM won't snap a virtual display back after ~469ms.
        // (`WIN_SAVED_MODES` remains skipped for `monitor.is_virtual` so disconnect tears down VDD cleanly.)
        let update_registry = persist_os || monitor.is_virtual;
        let primary_flags = if update_registry {
            CDS_UPDATEREGISTRY
        } else {
            0
        };
        let mut rc = ChangeDisplaySettingsExW(
            sz_dev.as_ptr(),
            &target_dm,
            ptr::null_mut(),
            primary_flags,
            ptr::null_mut(),
        );
        if rc != 0 && best_hz >= 50 {
            // Retry without forcing refresh rate if monitor prefers 60Hz at this resolution
            target_dm.dmFields =
                windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(base_fields);
            rc = ChangeDisplaySettingsExW(
                sz_dev.as_ptr(),
                &target_dm,
                ptr::null_mut(),
                primary_flags,
                ptr::null_mut(),
            );
        }
        if rc != 0 && update_registry {
            // Fallback to live mode switch if Registry write is restricted in the current session
            target_dm.dmFields = windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(fields);
            rc = ChangeDisplaySettingsExW(
                sz_dev.as_ptr(),
                &target_dm,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            );
            if rc != 0 && best_hz >= 50 {
                target_dm.dmFields =
                    windows::Win32::Graphics::Gdi::DEVMODE_FIELD_FLAGS(base_fields);
                rc = ChangeDisplaySettingsExW(
                    sz_dev.as_ptr(),
                    &target_dm,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                );
            }
        }
        if rc != 0 {
            if newly_saved && let Ok(mut guard) = saved_lock.lock() {
                guard.remove(&dev_key);
                sync_display_override_crash_marker(&guard);
            }
            if newly_saved_dpi
                && let Some(lk) = WIN_SAVED_DPI_SCALES.get()
                && let Ok(mut g) = lk.lock()
            {
                g.remove(&dev_key);
            }
            return Err(format!(
                "Windows 显示器不支持切换至 {chosen_w}×{chosen_h} (代码 {rc})"
            ));
        }
    }
    let (actual_w, actual_h) =
        query_win_current_display_pels(&sz_dev).unwrap_or((chosen_w, chosen_h));
    let rapid_revert =
        record_win_display_switch_and_check_rapid_revert(&dev_key, cur_pels, (actual_w, actual_h));
    if (actual_w, actual_h) != (chosen_w, chosen_h) || rapid_revert {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "video.display",
            &format!(
                "mode switch {}x{} -> req {}x{}, settled {}x{} (rapid_revert={rapid_revert}, dev={dev_key})",
                cur_pels.0, cur_pels.1, chosen_w, chosen_h, actual_w, actual_h
            ),
        );
    } else if (actual_w, actual_h) != cur_pels {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.display",
            &format!(
                "mode switch {}x{} -> {}x{} (persist={persist_os}, dev={dev_key})",
                cur_pels.0, cur_pels.1, actual_w, actual_h
            ),
        );
    }
    let resolution_changed = (actual_w, actual_h) != cur_pels;
    let dpi_requested = scale_percent.is_some() || hi_dpi.is_some();
    let (hi_now, scale_now) = if let Some(req_pct) = scale_percent {
        let applied_pct = apply_scale_after_resolution_change(
            &dev_key,
            req_pct,
            !monitor.is_virtual && !persist_os,
            resolution_changed,
        )
        .ok()
        .or_else(|| query_windows_monitor_dpi_scale(&dev_key).map(|d| d.cur_percent));
        let hi = applied_pct
            .map(|p| p > 100)
            .or_else(|| {
                query_windows_monitor_effective_dpi_hi(monitor.native_id as usize as *mut c_void)
            })
            .unwrap_or(false);
        (hi, applied_pct)
    } else if let Some(explicit_hi) = hi_dpi {
        if resolution_changed {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        match apply_windows_monitor_hidpi_scale(
            &dev_key,
            actual_w,
            actual_h,
            explicit_hi,
            !monitor.is_virtual && !persist_os,
        ) {
            Ok(hi) => (
                hi,
                query_windows_monitor_dpi_scale(&dev_key).map(|d| d.cur_percent),
            ),
            Err(err) if promoted_for_hidpi => {
                if newly_saved
                    && let Ok(mut guard) = saved_lock.lock()
                    && let Some(saved) = guard.remove(&dev_key)
                {
                    sync_display_override_crash_marker(&guard);
                    unsafe {
                        restore_single_saved_display_mode(&saved);
                    }
                }
                if resolution_changed {
                    reset_win_capture_caches();
                }
                return Err(err);
            }
            Err(_) => {
                let sc = query_windows_monitor_dpi_scale(&dev_key)
                    .map(|d| d.cur_percent)
                    .or_else(|| {
                        query_windows_monitor_effective_dpi_percent(
                            monitor.native_id as usize as *mut c_void,
                        )
                    });
                (sc.is_some_and(|p| p > 100), sc)
            }
        }
    } else {
        let sc = query_windows_monitor_dpi_scale(&dev_key)
            .map(|d| d.cur_percent)
            .or_else(|| {
                query_windows_monitor_effective_dpi_percent(
                    monitor.native_id as usize as *mut c_void,
                )
            });
        (sc.is_some_and(|p| p > 100), sc)
    };
    if persist_os || (!resolution_changed && !dpi_requested && newly_saved) {
        if let Ok(mut guard) = saved_lock.lock() {
            guard.remove(&dev_key);
            sync_display_override_crash_marker(&guard);
        }
        if persist_os
            && let Some(lk) = WIN_SAVED_DPI_SCALES.get()
            && let Ok(mut g) = lk.lock()
        {
            g.remove(&dev_key);
        }
    }
    if resolution_changed || dpi_requested {
        reset_win_capture_caches();
    }
    Ok(kuku_proto::AppliedDisplayResolution {
        logical: (actual_w, actual_h),
        pixel: (actual_w, actual_h),
        hi_dpi: hi_now,
        scale_percent: scale_now,
    })
}

pub fn restore_all_display_resolutions() {
    let _ = set_host_cursor_hidden("all", false);
    restore_auto_virtual_display_if_active();
    let _ = remove_virtual_display("all");
    let drained: Vec<(String, WinSavedDisplayMode)> = match WIN_SAVED_MODES.get() {
        Some(lock) => match lock.lock() {
            Ok(mut g) => {
                let items: Vec<_> = g.drain().collect();
                sync_display_override_crash_marker(&g);
                items
            }
            Err(_) => Vec::new(),
        },
        None => {
            if let Some(dir) = WIN_USER_DATA_DIR.get() {
                let _ = std::fs::remove_file(dir.join(ACTIVE_DISPLAY_OVERRIDE_MARKER));
            }
            Vec::new()
        }
    };
    let restored_any_mode = !drained.is_empty();
    if restored_any_mode {
        for (dev_key, saved) in drained {
            let pre_pels = query_win_current_display_pels(&saved.device_w).unwrap_or((0, 0));
            unsafe {
                restore_single_saved_display_mode(&saved);
            }
            let mut actual_pels = query_win_current_display_pels(&saved.device_w)
                .unwrap_or((saved.width, saved.height));
            if actual_pels != (saved.width, saved.height) {
                std::thread::sleep(std::time::Duration::from_millis(80));
                unsafe {
                    restore_single_saved_display_mode(&saved);
                }
                actual_pels = query_win_current_display_pels(&saved.device_w)
                    .unwrap_or((saved.width, saved.height));
            }
            kuku_proto::record_diag(
                if actual_pels == (saved.width, saved.height) {
                    kuku_proto::DiagLevel::Info
                } else {
                    kuku_proto::DiagLevel::Warn
                },
                "video.display",
                &format!(
                    "mode restore on cleanup {}x{} -> {}x{} (dev={dev_key})",
                    pre_pels.0, pre_pels.1, actual_pels.0, actual_pels.1
                ),
            );
        }
    }
    if has_any_saved_windows_dpi_scales() {
        if restored_any_mode {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        restore_all_windows_dpi_scales();
    }
    if restored_any_mode {
        reset_win_capture_caches();
    }
}

fn enter_per_monitor_dpi_v2_thread() {
    type SetThreadDpiAwarenessContextFn = unsafe extern "system" fn(isize) -> isize;
    static SET_THREAD_DPI_FN: std::sync::OnceLock<Option<SetThreadDpiAwarenessContextFn>> =
        std::sync::OnceLock::new();
    let func = *SET_THREAD_DPI_FN.get_or_init(|| unsafe {
        let user32 = wide_z("user32.dll");
        let hmod = GetModuleHandleW(user32.as_ptr());
        if hmod.is_null() {
            return None;
        }
        let proc = GetProcAddress(hmod, c"SetThreadDpiAwarenessContext".as_ptr());
        if proc.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*const c_void, SetThreadDpiAwarenessContextFn>(proc))
        }
    });
    if let Some(set_thread_ctx) = func {
        unsafe {
            // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4, V1 = -3
            if set_thread_ctx(-4) == 0 {
                let _ = set_thread_ctx(-3);
            }
        }
    }
}

unsafe extern "system" fn win_console_ctrl_cleanup_handler(ctrl_type: u32) -> i32 {
    // `CTRL_C_EVENT (0)`, `CTRL_BREAK_EVENT (1)`, `CTRL_CLOSE_EVENT (2)`,
    // `CTRL_LOGOFF_EVENT (5)`, `CTRL_SHUTDOWN_EVENT (6)`
    if matches!(ctrl_type, 0 | 1 | 2 | 5 | 6) {
        ensure_headless_virtual_mouse_present(false);
        let _ = set_host_cursor_hidden("all", false);
        let _ = set_privacy_blackout(false);
        restore_all_display_resolutions();
        release_all_modifiers();
    }
    0
}

const WIN_ACTIVE_SESSION_FLAG_PATH: &str = r"C:\ProgramData\KuKuRemote\SystemHost\active_session.flag";

static WIN_HIGH_RES_TIMER_LOCK: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

/// Dynamically acquires or releases the 1ms OS timer quantum (`timeBeginPeriod(1)` /
/// `timeEndPeriod(1)`), `ABOVE_NORMAL_PRIORITY_CLASS`, and Windows 11 `ProcessPowerThrottling`
/// execution-speed exemption so idle / controller-only processes keep default EcoQoS and deep CPU
/// C-states (15.625ms ticks) while active 60–144fps DXGI host screen capture runs unthrottled.
fn set_win_high_res_timer_active(active: bool) {
    if cfg!(test) {
        return;
    }
    #[repr(C)]
    struct ProcessPowerThrottlingState {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }
    const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
    const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
    const PROCESS_POWER_THROTTLING: u32 = 4;
    const PROCESS_POWER_THROTTLING_EXECUTION_SPEED: u32 = 0x1;
    let Ok(mut guard) = WIN_HIGH_RES_TIMER_LOCK.lock() else {
        return;
    };
    if *guard == active {
        return;
    }
    *guard = active;
    unsafe {
        let cur_proc = GetCurrentProcess();
        if active {
            let _ = timeBeginPeriod(1);
            let _ = SetPriorityClass(cur_proc, ABOVE_NORMAL_PRIORITY_CLASS);
        } else {
            let _ = timeEndPeriod(1);
            let _ = SetPriorityClass(cur_proc, NORMAL_PRIORITY_CLASS);
        }
        let k32 = wide_z("kernel32.dll");
        let hk32 = GetModuleHandleW(k32.as_ptr());
        if !hk32.is_null() {
            let proc = GetProcAddress(hk32, c"SetProcessInformation".as_ptr());
            if !proc.is_null() {
                let set_info: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    *const ProcessPowerThrottlingState,
                    u32,
                ) -> i32 = std::mem::transmute(proc);
                let state = ProcessPowerThrottlingState {
                    version: 1,
                    control_mask: if active {
                        PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                    } else {
                        0
                    },
                    state_mask: 0,
                };
                let _ = set_info(
                    cur_proc,
                    PROCESS_POWER_THROTTLING,
                    &state,
                    size_of::<ProcessPowerThrottlingState>() as u32,
                );
            }
        }
    }
}

pub fn has_active_remote_session_flag() -> bool {
    WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire)
        || std::path::Path::new(WIN_ACTIVE_SESSION_FLAG_PATH).exists()
}

#[repr(C)]
struct RtlOsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

/// Returns the true Windows kernel build number via `ntdll!RtlGetVersion` (cached once per
/// process). `WDA_EXCLUDEFROMCAPTURE (0x11)` requires Windows 10 Version 2004+ (`>= 19041`);
/// earlier builds treat `0x11` identically to `WDA_MONITOR (0x01)` and paint a `#000000` black box.
pub fn windows_build_number() -> u32 {
    static BUILD_NUM: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *BUILD_NUM.get_or_init(|| unsafe {
        let ntdll = wide_z("ntdll.dll");
        let hmod = GetModuleHandleW(ntdll.as_ptr());
        if hmod.is_null() {
            return 0;
        }
        let proc = GetProcAddress(hmod, c"RtlGetVersion".as_ptr());
        if proc.is_null() {
            return 0;
        }
        type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;
        let rtl_get_version: RtlGetVersionFn = std::mem::transmute(proc);
        let mut info: RtlOsVersionInfoW = zeroed();
        info.dw_os_version_info_size = size_of::<RtlOsVersionInfoW>() as u32;
        if rtl_get_version(&mut info) == 0 {
            info.dw_build_number
        } else {
            0
        }
    })
}

static HOST_GUARD_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static HOST_GUARD_EXCLUDED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_PURE_GDI_CAPTURE_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static LAST_REMOTE_POINTER_INJECT_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static HOST_GUARD_DODGE_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static HOST_GUARD_DODGE_RESTORE_RUNNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static HOST_GUARD_DODGE_HOME_X: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(0);
static HOST_GUARD_DODGE_HOME_Y: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(0);
static HOST_GUARD_DODGE_LAST_HIT_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Clears any temporary remote-pointer dodge state (called when banner hides, moves manually,
/// or re-anchors explicitly).
pub fn clear_host_guard_dodge_state() {
    HOST_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
}

/// Registers (or clears with `0`) the active `host-guard-banner` `HWND` so the Windows capture
/// pipeline and remote `SendInput` auto-dodge keep the local security banner legible and tamper-proof.
pub fn register_host_guard_hwnd(hwnd: isize) {
    let prev = HOST_GUARD_HWND.swap(hwnd, Ordering::AcqRel);
    if hwnd == 0 || prev != hwnd {
        HOST_GUARD_EXCLUDED.store(false, Ordering::Release);
        clear_host_guard_dodge_state();
    }
}

/// Returns the epoch timestamp (`ms`) of the most recent synthetic remote pointer injection.
pub fn last_remote_pointer_inject_ms() -> u64 {
    LAST_REMOTE_POINTER_INJECT_MS.load(Ordering::Acquire)
}

fn sync_host_guard_for_hw_capture() {
    let was_pure_gdi = WIN_PURE_GDI_CAPTURE_ACTIVE.swap(false, Ordering::AcqRel);
    let ghwnd = HOST_GUARD_HWND.load(Ordering::Acquire);
    if ghwnd != 0
        && (was_pure_gdi || !HOST_GUARD_EXCLUDED.load(Ordering::Acquire))
        && windows_build_number() >= 19041
    {
        let _ = exclude_hwnd_from_capture(ghwnd);
    }
}

fn sync_host_guard_for_pure_gdi_capture() {
    WIN_PURE_GDI_CAPTURE_ACTIVE.store(true, Ordering::Release);
    let ghwnd = HOST_GUARD_HWND.load(Ordering::Acquire);
    if ghwnd != 0 && HOST_GUARD_EXCLUDED.swap(false, Ordering::AcqRel) {
        unsafe {
            const WDA_NONE: u32 = 0x0000_0000;
            let hwnd = ghwnd as *mut c_void;
            if IsWindow(hwnd) != 0 {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
            }
        }
    }
}

/// Excludes a local UI window (e.g. `host-guard-banner`) from DXGI Desktop Duplication / WGC
/// capture on Windows 10 2004+ (`WDA_EXCLUDEFROMCAPTURE = 0x11`, build `>= 19041`) so the security
/// banner stays visible on the physical monitor without covering the remote desktop stream or
/// self-dirtying DWM every second. Reverts to `WDA_NONE (0)` on RDP, pre-19041 builds, or pure GDI
/// capture so `win32k` never paints a `#000000` black rectangle.
pub fn exclude_hwnd_from_capture(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = hwnd_raw as *mut c_void;
    let is_guard = hwnd_raw == HOST_GUARD_HWND.load(Ordering::Acquire);
    unsafe {
        const SM_REMOTESESSION: i32 = 0x1000;
        const WDA_NONE: u32 = 0x0000_0000;
        const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
        if IsWindow(hwnd) == 0 {
            if is_guard {
                HOST_GUARD_EXCLUDED.store(false, Ordering::Release);
            }
            return false;
        }
        if windows_build_number() < 19041
            || GetSystemMetrics(SM_REMOTESESSION) != 0
            || (is_guard && WIN_PURE_GDI_CAPTURE_ACTIVE.load(Ordering::Acquire))
        {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
            if is_guard {
                HOST_GUARD_EXCLUDED.store(false, Ordering::Release);
            }
            return false;
        }
        let ok = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0;
        let mut verified: u32 = 0;
        if ok
            && GetWindowDisplayAffinity(hwnd, &mut verified) != 0
            && verified == WDA_EXCLUDEFROMCAPTURE
        {
            if is_guard {
                HOST_GUARD_EXCLUDED.store(true, Ordering::Release);
            }
            true
        } else {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
            if is_guard {
                HOST_GUARD_EXCLUDED.store(false, Ordering::Release);
            }
            false
        }
    }
}

/// Lightweight DPI setup for background `SYSTEM` helper/worker processes without probing
/// `GetDC(NULL)` on `Default`, spawning `netsh` firewall checks, or holding `timeBeginPeriod(1)` while idle.
pub fn init_worker_dpi_and_timer() {
    unsafe {
        let user32 = wide_z("user32.dll");
        let hmod = GetModuleHandleW(user32.as_ptr());
        if !hmod.is_null() {
            let proc = GetProcAddress(hmod, c"SetProcessDpiAwarenessContext".as_ptr());
            if !proc.is_null() {
                let set_ctx: unsafe extern "system" fn(isize) -> i32 =
                    std::mem::transmute(proc);
                if set_ctx(-4) != 0 || set_ctx(-3) != 0 {
                    enter_per_monitor_dpi_v2_thread();
                    return;
                }
            }
        }
        let _ = SetProcessDPIAware();
    }
    enter_per_monitor_dpi_v2_thread();
}

pub fn init_process_dpi_awareness() {
    static CTRL_HANDLER_REGISTERED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    let _ = CTRL_HANDLER_REGISTERED.get_or_init(|| unsafe {
        let _ = SetConsoleCtrlHandler(Some(win_console_ctrl_cleanup_handler), 1);
    });
    // Warm up Windows Defender Firewall inbound rules off the Win32 main UI thread.
    std::thread::spawn(|| {
        let _ = permission_status();
    });
    unsafe {
        let user32 = wide_z("user32.dll");
        let hmod = GetModuleHandleW(user32.as_ptr());
        if !hmod.is_null() {
            let proc = GetProcAddress(hmod, c"SetProcessDpiAwarenessContext".as_ptr());
            if !proc.is_null() {
                let set_ctx: unsafe extern "system" fn(isize) -> i32 =
                    std::mem::transmute(proc);
                // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4, V1 = -3
                if set_ctx(-4) != 0 || set_ctx(-3) != 0 {
                    return;
                }
            }
        }
        let _ = SetProcessDPIAware();
    }
}

static WIN_POWER_MASK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static WIN_POWER_WORKER: std::sync::OnceLock<
    std::sync::Arc<(std::sync::Mutex<u32>, std::sync::Condvar)>,
> = std::sync::OnceLock::new();
static WIN_SINGLE_INSTANCE_MUTEX: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn wake_sleeping_windows_display() {
    if cfg!(test) {
        return;
    }
    const HWND_BROADCAST: *mut c_void = 0xFFFF as *mut c_void;
    const WM_SYSCOMMAND: u32 = 0x0112;
    const SC_MONITORPOWER: usize = 0xF170;
    unsafe {
        // Power on DPMS-sleeping monitors (`lparam = -1`) without blocking if any top-level HWND is hung.
        let _ = SendNotifyMessageW(HWND_BROADCAST, WM_SYSCOMMAND, SC_MONITORPOWER, -1);
        let wake_pkt = KrpInputPacket::PointerMouse {
            relative: true,
            buttons: 0,
            x_or_dx: 0,
            y_or_dy: 0,
        };
        if IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
            if let Some(mon) = list_monitors().into_iter().next() {
                let mut wake_state = DesktopInputState::default();
                let _ = dispatch_input(&mon, &mut wake_state, &wake_pkt);
            }
        } else if is_secure_desktop_active_cached() {
            if let Some(mon) = list_monitors().into_iter().next() {
                let _ = crate::win_service::uac_bridge_dispatch_input(&mon, &wake_pkt);
            }
        } else {
            // Zero-delta relative mouse pulse wakes Windows 10/11 Modern Standby / DPMS display pipeline
            // without shifting the cursor by even 1 pixel.
            let pulse = INPUT {
                r#type: INPUT_MOUSE,
                u: INPUT_UNION {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouse_data: 0,
                        dw_flags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            };
            let _ = SendInput(1, &pulse, size_of::<INPUT>() as i32);
        }
    }
}

/// Applies Win32 `SetThreadExecutionState` on a dedicated immortal OS thread (`kuku-win-power`).
///
/// NOTE: `SetThreadExecutionState` is strictly per-thread in Win32 — calling it from short-lived
/// Tokio/IPC worker threads causes Windows to drop `ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED` as
/// soon as that worker thread exits, allowing background hosts to enter DPMS display sleep and
/// freeze DXGI duplication!
pub fn sync_host_power_keepawake(listening: bool, active_controllers: usize) {
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

    crate::keep_awake::record_host_power_args(listening, active_controllers);
    let packed_args = ((u64::from(listening)) << 32) | ((active_controllers.min(u32::MAX as usize)) as u64);
    WIN_LAST_KEEPAWAKE_ARGS.store(packed_args, Ordering::Release);
    if listening && !cfg!(test) {
        ensure_win_display_topology_watcher();
    }

    let forced = crate::keep_awake::is_keep_awake_forced();
    let suspended = WIN_HOST_POWER_SUSPENDED.load(Ordering::Acquire);
    let desired = if suspended {
        ES_CONTINUOUS
    } else if active_controllers > 0 {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else if listening || forced {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    let has_ctrl = active_controllers > 0;
    let prev_ctrl = WIN_HAS_REMOTE_CONTROLLER.swap(has_ctrl, Ordering::AcqRel);
    if has_ctrl {
        set_win_high_res_timer_active(true);
        ensure_headless_virtual_mouse_present(true);
    } else {
        ensure_headless_virtual_mouse_present(false);
        if !any_win_vblank_slot_active(win_monotonic_ms()) {
            set_win_high_res_timer_active(false);
        }
    }
    if has_ctrl != prev_ctrl && !cfg!(test) {
        let flag_path = std::path::Path::new(WIN_ACTIVE_SESSION_FLAG_PATH);
        if has_ctrl {
            if let Some(parent) = flag_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(flag_path, b"1");
        } else {
            let _ = std::fs::remove_file(flag_path);
        }
        crate::win_service::notify_uac_helper_active_session(has_ctrl);
    } else if has_ctrl && !cfg!(test) {
        // Keep `--uac-helper` informed if `KuKuRemoteService` started or restarted mid-session
        // (including when the host runs non-elevated and cannot write `active_session.flag`).
        static LAST_UAC_KEEPALIVE_MS: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let now_ka_ms = win_monotonic_ms().max(1);
        let prev_ka = LAST_UAC_KEEPALIVE_MS.load(Ordering::Relaxed);
        if (prev_ka == 0 || now_ka_ms.saturating_sub(prev_ka) >= 5_000)
            && LAST_UAC_KEEPALIVE_MS
                .compare_exchange(prev_ka, now_ka_ms, Ordering::SeqCst, Ordering::Relaxed)
                .is_ok()
        {
            let _ = std::thread::Builder::new()
                .name("kuku-uac-ka".into())
                .spawn(|| {
                    crate::win_service::notify_uac_helper_active_session_if_needed(true);
                });
        }
    }
    if active_controllers == 0 && WIN_AUTO_VIRTUAL_DISPLAY_ACTIVE.load(Ordering::Acquire) {
        std::thread::spawn(|| {
            restore_auto_virtual_display_if_active();
        });
    }
    let prev = WIN_POWER_MASK.swap(desired, std::sync::atomic::Ordering::AcqRel);
    if cfg!(test) {
        return;
    }
    let need_display_wake = !suspended
        && (desired & ES_DISPLAY_REQUIRED) != 0
        && (prev & ES_DISPLAY_REQUIRED) == 0;
    let pair = WIN_POWER_WORKER.get_or_init(|| {
        let shared = std::sync::Arc::new((
            std::sync::Mutex::new(desired),
            std::sync::Condvar::new(),
        ));
        let worker_shared = std::sync::Arc::clone(&shared);
        let _ = std::thread::Builder::new()
            .name("kuku-win-power".into())
            .spawn(move || {
                #[repr(C)]
                struct ReasonContextRaw {
                    version: u32,
                    flags: u32,
                    simple_reason_string: *const u16,
                    _pad: [usize; 2],
                }
                #[cfg(target_pointer_width = "64")]
                const _: () = assert!(std::mem::size_of::<ReasonContextRaw>() == 32);
                type PowerCreateReqFn = unsafe extern "system" fn(*const ReasonContextRaw) -> *mut c_void;
                type PowerReqOpFn = unsafe extern "system" fn(*mut c_void, i32) -> i32;
                const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;
                const POWER_REQUEST_CONTEXT_SIMPLE_STRING: u32 = 0x0000_0001;
                const POWER_REQUEST_DISPLAY_REQUIRED: i32 = 0;
                const POWER_REQUEST_SYSTEM_REQUIRED: i32 = 1;

                let (pwr_req, set_req_fn, clear_req_fn): (
                    *mut c_void,
                    Option<PowerReqOpFn>,
                    Option<PowerReqOpFn>,
                ) = unsafe {
                    let k32 = wide_z("kernel32.dll");
                    let hk32 = GetModuleHandleW(k32.as_ptr());
                    if !hk32.is_null() {
                        let p_create = GetProcAddress(hk32, c"PowerCreateRequest".as_ptr());
                        let p_set = GetProcAddress(hk32, c"PowerSetRequest".as_ptr());
                        let p_clear = GetProcAddress(hk32, c"PowerClearRequest".as_ptr());
                        if !p_create.is_null() && !p_set.is_null() && !p_clear.is_null() {
                            let create_fn: PowerCreateReqFn = std::mem::transmute(p_create);
                            let set_fn: PowerReqOpFn = std::mem::transmute(p_set);
                            let clear_fn: PowerReqOpFn = std::mem::transmute(p_clear);
                            let reason = wide_z("KuKu Remote active remote control session");
                            let ctx = ReasonContextRaw {
                                version: POWER_REQUEST_CONTEXT_VERSION,
                                flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                                simple_reason_string: reason.as_ptr(),
                                _pad: [0; 2],
                            };
                            let h = create_fn(&ctx);
                            if !h.is_null() && h as isize != -1 {
                                (h, Some(set_fn), Some(clear_fn))
                            } else {
                                (ptr::null_mut(), None, None)
                            }
                        } else {
                            (ptr::null_mut(), None, None)
                        }
                    } else {
                        (ptr::null_mut(), None, None)
                    }
                };
                let mut req_sys_held = false;
                let mut req_disp_held = false;
                let mut applied: u32 = 0;
                loop {
                    let next_mask = {
                        let guard = worker_shared
                            .0
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if *guard != applied {
                            *guard
                        } else {
                            let wait_dur = if (applied & (ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED))
                                != 0
                            {
                                std::time::Duration::from_secs(45)
                            } else {
                                std::time::Duration::from_secs(3600)
                            };
                            let (ng, _) = worker_shared
                                .1
                                .wait_timeout(guard, wait_dur)
                                .unwrap_or_else(|e| e.into_inner());
                            *ng
                        }
                    };
                    applied = next_mask;
                    unsafe {
                        let _ = SetThreadExecutionState(applied);
                        if !pwr_req.is_null()
                            && let (Some(set_fn), Some(clear_fn)) = (set_req_fn, clear_req_fn)
                        {
                            let want_sys = (applied & ES_SYSTEM_REQUIRED) != 0;
                            let want_disp = (applied & ES_DISPLAY_REQUIRED) != 0;
                            if want_sys && !req_sys_held {
                                req_sys_held = set_fn(pwr_req, POWER_REQUEST_SYSTEM_REQUIRED) != 0;
                            } else if !want_sys && req_sys_held {
                                let _ = clear_fn(pwr_req, POWER_REQUEST_SYSTEM_REQUIRED);
                                req_sys_held = false;
                            }
                            if want_disp && !req_disp_held {
                                req_disp_held = set_fn(pwr_req, POWER_REQUEST_DISPLAY_REQUIRED) != 0;
                            } else if !want_disp && req_disp_held {
                                let _ = clear_fn(pwr_req, POWER_REQUEST_DISPLAY_REQUIRED);
                                req_disp_held = false;
                            }
                        }
                    }
                }
            });
        shared
    });
    if prev != desired
        && let Ok(mut g) = pair.0.lock()
    {
        *g = desired;
        pair.1.notify_all();
    }
    if need_display_wake {
        wake_sleeping_windows_display();
        wake_capture(WIN_TARGET_CAPTURE_FPS.load(Ordering::Relaxed));
    }
}

pub fn try_acquire_single_instance_or_signal_existing(
    data_dir: &std::path::Path,
    allow_multi: bool,
) -> bool {
    let _ = WIN_USER_DATA_DIR.get_or_init(|| data_dir.to_path_buf());
    if allow_multi {
        return true;
    }
    use std::os::windows::process::CommandExt;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SW_RESTORE: i32 = 9;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let cur_ver = kuku_proto::native_build_version();
    let cur_exe = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta_path = data_dir.join("running_instance.json");
    let write_meta = || {
        let _ = std::fs::create_dir_all(data_dir);
        let payload = serde_json::json!({
            "pid": std::process::id(),
            "version": cur_ver,
            "exe": cur_exe,
        });
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            let _ = std::fs::write(&meta_path, bytes);
        }
    };

    let name = wide_z(r"Local\KuKuRemoteSingleInstanceMutex");
    unsafe {
        let mut h = CreateMutexW(ptr::null_mut(), 0, name.as_ptr());
        if h.is_null() {
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Check if the running instance is the exact same version & executable path.
            // If it's an older version (e.g. legacy <=0.1.8.0012 in %LOCALAPPDATA% with no
            // running_instance.json), terminate the stale process and take over cleanly!
            let existing_meta = std::fs::read_to_string(&meta_path)
                .ok()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
            let same_instance = existing_meta.as_ref().is_some_and(|v| {
                let v_ver = v.get("version").and_then(|x| x.as_str()).unwrap_or("");
                let v_exe = v.get("exe").and_then(|x| x.as_str()).unwrap_or("");
                v_ver == cur_ver
                    && !cur_exe.is_empty()
                    && v_exe.eq_ignore_ascii_case(&cur_exe)
            });
            if same_instance {
                let _ = CloseHandle(h);
                let _ = std::fs::write(data_dir.join("wake.signal"), b"wake");
                let win_title = wide_z("KuKu Remote");
                let hwnd = FindWindowW(ptr::null(), win_title.as_ptr());
                if !hwnd.is_null() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
                return false;
            }
            let _ = CloseHandle(h);
            let old_pid = existing_meta
                .as_ref()
                .and_then(|v| v.get("pid").and_then(|x| x.as_u64()))
                .unwrap_or(0) as u32;
            if old_pid > 0 && old_pid != std::process::id() {
                let _ = std::fs::remove_file(
                    data_dir
                        .join("crash_guard")
                        .join(format!("active_{old_pid}.json")),
                );
                // Never pass /T when terminating an older/leftover PID: during `--ota-relaunch`,
                // `old_pid` may be this child's parent/ancestor and `/T` would kill `self`.
                let _ = std::process::Command::new("taskkill")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args(["/F", "/PID", &old_pid.to_string()])
                    .output();
                std::thread::sleep(std::time::Duration::from_millis(250));
            } else {
                let cur_active_name = format!("active_{}.json", std::process::id());
                if let Ok(entries) = std::fs::read_dir(data_dir.join("crash_guard")) {
                    for entry in entries.flatten() {
                        if let Some(fname) = entry.file_name().to_str()
                            && fname.starts_with("active_")
                            && fname.ends_with(".json")
                            && fname != cur_active_name
                        {
                            let _ = std::fs::remove_file(entry.path());
                        }
                    }
                }
                let protected_pids = crate::win_service::uac_protected_pids();
                let mut tk_args = vec![
                    "/F".to_owned(),
                    "/FI".to_owned(),
                    format!("PID ne {}", std::process::id()),
                    "/FI".to_owned(),
                    "SERVICES eq N/A".to_owned(),
                    "/FI".to_owned(),
                    "USERNAME ne SYSTEM".to_owned(),
                ];
                for hp in protected_pids {
                    if hp > 0 && hp != std::process::id() {
                        tk_args.push("/FI".to_owned());
                        tk_args.push(format!("PID ne {hp}"));
                    }
                }
                tk_args.push("/IM".to_owned());
                tk_args.push("kuku-remote-app.exe".to_owned());
                let _ = std::process::Command::new("taskkill")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args(&tk_args)
                    .output();
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            let mut acquired = false;
            for _ in 0..15 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                h = CreateMutexW(ptr::null_mut(), 0, name.as_ptr());
                if h.is_null() {
                    acquired = true;
                    break;
                }
                if GetLastError() != ERROR_ALREADY_EXISTS {
                    WIN_SINGLE_INSTANCE_MUTEX
                        .store(h as usize, std::sync::atomic::Ordering::SeqCst);
                    acquired = true;
                    break;
                }
                let _ = CloseHandle(h);
            }
            if !acquired {
                return false;
            }
            write_meta();
            return true;
        }
        WIN_SINGLE_INSTANCE_MUTEX
            .store(h as usize, std::sync::atomic::Ordering::SeqCst);
        write_meta();
        true
    }
}

pub fn release_single_instance_mutex() {
    ensure_headless_virtual_mouse_present(false);
    let prev =
        WIN_SINGLE_INSTANCE_MUTEX.swap(0, std::sync::atomic::Ordering::SeqCst);
    if prev != 0 {
        unsafe {
            let _ = CloseHandle(prev as *mut c_void);
        }
    }
}

struct IconInfoGuard(ICONINFO);
impl Drop for IconInfoGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.0.hbm_mask.is_null() {
                let _ = DeleteObject(self.0.hbm_mask);
            }
            if !self.0.hbm_color.is_null() {
                let _ = DeleteObject(self.0.hbm_color);
            }
        }
    }
}

fn map_win32_std_cursor_res_id(res_id: u16) -> Option<CursorShapeKind> {
    match res_id {
        32512 => Some(CursorShapeKind::Default),
        32513 => Some(CursorShapeKind::Text),
        32514 => Some(CursorShapeKind::Wait),
        32650 => Some(CursorShapeKind::Progress),
        32515 => Some(CursorShapeKind::Crosshair),
        32516 | 32645 | 32652 | 32655 | 32656 => Some(CursorShapeKind::NsResize),
        32640 | 32646 | 32654 => Some(CursorShapeKind::Grab),
        32642 => Some(CursorShapeKind::NwseResize),
        32643 => Some(CursorShapeKind::NeswResize),
        32644 | 32653 | 32657 | 32658 => Some(CursorShapeKind::EwResize),
        32648 => Some(CursorShapeKind::NotAllowed),
        32649 | 32651 | 32671 | 32672 => Some(CursorShapeKind::Pointer),
        32663 => Some(CursorShapeKind::Grabbing),
        _ => None,
    }
}

fn is_win32_user32_cursor_module(sz_mod_name: &[u16]) -> bool {
    let end = sz_mod_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(sz_mod_name.len());
    if end == 0 {
        return true;
    }
    let mod_lower = String::from_utf16_lossy(&sz_mod_name[..end]).to_ascii_lowercase();
    mod_lower == "user32.dll"
        || mod_lower.ends_with("\\user32.dll")
        || mod_lower.ends_with("/user32.dll")
}

fn inspect_custom_cursor_win32(
    h_cursor: *mut c_void,
) -> Option<(CursorShapeKind, i32, i32)> {
    if h_cursor.is_null() {
        return None;
    }
    unsafe {
        let mut ii: ICONINFO = zeroed();
        let mut got_info = false;
        if !WIN_CURSOR_CLOAKED_FLAG.load(Ordering::Acquire) {
            let mut ii_ex: ICONINFOEXW = zeroed();
            ii_ex.cb_size = size_of::<ICONINFOEXW>() as u32;
            if GetIconInfoExW(h_cursor, &mut ii_ex) != 0 {
                ii = ICONINFO {
                    f_icon: ii_ex.f_icon,
                    x_hotspot: ii_ex.x_hotspot,
                    y_hotspot: ii_ex.y_hotspot,
                    hbm_mask: ii_ex.hbm_mask,
                    hbm_color: ii_ex.hbm_color,
                };
                got_info = true;
                if ii_ex.w_res_id != 0
                    && is_win32_user32_cursor_module(&ii_ex.sz_mod_name)
                    && let Some(std_shape) = map_win32_std_cursor_res_id(ii_ex.w_res_id)
                {
                    let _guard = IconInfoGuard(ii);
                    return Some((
                        std_shape,
                        ii_ex.x_hotspot as i32,
                        ii_ex.y_hotspot as i32,
                    ));
                }
            }
        }
        if !got_info && GetIconInfo(h_cursor, &mut ii) == 0 {
            return None;
        }
        let guard = IconInfoGuard(ii);
        let screen_dc = GetDC(ptr::null_mut());
        if screen_dc.is_null() {
            return None;
        }

        let read_topdown_u32 = |hbm: *mut c_void, w: i32, h: i32| -> Option<Vec<u32>> {
            if hbm.is_null() || w <= 0 || h <= 0 || w > 256 || h > 512 {
                return None;
            }
            let mut bmi = BITMAPINFO {
                bmi_header: BITMAPINFOHEADER {
                    bi_size: size_of::<BITMAPINFOHEADER>() as u32,
                    bi_width: w,
                    bi_height: -h,
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: 0,
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                bmi_colors: [0],
            };
            let mut px = vec![0u32; (w as usize) * (h as usize)];
            let ok = GetDIBits(
                screen_dc,
                hbm,
                0,
                h as u32,
                px.as_mut_ptr().cast(),
                &mut bmi,
                0,
            );
            (ok > 0).then_some(px)
        };

        let parsed: Option<(i32, i32, Vec<bool>)> = if !guard.0.hbm_color.is_null() {
            let mut bm: BITMAP = zeroed();
            if GetObjectW(
                guard.0.hbm_color,
                size_of::<BITMAP>() as i32,
                (&mut bm as *mut BITMAP).cast(),
            ) > 0
            {
                let w = bm.bm_width;
                let h = bm.bm_height.abs();
                if let Some(color_px) = read_topdown_u32(guard.0.hbm_color, w, h) {
                    let has_alpha = color_px.iter().any(|&p| (p >> 24) != 0);
                    let vis = if has_alpha {
                        super::build_argb_cursor_visibility_mask(&color_px)
                    } else if let Some(mask_px) = read_topdown_u32(guard.0.hbm_mask, w, h) {
                        color_px
                            .iter()
                            .zip(mask_px.iter())
                            .map(|(&c, &m)| (m & 0x00FF_FFFF) == 0 || (c & 0x00FF_FFFF) != 0)
                            .collect()
                    } else {
                        color_px.iter().map(|&c| (c & 0x00FF_FFFF) != 0).collect()
                    };
                    Some((w, h, vis))
                } else {
                    None
                }
            } else {
                None
            }
        } else if !guard.0.hbm_mask.is_null() {
            let mut bm: BITMAP = zeroed();
            if GetObjectW(
                guard.0.hbm_mask,
                size_of::<BITMAP>() as i32,
                (&mut bm as *mut BITMAP).cast(),
            ) > 0
            {
                let w = bm.bm_width;
                let total_h = bm.bm_height.abs();
                let h = total_h / 2;
                if h >= 1
                    && let Some(stacked) = read_topdown_u32(guard.0.hbm_mask, w, h * 2)
                {
                    let plane_len = (w as usize) * (h as usize);
                    let (and_plane, xor_plane) = stacked.split_at(plane_len);
                    let vis = and_plane
                        .iter()
                        .zip(xor_plane.iter())
                        .map(|(&a, &x)| (a & 0x00FF_FFFF) == 0 || (x & 0x00FF_FFFF) != 0)
                        .collect();
                    Some((w, h, vis))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let _ = ReleaseDC(ptr::null_mut(), screen_dc);

        let (w, h, vis) = parsed?;
        let (hx, hy) = if guard.0.f_icon != 0 {
            (w / 2, h / 2)
        } else {
            (guard.0.x_hotspot as i32, guard.0.y_hotspot as i32)
        };
        let shape = super::classify_custom_cursor_mask(w, h, hx, hy, &vis);
        Some((shape, hx, hy))
    }
}

fn cursor_hotspot_and_dims_win32(h_cursor: *mut c_void) -> (i32, i32, i32, i32) {
    if h_cursor.is_null() {
        return (0, 0, 0, 0);
    }
    unsafe {
        let mut ii: ICONINFO = zeroed();
        if GetIconInfo(h_cursor, &mut ii) == 0 {
            return (0, 0, 0, 0);
        }
        let guard = IconInfoGuard(ii);
        let mut cur_w = 0i32;
        let mut cur_h = 0i32;
        if !guard.0.hbm_color.is_null() {
            let mut bm: BITMAP = zeroed();
            if GetObjectW(
                guard.0.hbm_color,
                size_of::<BITMAP>() as i32,
                (&mut bm as *mut BITMAP).cast(),
            ) > 0
            {
                cur_w = bm.bm_width.max(0);
                cur_h = bm.bm_height.abs();
            }
        } else if !guard.0.hbm_mask.is_null() {
            let mut bm: BITMAP = zeroed();
            if GetObjectW(
                guard.0.hbm_mask,
                size_of::<BITMAP>() as i32,
                (&mut bm as *mut BITMAP).cast(),
            ) > 0
            {
                cur_w = bm.bm_width.max(0);
                cur_h = (bm.bm_height.abs() / 2).max(0);
            }
        }
        let (hx, hy) = if guard.0.f_icon != 0 && cur_w > 0 && cur_h > 0 {
            (cur_w / 2, cur_h / 2)
        } else {
            (guard.0.x_hotspot as i32, guard.0.y_hotspot as i32)
        };
        (hx, hy, cur_w, cur_h)
    }
}

fn cursor_hotspot_win32(h_cursor: *mut c_void) -> (i32, i32) {
    let (hx, hy, _, _) = cursor_hotspot_and_dims_win32(h_cursor);
    (hx, hy)
}

fn current_windows_exe_clean() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let resolved = std::fs::canonicalize(&exe).unwrap_or(exe);
    let raw = resolved.to_string_lossy().into_owned();
    Some(raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned())
}

fn is_process_elevated_win32() -> bool {
    static ELEVATED_CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ELEVATED_CACHE.get_or_init(|| {
        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_ELEVATION_CLASS: u32 = 20;
        unsafe {
            let mut token: *mut c_void = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0
                || token.is_null()
            {
                return false;
            }
            let mut elevation: u32 = 0;
            let mut ret_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TOKEN_ELEVATION_CLASS,
                (&mut elevation as *mut u32) as *mut c_void,
                size_of::<u32>() as u32,
                &mut ret_len,
            );
            let _ = CloseHandle(token);
            ok != 0 && elevation != 0
        }
    })
}

static WIN_FG_UIPI_CACHE_HWND: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_FG_UIPI_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_FG_UIPI_CACHE_VAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

static WIN_FOCUS_UIPI_CACHE_HWND: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_FOCUS_UIPI_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_FOCUS_UIPI_CACHE_VAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

static WIN_VM_GUEST_CACHE_FG: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_VM_GUEST_CACHE_FOCUS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_VM_GUEST_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_VM_GUEST_CACHE_VAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

static WIN_PT_UIPI_CACHE_HWND: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_PT_UIPI_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_PT_UIPI_CACHE_VAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

static WIN_WHEEL_TARGET_CACHE_HWND: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_WHEEL_TARGET_CACHE_ROOT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_WHEEL_TARGET_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_WHEEL_TARGET_CACHE_KIND: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
static WIN_WHEEL_FG_CACHE_HWND: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_WHEEL_FG_CACHE_ROOT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static WIN_WHEEL_FG_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_WHEEL_FG_CACHE_KIND: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
static WIN_WHEEL_ROUTING_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_WHEEL_ROUTING_MOUSE_POS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

#[repr(C)]
struct WinSidAndAttributes {
    sid: *mut c_void,
    attributes: u32,
}

/// Queries `(integrity_level_rid, has_uiaccess)` for an open process token handle.
unsafe fn query_token_il_and_uiaccess(token: *mut c_void) -> Option<(u32, bool)> {
    const TOKEN_INTEGRITY_LEVEL_CLASS: u32 = 25;
    const TOKEN_UIACCESS_CLASS: u32 = 26;

    let mut il_buf = [0usize; 16];
    let mut ret_len: u32 = 0;
    let il_ok = unsafe {
        GetTokenInformation(
            token,
            TOKEN_INTEGRITY_LEVEL_CLASS,
            il_buf.as_mut_ptr() as *mut c_void,
            std::mem::size_of_val(&il_buf) as u32,
            &mut ret_len,
        )
    };
    if il_ok == 0 || (ret_len as usize) < size_of::<WinSidAndAttributes>() {
        return None;
    }
    let label = unsafe { &*(il_buf.as_ptr() as *const WinSidAndAttributes) };
    if label.sid.is_null() {
        return None;
    }
    let count_ptr = unsafe { GetSidSubAuthorityCount(label.sid) };
    if count_ptr.is_null() {
        return None;
    }
    let count = unsafe { *count_ptr };
    if count == 0 {
        return None;
    }
    let rid_ptr = unsafe { GetSidSubAuthority(label.sid, u32::from(count - 1)) };
    if rid_ptr.is_null() {
        return None;
    }
    let il_rid = unsafe { *rid_ptr };

    let mut uia: u32 = 0;
    let mut uia_len: u32 = 0;
    let uia_ok = unsafe {
        GetTokenInformation(
            token,
            TOKEN_UIACCESS_CLASS,
            (&mut uia as *mut u32) as *mut c_void,
            size_of::<u32>() as u32,
            &mut uia_len,
        )
    };
    Some((il_rid, uia_ok != 0 && uia != 0))
}

/// Returns and caches this process's `(integrity_level_rid, has_uiaccess)` UIPI profile.
fn own_process_uipi_profile() -> (u32, bool) {
    static PROFILE: std::sync::OnceLock<(u32, bool)> = std::sync::OnceLock::new();
    *PROFILE.get_or_init(|| {
        let fallback = (if is_process_elevated_win32() { 0x3000 } else { 0x2000 }, false);
        if cfg!(test) {
            return fallback;
        }
        unsafe {
            const TOKEN_QUERY: u32 = 0x0008;
            let mut token: *mut c_void = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0
                || token.is_null()
            {
                return fallback;
            }
            let res = query_token_il_and_uiaccess(token).unwrap_or(fallback);
            let _ = CloseHandle(token);
            res
        }
    })
}

fn hwnd_exceeds_own_uipi_cached(
    hwnd: *mut c_void,
    cache_hwnd: &std::sync::atomic::AtomicUsize,
    cache_ms: &std::sync::atomic::AtomicU64,
    cache_val: &std::sync::atomic::AtomicBool,
) -> bool {
    if cfg!(test) || hwnd.is_null() || IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        return false;
    }
    const GA_ROOT: u32 = 2;
    let root = unsafe {
        let r = GetAncestor(hwnd, GA_ROOT);
        if r.is_null() { hwnd } else { r }
    };
    let cache_key = hwnd as usize;
    let now_ms = win_monotonic_ms();
    let prev_ms = cache_ms.load(Ordering::Acquire);
    if prev_ms > 0
        && now_ms.saturating_sub(prev_ms) < 80
        && cache_hwnd.load(Ordering::Acquire) == cache_key
    {
        return cache_val.load(Ordering::Acquire);
    }
    let (own_il, own_uia) = own_process_uipi_profile();
    let check_pid_exceeds = |pid: u32| -> bool {
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        unsafe {
            const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
            const TOKEN_QUERY: u32 = 0x0008;
            let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if hproc.is_null() {
                // Protected / SYSTEM / higher-IL processes deny limited query access.
                true
            } else {
                let mut token: *mut c_void = ptr::null_mut();
                let res = if OpenProcessToken(hproc, TOKEN_QUERY, &mut token) == 0
                    || token.is_null()
                {
                    true
                } else {
                    let parsed = query_token_il_and_uiaccess(token);
                    let _ = CloseHandle(token);
                    match parsed {
                        Some((target_il, target_uia)) => super::uipi_requires_system_bridge(
                            own_il,
                            own_uia,
                            target_il,
                            target_uia,
                        ),
                        None => true,
                    }
                };
                let _ = CloseHandle(hproc);
                res
            }
        }
    };
    // Check BOTH the hit child HWND (e.g., cross-process elevated VMware `MKSEmbedded` /
    // `vmware-vmx.exe`) AND the top-level root HWND (`vmware.exe`) when their PIDs differ.
    let exceeds = unsafe {
        let mut root_pid: u32 = 0;
        GetWindowThreadProcessId(root, &mut root_pid);
        let mut child_pid: u32 = 0;
        if root != hwnd {
            GetWindowThreadProcessId(hwnd, &mut child_pid);
        }
        check_pid_exceeds(root_pid) || (child_pid != 0 && child_pid != root_pid && check_pid_exceeds(child_pid))
    };
    cache_hwnd.store(cache_key, Ordering::Release);
    cache_val.store(exceeds, Ordering::Release);
    cache_ms.store(now_ms.max(1), Ordering::Release);
    exceeds
}

fn foreground_window_exceeds_own_uipi_cached() -> bool {
    if cfg!(test) || IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        return false;
    }
    let fg = unsafe { GetForegroundWindow() };
    if hwnd_exceeds_own_uipi_cached(
        fg,
        &WIN_FG_UIPI_CACHE_HWND,
        &WIN_FG_UIPI_CACHE_MS,
        &WIN_FG_UIPI_CACHE_VAL,
    ) {
        return true;
    }
    // Also inspect `GetGUIThreadInfo(0).hwndFocus` so embedded child windows owned by elevated /
    // SYSTEM `vmware-vmx.exe` (`MKSEmbedded`) trigger UIPI escalation even when the top-level
    // `vmware.exe` frame runs at medium integrity (`fb_6dc05c09`).
    let focus = unsafe {
        let mut gti: GUITHREADINFO = zeroed();
        gti.cb_size = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(0, &mut gti) != 0 {
            gti.hwnd_focus
        } else {
            ptr::null_mut()
        }
    };
    if !focus.is_null() && focus != fg {
        return hwnd_exceeds_own_uipi_cached(
            focus,
            &WIN_FOCUS_UIPI_CACHE_HWND,
            &WIN_FOCUS_UIPI_CACHE_MS,
            &WIN_FOCUS_UIPI_CACHE_VAL,
        );
    }
    false
}

fn packet_target_requires_uac_bridge(
    monitor: &DesktopMonitorInfo,
    state: &DesktopInputState,
    packet: &KrpInputPacket,
) -> bool {
    if cfg!(test) || IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        return false;
    }
    let (_, own_uia) = own_process_uipi_profile();
    if let KrpInputPacket::HidKey {
        usb_hid_usage,
        pressed,
        modifiers,
        ..
    } = packet
        && super::is_windows_uiaccess_task_switch_hid(
            own_uia,
            *usb_hid_usage,
            *pressed,
            *modifiers,
            state.held_modifier_mask,
        )
    {
        return true;
    }
    if foreground_window_exceeds_own_uipi_cached() {
        return true;
    }
    // Route pointer, wheel, touch, trackpad gesture, keyboard, and text input through the
    // elevated `SYSTEM` + `TokenUIAccess = 1` UAC bridge when available for VMware / VM guest
    // windows (`MKSEmbedded`, `VMUIFrame`, etc.) so both guest input (`vmware-vmx` / `mkssandbox`)
    // and outer-menu `ClipCursor(NULL)` escape clicks execute in a unified `TokenUIAccess = 1` context.
    if super::is_windows_vm_guest_uac_bridge_packet(packet)
        && is_foreground_or_focus_vm_guest_window_cached()
        && crate::win_service::is_uac_bridge_available_fast()
    {
        return true;
    }
    let target_pt: Option<POINT> = match packet {
        KrpInputPacket::PointerMouse {
            relative: false,
            x_or_dx,
            y_or_dy,
            ..
        } => {
            let (mx, my) = super::map_pointer_to_monitor(monitor, *x_or_dx, *y_or_dy);
            Some(POINT {
                x: mx.round() as i32,
                y: my.round() as i32,
            })
        }
        KrpInputPacket::Multitouch { normalized, slots } => slots
            .iter()
            .find(|s| s.tracking_id >= 0 && s.pressure > 0)
            .map(|s| {
                if *normalized {
                    let (mx, my) =
                        super::map_pointer_to_monitor(monitor, s.x as i32, s.y as i32);
                    POINT {
                        x: mx.round() as i32,
                        y: my.round() as i32,
                    }
                } else {
                    POINT {
                        x: monitor.origin_x.saturating_add(s.x as i32),
                        y: monitor.origin_y.saturating_add(s.y as i32),
                    }
                }
            }),
        KrpInputPacket::PointerMouse { relative: true, .. }
        | KrpInputPacket::WheelScroll { .. }
        | KrpInputPacket::TrackpadGesture { .. } => {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { (GetCursorPos(&mut pt) != 0).then_some(pt) }
        }
        _ => None,
    };
    if let Some(pt) = target_pt {
        let hit = unsafe { WindowFromPoint(pt) };
        if hwnd_exceeds_own_uipi_cached(
            hit,
            &WIN_PT_UIPI_CACHE_HWND,
            &WIN_PT_UIPI_CACHE_MS,
            &WIN_PT_UIPI_CACHE_VAL,
        ) {
            return true;
        }
        let prev_buttons = if state.routed_via_uac_bridge {
            state.uac_bridge_buttons
        } else {
            state.last_buttons
        };
        if let KrpInputPacket::PointerMouse {
            relative: false,
            buttons,
            ..
        } = packet
            && (*buttons & !prev_buttons & 0x07) != 0
            && !own_uia
            && crate::win_service::is_uac_bridge_available_fast()
        {
            let mut clip_rc: RECT = unsafe { zeroed() };
            if unsafe { GetClipCursor(&mut clip_rc) } != 0 {
                let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
                let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
                let vw = (unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }).max(1);
                let vh = (unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }).max(1);
                if super::should_clear_host_clip_cursor(
                    false,
                    true,
                    pt.x,
                    pt.y,
                    (clip_rc.left, clip_rc.top, clip_rc.right, clip_rc.bottom),
                    (vx, vy, vx.saturating_add(vw), vy.saturating_add(vh)),
                ) {
                    return true;
                }
            }
        }
    }
    false
}

static WIN_LAST_DESKTOP_NAME: std::sync::OnceLock<std::sync::Mutex<String>> =
    std::sync::OnceLock::new();
static IS_SYSTEM_DESKTOP_WORKER: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_INPUT_WAS_SECURE_DESKTOP: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn mark_system_desktop_worker_mode() {
    IS_SYSTEM_DESKTOP_WORKER.store(true, std::sync::atomic::Ordering::SeqCst);
}

pub fn is_process_elevated() -> bool {
    is_process_elevated_win32()
}

pub fn is_secure_desktop_active() -> bool {
    const DESKTOP_READOBJECTS: u32 = 0x0001;
    let active = unsafe {
        let h = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if h.is_null() {
            true
        } else {
            let name = query_desktop_name_win32(h).unwrap_or_default();
            let _ = CloseDesktop(h);
            !name.is_empty() && !name.eq_ignore_ascii_case("Default")
        }
    };
    WIN_SECURE_DESK_CACHE_VAL.store(active, Ordering::Release);
    WIN_SECURE_DESK_CACHE_MS.store(win_monotonic_ms().max(1), Ordering::Release);
    active
}

unsafe fn open_active_input_desktop_with_fallback(write_access: bool) -> *mut c_void {
    for &mask in super::win_input_desktop_access_masks(write_access) {
        let h = unsafe { OpenInputDesktop(0, 0, mask) };
        if !h.is_null() {
            return h;
        }
    }
    ptr::null_mut()
}

pub fn query_active_input_desktop_name() -> Option<String> {
    unsafe {
        let h = open_active_input_desktop_with_fallback(false);
        if h.is_null() {
            return None;
        }
        let name = query_desktop_name_win32(h);
        let _ = CloseDesktop(h);
        name
    }
}

/// Binds a freshly spawned OS thread (zero HWNDs / zero hooks, immune to `ERROR_BUSY 170`)
/// to the active Windows input desktop (`WinSta0\Default` or `WinSta0\Winlogon`).
pub fn bind_fresh_thread_to_active_input_desktop() -> Option<String> {
    let name = unsafe {
        let h = open_active_input_desktop_with_fallback(true);
        if h.is_null() {
            return None;
        }
        let name = query_desktop_name_win32(h);
        let ok = SetThreadDesktop(h) != 0;
        let _ = CloseDesktop(h);
        if !ok {
            return None;
        }
        name
    };
    enter_per_monitor_dpi_v2_thread();
    Some(name.unwrap_or_else(|| "Active".to_owned()))
}

fn resolve_live_monitor_on_current_desktop(req_mon: &DesktopMonitorInfo) -> DesktopMonitorInfo {
    enter_per_monitor_dpi_v2_thread();
    let live = enumerate_sorted_monitors_win32();
    if req_mon.id == super::ALL_MONITORS_TARGET_ID
        && let Some(vb) = super::compute_virtual_desktop_bounds(&live)
    {
        return vb;
    }
    live.iter()
        .find(|m| m.id == req_mon.id)
        .or_else(|| {
            live.iter()
                .find(|m| m.origin_x == req_mon.origin_x && m.origin_y == req_mon.origin_y)
        })
        .or_else(|| live.first())
        .cloned()
        .unwrap_or_else(|| req_mon.clone())
}

pub enum UacHelperCaptureOutcome {
    Frame(u32, u32, Vec<u8>),
    Unchanged,
    Unavailable,
}

static UAC_DWM_ANCHOR_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static UAC_DWM_ANCHOR_HWND: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static UAC_DWM_ANCHOR_ALPHA_TOGGLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Nudges the `1x1` layered anchor window's alpha (`1 <-> 2`) so DWM immediately composites and
/// delivers Frame 1 to `IDXGIOutputDuplication` on static Win11 XAML `consent.exe` prompts.
fn nudge_uac_dwm_composition_anchor_window() {
    if cfg!(test) {
        return;
    }
    let hwnd = UAC_DWM_ANCHOR_HWND.load(Ordering::Acquire) as *mut c_void;
    if hwnd.is_null() {
        return;
    }
    const LWA_ALPHA: u32 = 0x0000_0002;
    let next_alpha = if UAC_DWM_ANCHOR_ALPHA_TOGGLE.fetch_xor(true, Ordering::Relaxed) {
        1u8
    } else {
        2u8
    };
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, 0, next_alpha, LWA_ALPHA);
        let _ = InvalidateRect(hwnd, ptr::null(), 0);
    }
}

extern "system" fn uac_dwm_anchor_wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const WM_NCHITTEST: u32 = 0x0084;
    const HTTRANSPARENT: isize = -1;
    const MA_NOACTIVATE: isize = 3;
    match msg {
        WM_NCHITTEST => return HTTRANSPARENT,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE,
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Ensures a `1x1` click-through, non-activating (`alpha = 1`) layered tool window exists on the
/// worker process's bound desktop (`WinSta0\Winlogon`) once capture becomes active so DWM keeps
/// compositing the desktop surface and `IDXGIOutputDuplication` avoids exclusive-scanout resets.
fn ensure_uac_dwm_composition_anchor_window() {
    if cfg!(test) {
        return;
    }
    if UAC_DWM_ANCHOR_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kuku-uac-dwm".into())
        .spawn(|| {
            let _ = bind_fresh_thread_to_active_input_desktop();
            unsafe {
                const WS_POPUP: u32 = 0x8000_0000;
                const WS_EX_TOPMOST: u32 = 0x0000_0008;
                const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
                const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
                const WS_EX_LAYERED: u32 = 0x0008_0000;
                const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
                const LWA_ALPHA: u32 = 0x0000_0002;
                const SW_SHOWNOACTIVATE: i32 = 4;

                let h_inst = GetModuleHandleW(ptr::null());
                let class_name: Vec<u16> = "KuKuUacDwmAnchorWnd\0".encode_utf16().collect();
                let title: Vec<u16> = "KuKuUacDwmAnchor\0".encode_utf16().collect();
                let wc = WNDCLASSEXW {
                    cb_size: size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfn_wnd_proc: uac_dwm_anchor_wnd_proc,
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance: h_inst,
                    h_icon: ptr::null_mut(),
                    h_cursor: ptr::null_mut(),
                    hbr_background: ptr::null_mut(),
                    lpsz_menu_name: ptr::null(),
                    lpsz_class_name: class_name.as_ptr(),
                    h_icon_sm: ptr::null_mut(),
                };
                let _ = RegisterClassExW(&wc);
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST
                        | WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    h_inst,
                    ptr::null_mut(),
                );
                if hwnd.is_null() {
                    UAC_DWM_ANCHOR_STARTED.store(false, Ordering::Release);
                    return;
                }
                let _ = SetLayeredWindowAttributes(hwnd, 0, 1, LWA_ALPHA);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                UAC_DWM_ANCHOR_HWND.store(hwnd as usize, Ordering::Release);
                let mut msg: WINMSG = zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    let _ = TranslateMessage(&msg);
                    let _ = DispatchMessageW(&msg);
                }
                UAC_DWM_ANCHOR_HWND.store(0, Ordering::Release);
                let _ = DestroyWindow(hwnd);
            }
        });
}

pub struct UacBoundCaptureState {
    dxgi: Option<WinDxgiDuplicator>,
    next_dxgi_retry_at: Option<std::time::Instant>,
    dxgi_emitted_any: bool,
    last_want_cursor: bool,
    last_out_hash: u64,
    has_out_hash: bool,
    last_logged_tier: u8,
    gdi: WinGdiCaptureCache,
}

impl Default for UacBoundCaptureState {
    fn default() -> Self {
        Self::new()
    }
}

impl UacBoundCaptureState {
    pub fn new() -> Self {
        Self {
            dxgi: None,
            next_dxgi_retry_at: None,
            dxgi_emitted_any: false,
            last_want_cursor: false,
            last_out_hash: 0,
            has_out_hash: false,
            last_logged_tier: 0,
            gdi: WinGdiCaptureCache::empty(),
        }
    }

    pub fn capture(
        &mut self,
        req_mon: &DesktopMonitorInfo,
        want_cursor: bool,
        force_full: bool,
    ) -> UacHelperCaptureOutcome {
        ensure_uac_dwm_composition_anchor_window();
        let _ = sync_calling_thread_to_input_desktop();
        let mon = resolve_live_monitor_on_current_desktop(req_mon);
        let is_all_monitors = mon.id == super::ALL_MONITORS_TARGET_ID;
        let w = mon.width.clamp(320, if is_all_monitors { 15_360 } else { 7680 }) as i32;
        let h = mon.height.clamp(240, if is_all_monitors { 8640 } else { 4320 }) as i32;
        if want_cursor != self.last_want_cursor {
            self.last_want_cursor = want_cursor;
            self.has_out_hash = false;
        }
        let raw_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Relaxed);
        let max_h = if is_all_monitors {
            let (cw, ch) =
                super::compute_all_monitors_canvas_dims(w as u32, h as u32, raw_max_h);
            cw.min(ch)
        } else if h > 1440 || w > 2560 {
            if raw_max_h > 0 {
                raw_max_h.min(1440)
            } else {
                1080
            }
        } else {
            raw_max_h
        };

        // 1. Primary path inside `WinSta0\Winlogon`: DXGI `IDXGIOutputDuplication` captures the
        //    DWM-composited desktop output (including Windows 10/11 XAML / DirectComposition
        //    `Credential Dialog Xaml Host` UAC & Windows Hello dialogs). On `DXGI_ERROR_ACCESS_LOST`
        //    during desktop switch transitions, back off for 220ms before rebuilding `DuplicateOutput`
        //    while seamlessly serving `BitBlt(SRCCOPY | CAPTUREBLT)` frames in the meantime.
        let now = std::time::Instant::now();
        let dxgi_allowed = !is_all_monitors
            && (self.dxgi.is_some()
                || self.next_dxgi_retry_at.is_none_or(|dl| now >= dl));
        if dxgi_allowed {
            let needs_init = match self.dxgi.as_ref() {
                Some(d) => !d.matches_monitor(&mon),
                None => true,
            };
            if needs_init {
                self.dxgi_emitted_any = false;
                self.dxgi = WinDxgiDuplicator::try_create(&mon, true, true);
                if self.dxgi.is_none() {
                    self.next_dxgi_retry_at =
                        Some(now + std::time::Duration::from_millis(220));
                } else {
                    self.next_dxgi_retry_at = None;
                    nudge_uac_dwm_composition_anchor_window();
                }
            }
            if let Some(ref mut dup) = self.dxgi {
                if !self.dxgi_emitted_any {
                    nudge_uac_dwm_composition_anchor_window();
                }
                let wait_ms = if !self.dxgi_emitted_any || force_full {
                    24
                } else {
                    6
                };
                let (outcome, loss, _) =
                    dup.capture_rgba(&mon, want_cursor, wait_ms, false, 0, true, &mut self.last_logged_tier);
                if loss != DxgiLossReason::None {
                    self.dxgi = None;
                    self.dxgi_emitted_any = false;
                    self.next_dxgi_retry_at =
                        Some(std::time::Instant::now() + std::time::Duration::from_millis(220));
                } else {
                    match outcome {
                        DxgiCaptureOutcome::Frame(fw, fh, rgba) => {
                            self.dxgi_emitted_any = true;
                            let hash = super::fast_hash_frame_u64(&rgba);
                            if !force_full && self.has_out_hash && self.last_out_hash == hash {
                                return UacHelperCaptureOutcome::Unchanged;
                            }
                            self.last_out_hash = hash;
                            self.has_out_hash = true;
                            return UacHelperCaptureOutcome::Frame(fw, fh, rgba);
                        }
                        DxgiCaptureOutcome::Unchanged => {
                            if self.dxgi_emitted_any && !force_full && self.has_out_hash {
                                return UacHelperCaptureOutcome::Unchanged;
                            }
                        }
                        DxgiCaptureOutcome::GpuFrame(..) | DxgiCaptureOutcome::FallbackGdi => {}
                    }
                }
            }
        }

        // 2. Instant Frame-1 seed & `DXGI_ERROR_ACCESS_LOST` rebuild-window fallback:
        //    GDI `BitBlt(SRCCOPY | CAPTUREBLT)` captures layered surfaces on `WinSta0\Winlogon`.
        unsafe {
            let screen_dc = GetDC(ptr::null_mut());
            if !screen_dc.is_null() {
                let surface_ok = self.gdi.ensure_surface(screen_dc, w, h);
                let blt_ok = if surface_ok {
                    BitBlt(
                        self.gdi.mem_dc,
                        0,
                        0,
                        w,
                        h,
                        screen_dc,
                        mon.origin_x,
                        mon.origin_y,
                        SRCCOPY | CAPTUREBLT,
                    ) != 0
                } else {
                    false
                };
                ReleaseDC(ptr::null_mut(), screen_dc);
                if blt_ok {
                    if want_cursor {
                        draw_cursor_on_hdc(self.gdi.mem_dc, mon.origin_x, mon.origin_y, w, h);
                    }
                    let total = (w as usize) * (h as usize) * 4;
                    let src = std::slice::from_raw_parts(self.gdi.bits as *const u8, total);
                    let hash = super::fast_hash_frame_u64(src);
                    if !force_full && self.has_out_hash && self.last_out_hash == hash {
                        return UacHelperCaptureOutcome::Unchanged;
                    }
                    self.last_out_hash = hash;
                    self.has_out_hash = true;
                    if let Some((out_w, out_h, rgba)) = read_d3d11_mapped_to_rgba(
                        self.gdi.bits as *const u8,
                        (w as usize) * 4,
                        w as u32,
                        h as u32,
                        windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                        max_h,
                        WinHdrTonemapParams::sdr_default(),
                    ) {
                        return UacHelperCaptureOutcome::Frame(out_w, out_h, rgba);
                    }
                    let mut rgba = vec![255u8; total];
                    super::bgra_to_rgba_u32(src, &mut rgba);
                    return UacHelperCaptureOutcome::Frame(w as u32, h as u32, rgba);
                }
            }
        }
        UacHelperCaptureOutcome::Unavailable
    }
}

thread_local! {
    static IN_BOUND_DESKTOP_INPUT_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct BoundDesktopInputThreadGuard(bool);

impl BoundDesktopInputThreadGuard {
    fn enter() -> Self {
        let prev = IN_BOUND_DESKTOP_INPUT_THREAD.with(|c| {
            let old = c.get();
            c.set(true);
            old
        });
        Self(prev)
    }
}

impl Drop for BoundDesktopInputThreadGuard {
    fn drop(&mut self) {
        IN_BOUND_DESKTOP_INPUT_THREAD.with(|c| c.set(self.0));
    }
}

enum SystemInputJob {
    Dispatch {
        monitor: DesktopMonitorInfo,
        packet: KrpInputPacket,
        reply: std::sync::mpsc::SyncSender<(bool, u8, u8)>,
    },
}

struct SystemDesktopInputDispatcher {
    bound_desktop: String,
    tx: Option<std::sync::mpsc::SyncSender<SystemInputJob>>,
}

static WIN_SYSTEM_INPUT_DISPATCHER: std::sync::OnceLock<
    std::sync::Mutex<SystemDesktopInputDispatcher>,
> = std::sync::OnceLock::new();

impl SystemDesktopInputDispatcher {
    fn new() -> Self {
        Self {
            bound_desktop: String::new(),
            tx: None,
        }
    }

    fn ensure_worker(&mut self) -> Option<&std::sync::mpsc::SyncSender<SystemInputJob>> {
        let cur_desk_opt = query_active_input_desktop_name();
        let need_respawn = super::should_respawn_bound_input_worker(
            self.tx.is_some(),
            &self.bound_desktop,
            cur_desk_opt.as_deref(),
        );
        if need_respawn {
            self.tx = None;
            self.bound_desktop.clear();
            let (tx, rx) = std::sync::mpsc::sync_channel::<SystemInputJob>(32);
            let (bind_tx, bind_rx) = std::sync::mpsc::sync_channel::<Option<String>>(1);
            let _ = std::thread::Builder::new()
                .name("kuku-win-sys-input".into())
                .spawn(move || {
                    let _guard = BoundDesktopInputThreadGuard::enter();
                    let Some(actual_desk) = bind_fresh_thread_to_active_input_desktop() else {
                        let _ = bind_tx.send(None);
                        return;
                    };
                    let _ = bind_tx.send(Some(actual_desk));
                    let mut worker_state = DesktopInputState::default();
                    while let Ok(job) = rx.recv() {
                        match job {
                            SystemInputJob::Dispatch {
                                monitor,
                                packet,
                                reply,
                            } => {
                                let _ = sync_calling_thread_to_input_desktop();
                                let live_mon = resolve_live_monitor_on_current_desktop(&monitor);
                                let ok = dispatch_input_inner(
                                    &live_mon,
                                    &mut worker_state,
                                    &packet,
                                    true,
                                )
                                .is_ok();
                                let _ = reply.send((
                                    ok,
                                    worker_state.last_buttons,
                                    worker_state.held_modifier_mask,
                                ));
                            }
                        }
                    }
                    let _ = release_all_modifiers_with_state(None);
                });
            if let Ok(Some(bound_name)) =
                bind_rx.recv_timeout(std::time::Duration::from_millis(250))
            {
                self.bound_desktop = bound_name;
                self.tx = Some(tx);
            }
        }
        self.tx.as_ref()
    }

    fn dispatch(
        &mut self,
        monitor: &DesktopMonitorInfo,
        packet: &KrpInputPacket,
    ) -> Result<(u8, u8), String> {
        for attempt in 0..2 {
            let (rtx, rrx) = std::sync::mpsc::sync_channel(1);
            let Some(tx) = self.ensure_worker() else {
                return Err("win_system_input_worker_bind_failed".into());
            };
            if tx
                .send(SystemInputJob::Dispatch {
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
            let timeout_ms = super::compute_win_input_dispatch_timeout_ms(packet);
            match rrx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
                Ok((true, buttons, mods)) => return Ok((buttons, mods)),
                Ok((false, _, _)) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.tx = None;
                    self.bound_desktop.clear();
                    if attempt == 1 {
                        return Err("win_system_input_worker_failed".into());
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    self.tx = None;
                    self.bound_desktop.clear();
                    if matches!(packet, KrpInputPacket::TextCommit(_)) {
                        return Err("win_system_input_text_commit_timeout".into());
                    }
                    if attempt == 1 {
                        return Err("win_system_input_worker_failed".into());
                    }
                }
            }
        }
        Err("win_system_input_worker_failed".into())
    }
}

fn dispatch_via_system_desktop_input_worker(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
) -> Result<(), String> {
    let lock = WIN_SYSTEM_INPUT_DISPATCHER
        .get_or_init(|| std::sync::Mutex::new(SystemDesktopInputDispatcher::new()));
    let mut guard = lock
        .lock()
        .map_err(|_| "win_system_input_lock_poisoned".to_owned())?;
    match guard.dispatch(monitor, packet) {
        Ok((buttons, mods)) => {
            state.last_buttons = buttons;
            state.held_modifier_mask = mods;
            Ok(())
        }
        Err(err) => {
            drop(guard);
            if err == "win_system_input_text_commit_timeout" {
                return Err(err);
            }
            let _ = sync_calling_thread_to_input_desktop();
            let live_mon = resolve_live_monitor_on_current_desktop(monitor);
            if dispatch_input_inner(&live_mon, state, packet, true).is_ok() {
                Ok(())
            } else {
                Err(err)
            }
        }
    }
}

pub fn dispatch_input_on_bound_desktop(
    req_mon: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
) -> Result<(), String> {
    let _guard = BoundDesktopInputThreadGuard::enter();
    let _ = sync_calling_thread_to_input_desktop();
    let mon = resolve_live_monitor_on_current_desktop(req_mon);
    dispatch_input_inner(&mon, state, packet, true)
}

fn query_desktop_name_win32(hdesk: *mut c_void) -> Option<String> {
    const UOI_NAME: i32 = 2;
    if hdesk.is_null() {
        return None;
    }
    unsafe {
        let mut buf = [0u16; 128];
        let mut needed: u32 = 0;
        if GetUserObjectInformationW(
            hdesk,
            UOI_NAME,
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * 2) as u32,
            &mut needed,
        ) == 0
        {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// Rebinds the calling worker thread to the currently active Windows input desktop
/// (`WinSta0\Default` <-> `WinSta0\Winlogon`) when running as `SYSTEM` pre-login agent or
/// across desktop transitions. Returns `(can_access_input_desktop, desktop_switched)`.
fn sync_calling_thread_to_input_desktop() -> (bool, bool) {
    unsafe {
        let h_input = open_active_input_desktop_with_fallback(true);
        if h_input.is_null() {
            return (false, false);
        }
        let input_name = query_desktop_name_win32(h_input).unwrap_or_default();
        let cur_desk = GetThreadDesktop(GetCurrentThreadId());
        let cur_name = query_desktop_name_win32(cur_desk).unwrap_or_default();
        let switched_thread_ok =
            if !input_name.is_empty() && !input_name.eq_ignore_ascii_case(&cur_name) {
                release_all_modifiers_with_state_ex(None, true);
                SetThreadDesktop(h_input) != 0
            } else {
                true
            };
        let _ = CloseDesktop(h_input);

        let mut global_switched = false;
        if switched_thread_ok && !input_name.is_empty() {
            let lock =
                WIN_LAST_DESKTOP_NAME.get_or_init(|| std::sync::Mutex::new(String::new()));
            if let Ok(mut prev) = lock.lock() {
                if !prev.is_empty() && !prev.eq_ignore_ascii_case(&input_name) {
                    global_switched = true;
                }
                if !prev.eq_ignore_ascii_case(&input_name) {
                    *prev = input_name;
                }
            }
        }
        (switched_thread_ok, global_switched)
    }
}

fn probe_screen_capture_raw() -> bool {
    let _ = sync_calling_thread_to_input_desktop();
    unsafe {
        let screen_dc = GetDC(ptr::null_mut());
        if screen_dc.is_null() {
            return false;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            let _ = ReleaseDC(ptr::null_mut(), screen_dc);
            return false;
        }
        let bmi = BITMAPINFO {
            bmi_header: BITMAPINFOHEADER {
                bi_size: size_of::<BITMAPINFOHEADER>() as u32,
                bi_width: 1,
                bi_height: -1,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            bmi_colors: [0],
        };
        let mut bits: *mut c_void = ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, ptr::null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(ptr::null_mut(), screen_dc);
            return false;
        }
        let old_obj = SelectObject(mem_dc, dib);
        let ok = BitBlt(mem_dc, 0, 0, 1, 1, screen_dc, 0, 0, SRCCOPY);
        let _ = SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(ptr::null_mut(), screen_dc);
        ok != 0
    }
}

static WIN_SCREEN_PROBE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(bool, std::time::Instant)>>,
> = std::sync::OnceLock::new();

fn probe_screen_capture_win32(force: bool) -> bool {
    let lock = WIN_SCREEN_PROBE_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if !force
        && let Ok(g) = lock.lock()
        && let Some((val, ts)) = *g
    {
        let ttl = if val {
            std::time::Duration::from_secs(60)
        } else {
            std::time::Duration::from_secs(5)
        };
        if ts.elapsed() < ttl {
            return val && probe_input_desktop_win32();
        }
    }
    let val = probe_screen_capture_raw();
    if let Ok(mut g) = lock.lock() {
        *g = Some((val, std::time::Instant::now()));
    }
    val
}

fn probe_input_desktop_win32() -> bool {
    const DESKTOP_READOBJECTS: u32 = 0x0001;
    const DESKTOP_HOOKCONTROL: u32 = 0x0008;
    const DESKTOP_WRITEOBJECTS: u32 = 0x0080;
    unsafe {
        let hdesk = OpenInputDesktop(
            0,
            0,
            DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS | DESKTOP_HOOKCONTROL,
        );
        if hdesk.is_null() {
            return false;
        }
        let _ = CloseDesktop(hdesk);
        true
    }
}

fn firewall_rule_matches_exe(rule_str: &str, name_tag: &str, exe_lower: Option<&str>) -> bool {
    let expected_name = name_tag
        .strip_prefix("Name=")
        .unwrap_or(name_tag)
        .trim_matches('\0')
        .trim();
    let expected_proto = if expected_name.ends_with("-TCP") {
        Some("6")
    } else if expected_name.ends_with("-UDP") {
        Some("17")
    } else {
        None
    };

    let mut has_name = false;
    let mut has_allow = false;
    let mut has_active = false;
    let mut has_dir_in = false;
    let mut has_proto = expected_proto.is_none();
    let mut rule_app_lower: Option<String> = None;

    for raw_part in rule_str.trim_end_matches('\0').split('|') {
        let part = raw_part.trim();
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let kl = k.trim();
        let vt = v.trim();
        if kl.eq_ignore_ascii_case("name") {
            has_name = vt.eq_ignore_ascii_case(expected_name);
        } else if kl.eq_ignore_ascii_case("action") {
            has_allow = vt.eq_ignore_ascii_case("allow");
        } else if kl.eq_ignore_ascii_case("active") {
            has_active = vt.eq_ignore_ascii_case("true");
        } else if kl.eq_ignore_ascii_case("dir") {
            has_dir_in = vt.eq_ignore_ascii_case("in");
        } else if kl.eq_ignore_ascii_case("protocol")
            && let Some(exp) = expected_proto
        {
            has_proto = vt.eq_ignore_ascii_case(exp);
        } else if kl.eq_ignore_ascii_case("app") {
            let trimmed = vt.trim_end_matches('\0').trim();
            if !trimmed.is_empty() {
                rule_app_lower = Some(trimmed.to_ascii_lowercase());
            }
        }
    }

    if !has_name || !has_allow || !has_active || !has_dir_in || !has_proto {
        return false;
    }
    match (exe_lower, rule_app_lower.as_deref()) {
        (Some(target_exe), Some(rule_app)) => rule_app == target_exe,
        _ => true,
    }
}

fn query_firewall_rule_in_registry() -> bool {
    const HKEY_LOCAL_MACHINE: *mut c_void = 0x8000_0002usize as *mut c_void;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_MORE_DATA: i32 = 234;
    const ERROR_NO_MORE_ITEMS: i32 = 259;
    const REG_SZ: u32 = 1;

    let exe_lower = current_windows_exe_clean().map(|s| s.to_ascii_lowercase());
    let subkey = wide_z(
        r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules",
    );
    unsafe {
        let mut hkey: *mut c_void = ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let mut name_buf = vec![0u16; 260];
        let mut data_buf = vec![0u16; 2048];
        let mut found_tcp = false;
        let mut found_udp = false;
        for idx in 0..16_384u32 {
            let mut name_len = name_buf.len() as u32;
            let mut reg_type: u32 = 0;
            let mut cb_data = (data_buf.len() * 2) as u32;
            let mut st = RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                ptr::null_mut(),
                &mut reg_type,
                data_buf.as_mut_ptr() as *mut u8,
                &mut cb_data,
            );
            if st == ERROR_MORE_DATA && cb_data > 0 && cb_data <= 65_536 {
                let needed_u16 = (cb_data as usize).div_ceil(2) + 2;
                data_buf.resize(needed_u16, 0);
                name_len = name_buf.len() as u32;
                cb_data = (data_buf.len() * 2) as u32;
                st = RegEnumValueW(
                    hkey,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    ptr::null_mut(),
                    &mut reg_type,
                    data_buf.as_mut_ptr() as *mut u8,
                    &mut cb_data,
                );
            }
            if st == ERROR_NO_MORE_ITEMS {
                break;
            }
            if st == ERROR_SUCCESS && reg_type == REG_SZ && cb_data > 4 {
                let u16_len = (cb_data as usize / 2).min(data_buf.len());
                let raw_s = String::from_utf16_lossy(&data_buf[..u16_len]);
                let s = raw_s.trim_end_matches('\0');
                if firewall_rule_matches_exe(s, "Name=KuKuRemote-In-TCP", exe_lower.as_deref()) {
                    found_tcp = true;
                } else if firewall_rule_matches_exe(
                    s,
                    "Name=KuKuRemote-In-UDP",
                    exe_lower.as_deref(),
                ) {
                    found_udp = true;
                }
                if found_tcp && found_udp {
                    break;
                }
            }
        }
        let _ = RegCloseKey(hkey);
        found_tcp && found_udp
    }
}

static WIN_FIREWALL_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(bool, std::time::Instant)>>,
> = std::sync::OnceLock::new();
static WIN_FIREWALL_AUTO_APPLIED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn check_firewall_ready(force: bool) -> bool {
    let lock = WIN_FIREWALL_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if !force
        && let Ok(g) = lock.lock()
        && let Some((val, ts)) = *g
    {
        let ttl = if val {
            std::time::Duration::from_secs(300)
        } else {
            std::time::Duration::from_secs(60)
        };
        if ts.elapsed() < ttl {
            return val;
        }
    }
    let val = query_firewall_rule_in_registry();
    if let Ok(mut g) = lock.lock() {
        *g = Some((val, std::time::Instant::now()));
    }
    val
}

pub fn apply_firewall_rules_elevated_direct(exe: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    for (name, proto) in [("KuKuRemote-In-TCP", "TCP"), ("KuKuRemote-In-UDP", "UDP")] {
        let _ = std::process::Command::new("netsh")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &format!("name={name}"),
            ])
            .output();
        let _ = std::process::Command::new("netsh")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={name}"),
                "dir=in",
                "action=allow",
                &format!("program={exe}"),
                "enable=yes",
                "profile=any",
                &format!("protocol={proto}"),
            ])
            .output();
    }
    let _ = check_firewall_ready(true);
}

pub fn ensure_windows_firewall_rules_if_elevated() {
    if !is_process_elevated_win32() || check_firewall_ready(false) {
        return;
    }
    if let Some(exe) = current_windows_exe_clean() {
        apply_firewall_rules_elevated_direct(&exe);
    }
}

fn shell_execute_w(
    verb: Option<&str>,
    file: &str,
    params: Option<&str>,
    show_cmd: i32,
) -> isize {
    let verb_w = verb.map(wide_z);
    let file_w = wide_z(file);
    let params_w = params.map(wide_z);
    unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
            file_w.as_ptr(),
            params_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
            ptr::null(),
            show_cmd,
        )
    }
}

/// Fast `(screen_capture_granted, input_control_granted)` check without VDD disk/registry/display
/// enumeration or firewall registry scans.
pub fn core_capture_input_permissions() -> (bool, bool) {
    let elevated = is_process_elevated_win32();
    let svc_ready = crate::win_service::is_windows_service_privilege_bridge_ready();
    let secure_with_svc = (elevated || svc_ready)
        && !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
        && is_secure_desktop_active_cached()
        && crate::win_service::get_windows_prelogin_status().service_running;
    if secure_with_svc {
        (true, true)
    } else {
        (probe_screen_capture_win32(false), probe_input_desktop_win32())
    }
}

pub fn permission_status() -> DesktopPermissionStatus {
    let elevated = is_process_elevated_win32();
    let service_bridge_ready = crate::win_service::is_windows_service_privilege_bridge_ready();
    let fw_ready = check_firewall_ready(false);
    if elevated
        && !fw_ready
        && !WIN_FIREWALL_AUTO_APPLIED.swap(true, std::sync::atomic::Ordering::Relaxed)
        && let Some(exe) = current_windows_exe_clean()
    {
        std::thread::Builder::new()
            .name("kuku-win-fw-apply".into())
            .spawn(move || {
                apply_firewall_rules_elevated_direct(&exe);
                if !check_firewall_ready(false) {
                    WIN_FIREWALL_AUTO_APPLIED.store(false, std::sync::atomic::Ordering::Relaxed);
                }
            })
            .ok();
    } else if !elevated
        && service_bridge_ready
        && !fw_ready
        && !WIN_FIREWALL_AUTO_APPLIED.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        std::thread::Builder::new()
            .name("kuku-win-fw-svc-apply".into())
            .spawn(|| {
                let _ = crate::win_service::request_ensure_firewall_rules_via_service();
                if !check_firewall_ready(true) {
                    WIN_FIREWALL_AUTO_APPLIED.store(false, std::sync::atomic::Ordering::Relaxed);
                }
            })
            .ok();
    }
    let (screen_capture_granted, input_control_granted) = core_capture_input_permissions();
    DesktopPermissionStatus {
        supported: true,
        platform: "windows".into(),
        screen_capture_granted,
        input_control_granted,
        is_elevated: elevated,
        service_bridge_ready,
        firewall_ready: fw_ready,
        virtual_display_ready: has_windows_virtual_display_driver(),
        session_type: None,
        permission_hint: None,
        capture_backend: None,
        input_backend: None,
        wayland_restore_token_saved: None,
        portal_session_active: None,
        macos_bundle_path: None,
        macos_app_translocated: false,
        macos_outside_applications: false,
    }
}

pub fn request_permission(kind: &str) -> bool {
    match kind {
        "screen" | "capture" => {
            if probe_screen_capture_win32(true) {
                return true;
            }
            let _ = shell_execute_w(Some("open"), "ms-settings:display", None, 1);
            probe_screen_capture_win32(true)
        }
        "accessibility" | "input" => {
            if probe_input_desktop_win32() {
                return true;
            }
            let _ = shell_execute_w(Some("open"), "ms-settings:easeofaccess", None, 1);
            probe_input_desktop_win32()
        }
        "firewall" => {
            let Some(exe) = current_windows_exe_clean() else {
                return false;
            };
            if is_process_elevated_win32() {
                apply_firewall_rules_elevated_direct(&exe);
                return check_firewall_ready(true);
            }
            let cmd_line = format!(
                "/c netsh advfirewall firewall delete rule name=\"KuKuRemote-In-TCP\" >nul 2>&1 & netsh advfirewall firewall delete rule name=\"KuKuRemote-In-UDP\" >nul 2>&1 & netsh advfirewall firewall add rule name=\"KuKuRemote-In-TCP\" dir=in action=allow program=\"{exe}\" enable=yes profile=any protocol=TCP & netsh advfirewall firewall add rule name=\"KuKuRemote-In-UDP\" dir=in action=allow program=\"{exe}\" enable=yes profile=any protocol=UDP"
            );
            let ret = shell_execute_w(Some("runas"), "cmd.exe", Some(&cmd_line), 0);
            if ret <= 32 {
                return false;
            }
            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_millis(320));
                if check_firewall_ready(true) {
                    return true;
                }
            }
            check_firewall_ready(true)
        }
        "admin" => {
            if is_process_elevated_win32() {
                return false;
            }
            let Some(exe) = current_windows_exe_clean() else {
                return false;
            };
            let cur_data_dir = WIN_USER_DATA_DIR
                .get()
                .cloned()
                .unwrap_or_else(kuku_remote::portable::resolve_remote_data_dir);
            let args = crate::desktop_host::build_windows_relaunch_elevated_args(
                Some(&cur_data_dir),
                kuku_remote::portable::is_portable_mode(),
            );
            restore_all_display_resolutions();
            shell_execute_w(Some("runas"), &exe, Some(&args), 1) > 32
        }
        "vdd" | "virtual_display" => {
            invalidate_windows_vdd_cache();
            if has_windows_virtual_display_driver() && run_windows_idd_toggle(true) {
                invalidate_windows_vdd_cache();
                return true;
            }
            if crate::win_vdd::ensure_windows_vdd_provisioned_and_active(1920, 1080, 60, 0).is_ok()
            {
                invalidate_windows_vdd_cache();
                return true;
            }
            if let Some(inf) = find_windows_idd_inf() {
                if is_process_elevated_win32() {
                    let ok = run_windows_idd_toggle(true);
                    invalidate_windows_vdd_cache();
                    return ok;
                }
                let cmd = format!("/c pnputil /add-driver \"{}\" /install", inf.to_string_lossy());
                let launched = shell_execute_w(Some("runas"), "cmd.exe", Some(&cmd), 0) > 32;
                invalidate_windows_vdd_cache();
                return launched;
            }
            invalidate_windows_vdd_cache();
            has_windows_virtual_display_driver()
        }
        _ => false,
    }
}

fn is_sampled_rgba_all_black(rgba: &[u8]) -> bool {
    let px_count = rgba.len() / 4;
    if px_count == 0 {
        return true;
    }
    let step = (px_count / 64).max(1);
    let mut i = 0usize;
    while i < px_count {
        let off = i * 4;
        if rgba[off] != 0 || rgba[off + 1] != 0 || rgba[off + 2] != 0 {
            return false;
        }
        i += step;
    }
    true
}

const WIN_CAPTURE_IDLE_TIMEOUT_MS: u64 = 15_000;
const WIN_CAPTURE_IDLE_TIMEOUT_CONNECTED_MS: u64 = 35_000;

#[inline]
fn win_capture_idle_timeout_ms() -> u64 {
    if WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Relaxed) {
        WIN_CAPTURE_IDLE_TIMEOUT_CONNECTED_MS
    } else {
        WIN_CAPTURE_IDLE_TIMEOUT_MS
    }
}

struct WinCapturedFrame {
    width: u32,
    height: u32,
    seq: u32,
    rgba: Option<std::sync::Arc<Vec<u8>>>,
    gpu_tex: Option<kuku_remote::win_enc::SharedD3d11BgraTexture>,
}

fn recycle_captured_frame(frame: WinCapturedFrame) {
    if let Some(arc) = frame.rgba {
        recycle_rgba_arc(arc);
    }
    // Dropping `frame.gpu_tex` automatically returns the `ID3D11Texture2D` to the 3-slot pool.
}

fn materialize_gpu_frame_rgba(
    gpu_tex: &kuku_remote::win_enc::SharedD3d11BgraTexture,
) -> Option<std::sync::Arc<Vec<u8>>> {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_STAGING, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    let tex = gpu_tex.texture();
    let w = gpu_tex.width();
    let h = gpu_tex.height();
    if w < 16 || h < 16 {
        return None;
    }
    unsafe {
        let dev = tex.GetDevice().ok()?;
        let ctx = dev.GetImmediateContext().ok()?;
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging_opt: Option<ID3D11Texture2D> = None;
        dev.CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
            .ok()?;
        let staging = staging_opt?;
        ctx.CopyResource(&staging, tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .ok()?;
        let _map_guard = D3d11StagingMapGuard {
            context: &ctx,
            texture: &staging,
            subresource: 0,
        };
        let raw_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Relaxed);
        let max_h = compute_win_capture_max_h(w, h, raw_max_h);
        let (_, _, rgba) = read_d3d11_mapped_to_rgba(
            mapped.pData as *const u8,
            mapped.RowPitch as usize,
            w,
            h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            max_h,
            WinHdrTonemapParams::sdr_default(),
        )?;
        Some(std::sync::Arc::new(rgba))
    }
}

// Thumbnail reads must never shorten a concurrent stream's lifetime or
// promote a one-shot desktop-all request to a long-running stream.
#[derive(Default)]
struct CapturePolls {
    stream: std::sync::atomic::AtomicU64,
    preview: std::sync::atomic::AtomicU64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureUse {
    Stream,
    Preview,
}

impl CapturePolls {
    // Longer than the first-frame wait (320 ms) plus a retry interval.
    // Every retry renews this independently of the live stream.
    const PREVIEW_MS: u64 = 750;

    fn active(&self, now: u64) -> Option<CaptureUse> {
        let stream = self.stream.load(Ordering::Acquire);
        if stream != 0 && now.saturating_sub(stream) <= win_capture_idle_timeout_ms() {
            return Some(CaptureUse::Stream);
        }
        let preview = self.preview.load(Ordering::Acquire);
        (preview != 0 && now.saturating_sub(preview) <= Self::PREVIEW_MS)
            .then_some(CaptureUse::Preview)
    }

    fn touch(&self, now: u64, usage: CaptureUse) {
        let counter = match usage {
            CaptureUse::Stream => &self.stream,
            CaptureUse::Preview => &self.preview,
        };
        counter.fetch_max(now, Ordering::AcqRel);
    }

    // Global keyframes and input on a different screen are not reader polls.
    fn stream_active(&self, now: u64) -> bool {
        self.active(now) == Some(CaptureUse::Stream)
    }

    fn clear(&self) {
        self.preview.store(0, Ordering::Release);
        self.stream.store(0, Ordering::Release);
    }
}

struct WinMonitorVblankSlot {
    monitor: std::sync::RwLock<DesktopMonitorInfo>,
    latest: std::sync::Mutex<Option<WinCapturedFrame>>,
    ready_cv: std::sync::Condvar,
    latest_seq: AtomicU32,
    last_gpu_move_hint: std::sync::atomic::AtomicU64,
    last_capture_tenths_ms: std::sync::atomic::AtomicU16,
    polls: CapturePolls,
    last_cpu_rgba_poll_ms: std::sync::atomic::AtomicU64,
    gpu_direct_dev_ptr: std::sync::atomic::AtomicUsize,
    wake_pair: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    worker_started: std::sync::atomic::AtomicBool,
}

static WIN_VBLANK_SLOTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<WinMonitorVblankSlot>>>,
> = std::sync::OnceLock::new();

fn win_monotonic_us() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

fn lookup_win_vblank_slot(monitor_id: &str) -> Option<std::sync::Arc<WinMonitorVblankSlot>> {
    WIN_VBLANK_SLOTS
        .get()?
        .lock()
        .ok()?
        .get(monitor_id)
        .cloned()
}

fn wake_all_win_vblank_workers(notify: bool) {
    if let Some(map_lk) = WIN_VBLANK_SLOTS.get()
        && let Ok(map) = map_lk.lock()
    {
        for slot in map.values() {
            if let Ok(mut ready) = slot.wake_pair.0.lock() {
                *ready = true;
                if notify {
                    slot.wake_pair.1.notify_all();
                }
            }
        }
    }
}

fn any_win_vblank_slot_active(now_ms: u64) -> bool {
    if let Some(map_lk) = WIN_VBLANK_SLOTS.get()
        && let Ok(map) = map_lk.lock()
    {
        return map.values().any(|s| s.polls.active(now_ms).is_some());
    }
    false
}

enum WinStepResult {
    Frame {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        capture_tenths_ms: u16,
    },
    GpuFrame {
        width: u32,
        height: u32,
        gpu_tex: kuku_remote::win_enc::SharedD3d11BgraTexture,
        capture_tenths_ms: u16,
    },
    TopologyChanged,
    Unchanged {
        blocked_in_dxgi: bool,
    },
}

struct WinThreadLocalCaptureEngine {
    dxgi: WinDxgiState,
    wgc: WinWgcState,
    gdi: WinGdiCaptureCache,
    last_logged_tier: u8,
    observed_reset_epoch: u64,
    observed_cursor_epoch: u32,
    observed_keyframe_epoch: u32,
    observed_max_height: u32,
    was_secure_desktop: bool,
    uac_frame_delivered: bool,
    post_desktop_switch_until: Option<std::time::Instant>,
    last_gpu_move_delta: Option<(i16, i16)>,
}

impl WinThreadLocalCaptureEngine {
    fn release_all(&mut self) {
        self.dxgi.duplicator = None;
        self.dxgi.created_at = None;
        self.dxgi.last_init_fail = None;
        self.dxgi.last_transient_log_ms = 0;
        self.dxgi.loss_streak = 0;
        self.dxgi.loss_monitor_id.clear();
        self.dxgi.prefer_wgc_monitor_id = None;
        self.dxgi.last_frame_ms = 0;
        self.dxgi.last_stall_probe_ms = 0;
        self.dxgi.silent_stall_streak = 0;
        self.dxgi.rebind_pending_log = false;
        self.dxgi.pending_post_stall_seed = false;
        self.wgc.capturer = None;
        self.wgc.last_init_fail = None;
        self.wgc.stalled_monitor = None;
        self.last_logged_tier = 0;
        self.uac_frame_delivered = false;
        self.gdi.release_resources();
    }

    fn is_in_desktop_switch_grace(&self) -> bool {
        self.post_desktop_switch_until
            .is_some_and(|dl| std::time::Instant::now() < dl)
    }

    fn is_wgc_stalled_for(&self, monitor_id: &str) -> bool {
        self.wgc
            .stalled_monitor
            .as_ref()
            .is_some_and(|(id, ts)| {
                id == monitor_id && ts.elapsed() < std::time::Duration::from_secs(120)
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn try_dxgi(
        &mut self,
        monitor: &DesktopMonitorInfo,
        allow_cross_adapter_idd: bool,
        want_cursor: bool,
        wait_ms: u32,
        force_seed: bool,
        gpu_direct_dev_ptr: usize,
        need_cpu_rgba: bool,
    ) -> (DxgiCaptureOutcome, DxgiLossReason, u16, bool) {
        if !allow_cross_adapter_idd
            && (monitor.is_virtual
                || self.dxgi.prefer_wgc_monitor_id.as_deref() == Some(monitor.id.as_str()))
        {
            self.dxgi.duplicator = None;
            return (DxgiCaptureOutcome::FallbackGdi, DxgiLossReason::None, 0, false);
        }
        let needs_init = match self.dxgi.duplicator.as_ref() {
            Some(d) => !d.matches_monitor(monitor),
            None => true,
        };
        if needs_init {
            let in_switch_grace = self.is_in_desktop_switch_grace();
            let fail_backoff = if in_switch_grace {
                std::time::Duration::from_millis(35)
            } else {
                dxgi_transient_fail_backoff(self.dxgi.loss_streak)
            };
            if self
                .dxgi
                .last_init_fail
                .is_some_and(|t| t.elapsed() < fail_backoff)
            {
                return (DxgiCaptureOutcome::FallbackGdi, DxgiLossReason::None, 0, false);
            }
            self.dxgi.duplicator =
                WinDxgiDuplicator::try_create(monitor, allow_cross_adapter_idd, false);
            if self.dxgi.duplicator.is_none() {
                self.dxgi.created_at = None;
                let switched_to_secure =
                    !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) && is_secure_desktop_active();
                if switched_to_secure {
                    self.dxgi.last_init_fail = None;
                    return (
                        DxgiCaptureOutcome::FallbackGdi,
                        DxgiLossReason::DesktopSwitched,
                        0,
                        false,
                    );
                }
                self.dxgi.last_init_fail = Some(std::time::Instant::now());
                if !allow_cross_adapter_idd && !in_switch_grace {
                    self.dxgi.prefer_wgc_monitor_id = Some(monitor.id.clone());
                }
                return (DxgiCaptureOutcome::FallbackGdi, DxgiLossReason::None, 0, false);
            }
            self.dxgi.created_at = Some(std::time::Instant::now());
            self.dxgi.last_init_fail = None;
            self.dxgi.last_frame_ms = win_monotonic_ms();
            self.dxgi.last_stall_probe_ms = 0;
            self.gdi.has_hash = false;
        }
        let Some(ref mut dup) = self.dxgi.duplicator else {
            return (DxgiCaptureOutcome::FallbackGdi, DxgiLossReason::None, 0, false);
        };
        sync_host_guard_for_hw_capture();
        let had_emitted = dup.emitted_initial && !force_seed;
        let (outcome, loss, tenths) = dup.capture_rgba(
            monitor,
            want_cursor,
            wait_ms,
            force_seed,
            gpu_direct_dev_ptr,
            need_cpu_rgba,
            &mut self.last_logged_tier,
        );
        match loss {
            DxgiLossReason::None => {
                if matches!(
                    outcome,
                    DxgiCaptureOutcome::Frame(..) | DxgiCaptureOutcome::GpuFrame(..)
                ) {
                    let (fw, fh) = match &outcome {
                        DxgiCaptureOutcome::Frame(w, h, _)
                        | DxgiCaptureOutcome::GpuFrame(w, h, _) => (*w, *h),
                        _ => (0, 0),
                    };
                    self.dxgi.last_frame_ms = win_monotonic_ms();
                    self.dxgi.silent_stall_streak = 0;
                    if self.dxgi.loss_streak > 0
                        && self
                            .dxgi
                            .created_at
                            .is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(10))
                    {
                        self.dxgi.loss_streak = 0;
                    }
                    self.gdi.has_hash = false;
                    if self.dxgi.rebind_pending_log {
                        self.dxgi.rebind_pending_log = false;
                        if let Some(ref d) = self.dxgi.duplicator {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Info,
                                "video.capture",
                                &format!(
                                    "windows DXGI rebind complete monitor={} adapter=\"{}\" src={}x{} out={fw}x{fh} pitch={} fmt={}",
                                    monitor.id,
                                    d.adapter_name,
                                    d.staging_w,
                                    d.staging_h,
                                    d.last_row_pitch,
                                    d.last_fmt_raw
                                ),
                            );
                        }
                    }
                }
                let blocked = had_emitted && matches!(outcome, DxgiCaptureOutcome::Unchanged);
                (outcome, DxgiLossReason::None, tenths, blocked)
            }
            DxgiLossReason::ModeOrTopologyChanged => {
                // Resolution/DPI/hotplug mode switch: 0ms backoff & never penalize `loss_streak`!
                self.dxgi.duplicator = None;
                self.dxgi.last_init_fail = None;
                (outcome, DxgiLossReason::ModeOrTopologyChanged, 0, false)
            }
            DxgiLossReason::DesktopSwitched => {
                // UAC / Lock-Screen desktop switch: tear down cleanly with 0 penalty so DXGI
                // recovers in <16ms the instant Windows returns to `WinSta0\Default`!
                self.dxgi.duplicator = None;
                self.dxgi.last_init_fail = None;
                (outcome, DxgiLossReason::DesktopSwitched, 0, false)
            }
            DxgiLossReason::TransientError => {
                let transient_hr = self
                    .dxgi
                    .duplicator
                    .as_ref()
                    .map(|d| d.last_acquire_hr)
                    .unwrap_or(0);
                self.dxgi.duplicator = None;
                self.dxgi.created_at = None;
                let in_switch_grace = self.is_in_desktop_switch_grace();
                self.dxgi.last_init_fail = Some(std::time::Instant::now());
                if !in_switch_grace {
                    if self.dxgi.loss_monitor_id == monitor.id {
                        self.dxgi.loss_streak = self.dxgi.loss_streak.saturating_add(1);
                    } else {
                        self.dxgi.loss_monitor_id = monitor.id.clone();
                        self.dxgi.loss_streak = 1;
                    }
                    if !allow_cross_adapter_idd && self.dxgi.loss_streak >= 2 {
                        self.dxgi.prefer_wgc_monitor_id = Some(monitor.id.clone());
                    }
                    // If WGC previously stalled (120s cooldown) but DXGI is also repeatedly losing
                    // access on this display (e.g. GTX 1650 transient DXGI_ERROR_ACCESS_LOST),
                    // release the WGC cooldown early (>=20s) so WGC gets a fresh retry instead of
                    // thrashing DXGI <-> GDI for two full minutes.
                    if self.dxgi.loss_streak >= 3
                        && self.wgc.stalled_monitor.as_ref().is_some_and(|(id, ts)| {
                            id == &monitor.id && ts.elapsed() >= std::time::Duration::from_secs(20)
                        })
                    {
                        self.wgc.stalled_monitor = None;
                    }
                    let now_ms = win_monotonic_ms();
                    if self.dxgi.last_transient_log_ms == 0
                        || now_ms.saturating_sub(self.dxgi.last_transient_log_ms) >= 10_000
                    {
                        self.dxgi.last_transient_log_ms = now_ms;
                        let next_backoff_s =
                            dxgi_transient_fail_backoff(self.dxgi.loss_streak).as_secs();
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "video.capture",
                            &format!(
                                "windows DXGI transient loss on {} hr=0x{:08X} streak={} next_backoff={}s allow_cross={allow_cross_adapter_idd}",
                                monitor.id, transient_hr as u32, self.dxgi.loss_streak, next_backoff_s
                            ),
                        );
                    }
                }
                (outcome, DxgiLossReason::TransientError, 0, false)
            }
        }
    }

    fn try_wgc(
        &mut self,
        monitor: &DesktopMonitorInfo,
        want_cursor: bool,
        wake_pair: &std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
        gpu_direct_dev_ptr: usize,
        need_cpu_rgba: bool,
    ) -> DxgiCaptureOutcome {
        if self.is_wgc_stalled_for(&monitor.id) {
            return DxgiCaptureOutcome::FallbackGdi;
        }
        let needs_init = match self.wgc.capturer.as_ref() {
            Some(c) => !c.matches_monitor(monitor),
            None => true,
        };
        if needs_init {
            if self
                .wgc
                .last_init_fail
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(5))
            {
                return DxgiCaptureOutcome::FallbackGdi;
            }
            self.wgc.capturer =
                WinWgcCapturer::try_create(monitor, want_cursor, std::sync::Arc::clone(wake_pair));
            if self.wgc.capturer.is_none() {
                self.wgc.last_init_fail = Some(std::time::Instant::now());
                return DxgiCaptureOutcome::FallbackGdi;
            }
            self.wgc.last_init_fail = None;
        }
        let wgc_res = {
            let Some(ref mut cap) = self.wgc.capturer else {
                return DxgiCaptureOutcome::FallbackGdi;
            };
            sync_host_guard_for_hw_capture();
            cap.capture_rgba(
                want_cursor,
                gpu_direct_dev_ptr,
                need_cpu_rgba,
                &mut self.last_logged_tier,
            )
        };
        match wgc_res {
            WgcCaptureResult::Outcome(out) => out,
            WgcCaptureResult::SuspectedStall => {
                if let Some((width, height, rgba, _dirty_tile_mask)) =
                    self.capture_gdi_rgba_seed_or_diff(monitor, want_cursor, false)
                {
                    self.wgc.capturer = None;
                    self.wgc.stalled_monitor =
                        Some((monitor.id.clone(), std::time::Instant::now()));
                    if self.dxgi.prefer_wgc_monitor_id.as_deref() == Some(monitor.id.as_str()) {
                        self.dxgi.prefer_wgc_monitor_id = None;
                        self.dxgi.loss_streak = 0;
                    }
                    WIN_CAPTURE_REBIND_EPOCH.fetch_add(1, Ordering::AcqRel);
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "video.capture",
                        &format!("windows WGC stalled on {} (GDI diff confirmed); switching to DXGI", monitor.id),
                    );
                    return DxgiCaptureOutcome::Frame(width, height, rgba);
                }
                if let Some(ref mut cap) = self.wgc.capturer {
                    cap.first_unanswered_input_ms = 0;
                }
                DxgiCaptureOutcome::Unchanged
            }
            WgcCaptureResult::CursorHideFallback => {
                if let Some((width, height, rgba, _tenths)) =
                    self.capture_gdi_rgba_seed_or_diff(monitor, want_cursor, true)
                {
                    return DxgiCaptureOutcome::Frame(width, height, rgba);
                }
                DxgiCaptureOutcome::FallbackGdi
            }
            WgcCaptureResult::InitWedged => {
                self.wgc.capturer = None;
                self.wgc.stalled_monitor =
                    Some((monitor.id.clone(), std::time::Instant::now()));
                if self.dxgi.prefer_wgc_monitor_id.as_deref() == Some(monitor.id.as_str()) {
                    self.dxgi.prefer_wgc_monitor_id = None;
                    self.dxgi.loss_streak = 0;
                }
                WIN_CAPTURE_REBIND_EPOCH.fetch_add(1, Ordering::AcqRel);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "video.capture",
                    &format!("windows WGC init wedged on {}; switching to DXGI", monitor.id),
                );
                DxgiCaptureOutcome::FallbackGdi
            }
        }
    }

    fn capture_gdi_rgba_seed_or_diff(
        &mut self,
        monitor: &DesktopMonitorInfo,
        want_cursor: bool,
        force_emit: bool,
    ) -> Option<(u32, u32, Vec<u8>, u16)> {
        let t_gdi = std::time::Instant::now();
        let w = monitor.width.clamp(320, 7680) as i32;
        let h = monitor.height.clamp(240, 4320) as i32;
        let hw_capture_active = self.dxgi.duplicator.is_some() || self.wgc.capturer.is_some();
        let ghwnd_raw = HOST_GUARD_HWND.load(Ordering::Acquire);
        let guard_excluded = ghwnd_raw != 0 && HOST_GUARD_EXCLUDED.load(Ordering::Acquire);
        unsafe {
            const WDA_NONE: u32 = 0x0000_0000;
            const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
            let screen_dc = GetDC(ptr::null_mut());
            if screen_dc.is_null() {
                return None;
            }
            if !self.gdi.ensure_surface(screen_dc, w, h) {
                ReleaseDC(ptr::null_mut(), screen_dc);
                return None;
            }
            let ghwnd = ghwnd_raw as *mut c_void;
            let temp_unmasked_guard = if force_emit
                && guard_excluded
                && windows_build_number() >= 19041
                && IsWindow(ghwnd) != 0
                && IsWindowVisible(ghwnd) != 0
            {
                SetWindowDisplayAffinity(ghwnd, WDA_NONE) != 0
            } else {
                false
            };
            let _ = CAPTUREBLT;
            let blt_ok = BitBlt(
                self.gdi.mem_dc,
                0,
                0,
                w,
                h,
                screen_dc,
                monitor.origin_x,
                monitor.origin_y,
                SRCCOPY,
            );
            if temp_unmasked_guard {
                let _ = SetWindowDisplayAffinity(ghwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            ReleaseDC(ptr::null_mut(), screen_dc);
            if blt_ok == 0 {
                return None;
            }
            if self.dxgi.duplicator.is_none() {
                LAST_CAPTURE_EMBEDDED_CURSOR.store(false, Ordering::Release);
            }
            let total = (w as usize) * (h as usize) * 4;
            let mut cur_masked_guard_rect: Option<(i32, i32, i32, i32)> = None;
            if !force_emit
                && hw_capture_active
                && guard_excluded
                && IsWindow(ghwnd) != 0
                && IsWindowVisible(ghwnd) != 0
            {
                let mut gr: RECT = zeroed();
                if GetWindowRect(ghwnd, &mut gr) != 0 {
                    // Mask `GetWindowRect ± 28px` to cover DWM drop-shadow alpha fringes around
                    // `.shadow(true)` `host-guard-banner` so shadow pixels over wallpaper never
                    // create a false GDI-vs-DXGI silent-stall diff.
                    let x0 = (gr.left.saturating_sub(28) - monitor.origin_x).clamp(0, w);
                    let y0 = (gr.top.saturating_sub(28) - monitor.origin_y).clamp(0, h);
                    let x1 = (gr.right.saturating_add(28) - monitor.origin_x).clamp(0, w);
                    let y1 = (gr.bottom.saturating_add(28) - monitor.origin_y).clamp(0, h);
                    if x1 > x0 && y1 > y0 {
                        let raw_mut =
                            std::slice::from_raw_parts_mut(self.gdi.bits as *mut u8, total);
                        let row_stride = (w as usize) * 4;
                        let col_start = (x0 as usize) * 4;
                        let col_end = (x1 as usize) * 4;
                        for row in (y0 as usize)..(y1 as usize) {
                            let base = row * row_stride;
                            raw_mut[base + col_start..base + col_end].fill(0);
                        }
                        cur_masked_guard_rect = Some((x0, y0, x1, y1));
                    }
                }
            }
            let hash = {
                let raw_bgra = std::slice::from_raw_parts(self.gdi.bits as *const u8, total);
                super::fast_hash_frame_u64(raw_bgra)
            };
            if !force_emit {
                if hw_capture_active
                    && guard_excluded
                    && self.gdi.last_guard_rect != cur_masked_guard_rect
                {
                    self.gdi.last_guard_rect = cur_masked_guard_rect;
                    self.gdi.last_hash = hash;
                    self.gdi.has_hash = true;
                    return None;
                }
                if !self.gdi.has_hash {
                    self.gdi.last_guard_rect = cur_masked_guard_rect;
                    self.gdi.last_hash = hash;
                    self.gdi.has_hash = true;
                    return None;
                }
                if self.gdi.last_hash == hash {
                    return None;
                }
            }
            self.gdi.last_guard_rect = cur_masked_guard_rect;
            self.gdi.last_hash = hash;
            self.gdi.has_hash = true;
            if want_cursor {
                draw_cursor_on_hdc(self.gdi.mem_dc, monitor.origin_x, monitor.origin_y, w, h);
            }
            let src = std::slice::from_raw_parts(self.gdi.bits as *const u8, total);
            let raw_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Relaxed);
            let max_h = compute_win_capture_max_h(w as u32, h as u32, raw_max_h);
            let (out_w, out_h, rgba) = if let Some(scaled) = read_d3d11_mapped_to_rgba(
                self.gdi.bits as *const u8,
                (w as usize) * 4,
                w as u32,
                h as u32,
                windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                max_h,
                WinHdrTonemapParams::sdr_default(),
            ) {
                scaled
            } else {
                let mut buf = take_pooled_rgba_vec(total);
                super::bgra_to_rgba_u32(src, &mut buf);
                (w as u32, h as u32, buf)
            };
            if self.dxgi.duplicator.is_none() && !force_emit {
                log_win_capture_tier_once(
                    &mut self.last_logged_tier,
                    3,
                    &format!(
                        "windows vblank capture active tier=GDI monitor={} out={out_w}x{out_h}",
                        monitor.id
                    ),
                );
            }
            let tenths = (t_gdi.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
            Some((out_w, out_h, rgba, tenths))
        }
    }

    fn capture_via_uac_bridge(
        monitor: &DesktopMonitorInfo,
        want_cursor: bool,
        force_full: bool,
    ) -> WinStepResult {
        LAST_CAPTURE_EMBEDDED_CURSOR.store(want_cursor, Ordering::Release);
        let t_uac = std::time::Instant::now();
        match crate::win_service::uac_bridge_capture_monitor(monitor, want_cursor, force_full) {
            Some(UacHelperCaptureOutcome::Frame(w, h, rgba)) => {
                let tenths = (t_uac.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
                WinStepResult::Frame {
                    width: w,
                    height: h,
                    rgba,
                    capture_tenths_ms: tenths,
                }
            }
            Some(UacHelperCaptureOutcome::Unchanged) => WinStepResult::Unchanged {
                blocked_in_dxgi: false,
            },
            _ => {
                crate::win_service::nudge_ensure_uac_service_async();
                WinStepResult::Unchanged {
                    blocked_in_dxgi: false,
                }
            }
        }
    }

    fn capture_step(
        &mut self,
        monitor: &DesktopMonitorInfo,
        vblank_wait_ms: u32,
        wake_pair: &std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
        has_live_frame: bool,
        gpu_direct_dev_ptr: usize,
        need_cpu_rgba: bool,
    ) -> WinStepResult {
        let want_cursor = super::is_cursor_capture_enabled();
        self.last_gpu_move_delta = None;
        let is_system_worker = IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed);
        let mut returned_from_secure = false;
        if !is_system_worker {
            if is_current_session_wts_disconnected() {
                self.release_all();
                self.was_secure_desktop = false;
                self.uac_frame_delivered = false;
                handle_win_wts_disconnected_state("capture_step");
                return WinStepResult::Unchanged {
                    blocked_in_dxgi: false,
                };
            }
            let secure_now = is_secure_desktop_active_cached();
            let was_secure = std::mem::replace(&mut self.was_secure_desktop, secure_now);
            if secure_now != was_secure {
                self.release_all();
                self.post_desktop_switch_until =
                    Some(std::time::Instant::now() + std::time::Duration::from_millis(600));
                if let Some(mc) = WIN_MONITOR_CACHE.get()
                    && let Ok(mut g) = mc.lock()
                {
                    *g = None;
                }
                if !secure_now {
                    returned_from_secure = true;
                }
            }
            if secure_now {
                let res = Self::capture_via_uac_bridge(
                    monitor,
                    want_cursor,
                    !self.uac_frame_delivered || !has_live_frame,
                );
                if matches!(res, WinStepResult::Frame { .. }) {
                    self.uac_frame_delivered = true;
                }
                return res;
            }
            self.uac_frame_delivered = false;
        }

        // Dedicated VBlank thread owns zero HWNDs -> `SetThreadDesktop` never hits ERROR_BUSY!
        // Throttle redundant `OpenInputDesktop` kernel handle churn when a live frame is already active.
        thread_local! {
            static TLS_LAST_DESK_SYNC_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        }
        let now_desk_ms = win_monotonic_ms();
        let should_sync_desk = !has_live_frame
            || returned_from_secure
            || TLS_LAST_DESK_SYNC_MS.with(|c| now_desk_ms.saturating_sub(c.get()) >= 120);
        let desktop_switched = if should_sync_desk {
            TLS_LAST_DESK_SYNC_MS.with(|c| c.set(now_desk_ms));
            sync_calling_thread_to_input_desktop().1
        } else {
            false
        };
        if desktop_switched {
            self.release_all();
            WIN_CAPTURE_REBIND_EPOCH.fetch_add(1, Ordering::AcqRel);
            self.post_desktop_switch_until =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(600));
            if let Some(mc) = WIN_MONITOR_CACHE.get()
                && let Ok(mut g) = mc.lock()
            {
                *g = None;
            }
        }

        let post_stall_seed = std::mem::replace(&mut self.dxgi.pending_post_stall_seed, false);
        let force_seed =
            !has_live_frame || returned_from_secure || desktop_switched || post_stall_seed;

        // Deterministic <5ms static-screen seed: whenever `slot.latest` is empty (initial connect,
        // reconnect after `stop_capture()`, or return from UAC/Lock-Screen) and DXGI/WGC has not
        // warmed up yet, emit an immediate GDI DIB frame BEFORE `D3D11CreateDevice` so controllers
        // NEVER wait for GPU wake or screen motion!
        if force_seed
            && self.dxgi.duplicator.is_none()
            && self.wgc.capturer.is_none()
            && let Some((w, h, rgba, tenths)) =
                self.capture_gdi_rgba_seed_or_diff(monitor, want_cursor, true)
        {
            return WinStepResult::Frame {
                width: w,
                height: h,
                rgba,
                capture_tenths_ms: tenths,
            };
        }

        // Tier 1: DXGI Desktop Duplication (`AcquireNextFrame(8..12ms)` kernel VBlank wait)
        let allow_cross_first = is_system_worker || self.is_wgc_stalled_for(&monitor.id);
        let (dxgi_out, dxgi_loss, dxgi_tenths, blocked_in_dxgi) = self.try_dxgi(
            monitor,
            allow_cross_first,
            want_cursor,
            vblank_wait_ms,
            force_seed,
            gpu_direct_dev_ptr,
            need_cpu_rgba,
        );
        if dxgi_loss == DxgiLossReason::ModeOrTopologyChanged {
            return WinStepResult::TopologyChanged;
        }
        if dxgi_loss == DxgiLossReason::DesktopSwitched && !is_system_worker {
            if is_current_session_wts_disconnected() {
                self.release_all();
                self.was_secure_desktop = false;
                self.uac_frame_delivered = false;
                handle_win_wts_disconnected_state("capture_step_dxgi_switched");
                return WinStepResult::Unchanged {
                    blocked_in_dxgi: false,
                };
            }
            self.was_secure_desktop = true;
            self.uac_frame_delivered = false;
            self.post_desktop_switch_until =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(600));
            let res = Self::capture_via_uac_bridge(monitor, want_cursor, true);
            if matches!(res, WinStepResult::Frame { .. }) {
                self.uac_frame_delivered = true;
            }
            return res;
        }
        match dxgi_out {
            DxgiCaptureOutcome::GpuFrame(w, h, gpu_tex) => {
                self.last_gpu_move_delta = self
                    .dxgi
                    .duplicator
                    .as_ref()
                    .and_then(|d| d.last_gpu_move_delta);
                return WinStepResult::GpuFrame {
                    width: w,
                    height: h,
                    gpu_tex,
                    capture_tenths_ms: dxgi_tenths,
                };
            }
            DxgiCaptureOutcome::Frame(w, h, rgba) => {
                self.last_gpu_move_delta = self
                    .dxgi
                    .duplicator
                    .as_ref()
                    .and_then(|d| d.last_gpu_move_delta);
                return WinStepResult::Frame {
                    width: w,
                    height: h,
                    rgba,
                    capture_tenths_ms: dxgi_tenths,
                };
            }
            DxgiCaptureOutcome::Unchanged => {
                if !force_seed {
                    // Self-heal silently wedged DXGI sessions (e.g. after long background DPMS
                    // monitor sleep, Modern Standby, or GPU driver power state transition where
                    // `AcquireNextFrame` returns `DXGI_ERROR_WAIT_TIMEOUT` indefinitely even while
                    // the desktop is actively changing):
                    // - In local-cursor mode (`!want_cursor && !cursor_baked`, `sw_cursor=false`),
                    //   passive `buttons == 0` mouse movement mutates 0 DWM desktop pixels, so use
                    //   `WIN_LAST_VISUAL_INPUT_AT_MS` (matching `WinWgcCapturer`) to avoid false
                    //   360ms/590ms teardown probes during passive cursor hovering!
                    let now_ms = win_monotonic_ms();
                    let cursor_baked = LAST_CAPTURE_EMBEDDED_CURSOR.load(Ordering::Relaxed);
                    let last_input = if want_cursor || cursor_baked {
                        WIN_LAST_INPUT_AT_MS.load(Ordering::Relaxed)
                    } else {
                        WIN_LAST_VISUAL_INPUT_AT_MS.load(Ordering::Relaxed)
                    };
                    let input_recent = last_input > 0 && now_ms.saturating_sub(last_input) <= 2_000;
                    let since_dxgi_frame = now_ms.saturating_sub(self.dxgi.last_frame_ms);
                    let since_probe = now_ms.saturating_sub(self.dxgi.last_stall_probe_ms);
                    let should_probe_gdi = (input_recent
                        && since_dxgi_frame >= 1_200
                        && since_probe >= 500)
                        || (since_dxgi_frame >= 15_000 && since_probe >= 15_000);
                    if should_probe_gdi {
                        self.dxgi.last_stall_probe_ms = now_ms;
                        kuku_proto::record_diag_verbose(
                            "video.capture",
                            &format!(
                                "probing GDI diff for DXGI liveness on {} (idle={}ms input_recent={input_recent} want_cursor={want_cursor} sw_cursor={cursor_baked})",
                                monitor.id, since_dxgi_frame
                            ),
                        );
                        if let Some((out_w, out_h, rgba, tenths)) =
                            self.capture_gdi_rgba_seed_or_diff(monitor, want_cursor, false)
                        {
                            // Non-blocking DXGI TOCTOU re-check: if a frame arrived while BitBlt
                            // ran (or cursor blink settled), emit the DXGI frame cleanly without
                            // tearing down `duplicator` or forcing an IDR rebind storm!
                            if let Some(ref mut dup) = self.dxgi.duplicator
                                && let (
                                    DxgiCaptureOutcome::Frame(dx_w, dx_h, dx_rgba),
                                    DxgiLossReason::None,
                                    recheck_tenths,
                                ) = dup.capture_rgba(
                                    monitor,
                                    want_cursor,
                                    0,
                                    false,
                                    0,
                                    true,
                                    &mut self.last_logged_tier,
                                )
                            {
                                return_pooled_rgba_vec(rgba);
                                self.dxgi.last_frame_ms = win_monotonic_ms();
                                self.dxgi.silent_stall_streak = 0;
                                self.gdi.has_hash = false;
                                record_win_frame_for_screen_off_detector(
                                    monitor.is_virtual,
                                    &dx_rgba,
                                    false,
                                );
                                return WinStepResult::Frame {
                                    width: dx_w,
                                    height: dx_h,
                                    rgba: dx_rgba,
                                    capture_tenths_ms: recheck_tenths,
                                };
                            }
                            let (pre_w, pre_h, pre_pitch, pre_fmt, pre_adapter) =
                                match self.dxgi.duplicator.as_ref() {
                                    Some(d) => (
                                        d.staging_w,
                                        d.staging_h,
                                        d.last_row_pitch,
                                        d.last_fmt_raw,
                                        d.adapter_name.clone(),
                                    ),
                                    None => (0, 0, 0, 0, String::from("none")),
                                };
                            let gdi_stride = (monitor.width.clamp(320, 7680) as usize) * 4;
                            let guard_excl = HOST_GUARD_EXCLUDED.load(Ordering::Acquire);
                            self.dxgi.duplicator = None;
                            self.dxgi.last_init_fail = None;
                            self.dxgi.rebind_pending_log = true;
                            WIN_CAPTURE_REBIND_EPOCH.fetch_add(1, Ordering::AcqRel);
                            if self.dxgi.loss_monitor_id == monitor.id {
                                self.dxgi.silent_stall_streak =
                                    self.dxgi.silent_stall_streak.saturating_add(1);
                            } else {
                                self.dxgi.loss_monitor_id = monitor.id.clone();
                                self.dxgi.silent_stall_streak = 1;
                            }
                            if !allow_cross_first && self.dxgi.silent_stall_streak >= 2 {
                                self.dxgi.prefer_wgc_monitor_id = Some(monitor.id.clone());
                            }
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "video.capture",
                                &format!(
                                    "windows DXGI silent stall on {} (idle={}ms streak={} pre_dxgi={pre_w}x{pre_h} pitch={pre_pitch} fmt={pre_fmt} adapter=\"{pre_adapter}\" gdi_out={out_w}x{out_h} gdi_stride={gdi_stride} guard_excl={guard_excl}); recovered via GDI diff + rebind",
                                    monitor.id, since_dxgi_frame, self.dxgi.silent_stall_streak
                                ),
                            );
                            if guard_excl {
                                // Never stream the GDI probe frame with a zeroed/black `host-guard-banner`
                                // cutout; immediately force-seed a fresh DXGI/WGC hardware capture instead!
                                self.dxgi.pending_post_stall_seed = true;
                                return_pooled_rgba_vec(rgba);
                                if let Ok(mut ready) = wake_pair.0.lock() {
                                    *ready = true;
                                }
                                return WinStepResult::Unchanged {
                                    blocked_in_dxgi: true,
                                };
                            }
                            record_win_frame_for_screen_off_detector(
                                monitor.is_virtual,
                                &rgba,
                                false,
                            );
                            return WinStepResult::Frame {
                                width: out_w,
                                height: out_h,
                                rgba,
                                capture_tenths_ms: tenths,
                            };
                        }
                    }
                    return WinStepResult::Unchanged { blocked_in_dxgi };
                }
            }
            DxgiCaptureOutcome::FallbackGdi => {
                // Only attempt Tier-2 WGC when DXGI itself is unavailable (`self.dxgi.duplicator.is_none()`),
                // NOT when healthy DXGI simply requested a one-shot initial static desktop frame!
                if self.dxgi.duplicator.is_none() {
                    let mut wgc_active = false;
                    if !is_system_worker && monitor.native_id != 0 {
                        let t_wgc = std::time::Instant::now();
                        match self.try_wgc(
                            monitor,
                            want_cursor,
                            wake_pair,
                            gpu_direct_dev_ptr,
                            need_cpu_rgba,
                        ) {
                            DxgiCaptureOutcome::GpuFrame(w, h, gpu_tex) => {
                                let tenths = (t_wgc.elapsed().as_micros() / 100)
                                    .min(u16::MAX as u128)
                                    as u16;
                                return WinStepResult::GpuFrame {
                                    width: w,
                                    height: h,
                                    gpu_tex,
                                    capture_tenths_ms: tenths,
                                };
                            }
                            DxgiCaptureOutcome::Frame(w, h, rgba) => {
                                let tenths = (t_wgc.elapsed().as_micros() / 100)
                                    .min(u16::MAX as u128)
                                    as u16;
                                return WinStepResult::Frame {
                                    width: w,
                                    height: h,
                                    rgba,
                                    capture_tenths_ms: tenths,
                                };
                            }
                            DxgiCaptureOutcome::Unchanged => {
                                wgc_active = true;
                                if !force_seed {
                                    return WinStepResult::Unchanged {
                                        blocked_in_dxgi: false,
                                    };
                                }
                            }
                            DxgiCaptureOutcome::FallbackGdi => {}
                        }
                    }
                    if !wgc_active
                        && !allow_cross_first
                        && self.wgc.capturer.is_none()
                        && (self.wgc.last_init_fail.is_some()
                            || self.wgc.stalled_monitor.is_some())
                    {
                        let (c_out, c_loss, c_tenths, c_blocked) = self.try_dxgi(
                            monitor,
                            true,
                            want_cursor,
                            vblank_wait_ms,
                            force_seed,
                            gpu_direct_dev_ptr,
                            need_cpu_rgba,
                        );
                        if c_loss == DxgiLossReason::ModeOrTopologyChanged {
                            return WinStepResult::TopologyChanged;
                        }
                        if c_loss == DxgiLossReason::DesktopSwitched && !is_system_worker {
                            self.was_secure_desktop = true;
                            self.uac_frame_delivered = false;
                            self.post_desktop_switch_until = Some(
                                std::time::Instant::now() + std::time::Duration::from_millis(600),
                            );
                            let res = Self::capture_via_uac_bridge(monitor, want_cursor, true);
                            if matches!(res, WinStepResult::Frame { .. }) {
                                self.uac_frame_delivered = true;
                            }
                            return res;
                        }
                        match c_out {
                            DxgiCaptureOutcome::GpuFrame(w, h, gpu_tex) => {
                                return WinStepResult::GpuFrame {
                                    width: w,
                                    height: h,
                                    gpu_tex,
                                    capture_tenths_ms: c_tenths,
                                };
                            }
                            DxgiCaptureOutcome::Frame(w, h, rgba) => {
                                return WinStepResult::Frame {
                                    width: w,
                                    height: h,
                                    rgba,
                                    capture_tenths_ms: c_tenths,
                                };
                            }
                            DxgiCaptureOutcome::Unchanged => {
                                if !force_seed {
                                    return WinStepResult::Unchanged {
                                        blocked_in_dxgi: c_blocked,
                                    };
                                }
                            }
                            DxgiCaptureOutcome::FallbackGdi => {}
                        }
                    }
                }
            }
        }

        // Tier 3: Cached GDI DIB `BitBlt(SRCCOPY)` fallback (guarantees immediate static-screen seed
        // whenever `force_seed` is true, and serves Frame 1 on completely idle DXGI screens)
        if self.dxgi.duplicator.is_none() && self.wgc.capturer.is_none() {
            sync_host_guard_for_pure_gdi_capture();
        } else if !force_seed && HOST_GUARD_EXCLUDED.load(Ordering::Acquire) {
            return WinStepResult::Unchanged {
                blocked_in_dxgi: false,
            };
        }
        if let Some((out_w, out_h, rgba, tenths)) =
            self.capture_gdi_rgba_seed_or_diff(monitor, want_cursor, force_seed)
        {
            let dxgi_failed = self.dxgi.duplicator.is_none() && self.dxgi.last_init_fail.is_some();
            record_win_frame_for_screen_off_detector(monitor.is_virtual, &rgba, dxgi_failed);
            WinStepResult::Frame {
                width: out_w,
                height: out_h,
                rgba,
                capture_tenths_ms: tenths,
            }
        } else {
            if !monitor.is_virtual
                && WIN_DISPLAY_POWER_OFF.load(Ordering::Acquire)
                && force_seed
                && self.dxgi.last_init_fail.is_some()
            {
                let streak = WIN_SCREEN_OFF_BLACK_STREAK
                    .fetch_add(1, Ordering::AcqRel)
                    .saturating_add(1);
                if streak >= 2 {
                    spawn_screen_off_virtual_display_takeover_debounced();
                }
            }
            WinStepResult::Unchanged {
                blocked_in_dxgi: false,
            }
        }
    }
}

fn run_win_monitor_vblank_loop(slot: std::sync::Arc<WinMonitorVblankSlot>) {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };

    ensure_win_timer_1ms_once();
    enter_per_monitor_dpi_v2_thread();
    let _com_guard = WinComWorkerGuard::enter_already_counted();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }

    let mut eng = WinThreadLocalCaptureEngine {
        dxgi: WinDxgiState {
            duplicator: None,
            created_at: None,
            last_init_fail: None,
            last_transient_log_ms: 0,
            loss_streak: 0,
            loss_monitor_id: String::new(),
            prefer_wgc_monitor_id: None,
            last_frame_ms: 0,
            last_stall_probe_ms: 0,
            silent_stall_streak: 0,
            rebind_pending_log: false,
            pending_post_stall_seed: false,
        },
        wgc: WinWgcState {
            capturer: None,
            last_init_fail: None,
            stalled_monitor: None,
        },
        gdi: WinGdiCaptureCache::empty(),
        last_logged_tier: 0,
        observed_reset_epoch: WIN_CAPTURE_RESET_EPOCH.load(Ordering::Acquire),
        observed_cursor_epoch: WIN_CURSOR_CONFIG_EPOCH.load(Ordering::Acquire),
        observed_keyframe_epoch: WIN_FORCE_KEYFRAME_EPOCH.load(Ordering::Acquire),
        observed_max_height: WIN_TARGET_MAX_HEIGHT.load(Ordering::Acquire),
        was_secure_desktop: false,
        uac_frame_delivered: false,
        post_desktop_switch_until: None,
        last_gpu_move_delta: None,
    };
    let mut last_emit_us: u64 = 0;

    loop {
        if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
            eng.release_all();
            break;
        }
        // 1. Auto-idle after the last reader expires: release DXGI/D3D11/WGC/GDI handles so Optimus
        //    dGPUs enter D3cold sleep, recycle the held depth-1 buffer, and park at 0.00% CPU!
        let now_ms = win_monotonic_ms();
        if slot.polls.active(now_ms).is_none() {
            eng.release_all();
            let evicted = {
                let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                if slot.polls.active(win_monotonic_ms()).is_none() {
                    slot.latest_seq.store(0, Ordering::Release);
                    g.take()
                } else {
                    None
                }
            };
            if let Some(old) = evicted {
                recycle_captured_frame(old);
            }
            if !any_win_vblank_slot_active(win_monotonic_ms()) {
                trim_rgba_pool_to(1);
                if !WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire) {
                    set_win_high_res_timer_active(false);
                }
            }

            let mut guard = slot.wake_pair.0.lock().unwrap_or_else(|e| e.into_inner());
            while !WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire)
                && slot.polls.active(win_monotonic_ms()).is_none()
            {
                guard = slot.wake_pair.1.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            *guard = false;
            drop(guard);
            if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
                eng.release_all();
                break;
            }
            set_win_high_res_timer_active(true);
            last_emit_us = 0;
            continue;
        }

        // 2. Lock-free reset / cursor-toggle epoch checks
        let mut mon = slot
            .monitor
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone());
        let cur_reset = WIN_CAPTURE_RESET_EPOCH.load(Ordering::Acquire);
        if cur_reset != eng.observed_reset_epoch {
            eng.observed_reset_epoch = cur_reset;
            eng.release_all();
            let mon_id = mon.id.clone();
            if let Some(fresh) = list_monitors().into_iter().find(|m| m.id == mon_id) {
                if let Ok(mut mg) = slot.monitor.write() {
                    *mg = fresh.clone();
                }
                mon = fresh;
            }
            let evicted = {
                let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                slot.latest_seq.store(0, Ordering::Release);
                g.take()
            };
            if let Some(old) = evicted {
                recycle_captured_frame(old);
            }
            last_emit_us = 0;
        }
        let cur_cursor_ep = WIN_CURSOR_CONFIG_EPOCH.load(Ordering::Acquire);
        if cur_cursor_ep != eng.observed_cursor_epoch {
            eng.observed_cursor_epoch = cur_cursor_ep;
            if let Some(ref mut wgc) = eng.wgc.capturer {
                wgc.has_hash = false;
            }
            eng.gdi.has_hash = false;
        }

        let target_fps = WIN_TARGET_CAPTURE_FPS.load(Ordering::Relaxed).clamp(8, 144);
        let mon_hz = mon.refresh_rate.clamp(30, 240);

        let cur_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Acquire);
        let max_h_upgraded = is_win_max_height_upgrade(eng.observed_max_height, cur_max_h);
        eng.observed_max_height = cur_max_h;
        let (exp_w, exp_h) = expected_win_slot_dims(&mon, cur_max_h);

        let (has_live_frame, slot_downscaled) = if slot.latest_seq.load(Ordering::Acquire) > 0 {
            slot.latest
                .lock()
                .map(|g| match g.as_ref() {
                    Some(f) => (true, f.width < exp_w || f.height < exp_h),
                    None => (false, false),
                })
                .unwrap_or((false, false))
        } else {
            (false, false)
        };
        let cur_kf_ep = WIN_FORCE_KEYFRAME_EPOCH.load(Ordering::Acquire);
        let kf_requested = cur_kf_ep != eng.observed_keyframe_epoch;
        let need_upscale_recapture =
            has_live_frame && slot_downscaled && (max_h_upgraded || kf_requested);
        let mut wgc_live_preserved = false;
        if kf_requested || need_upscale_recapture {
            eng.observed_keyframe_epoch = cur_kf_ep;
            if let Some(ref mut wgc) = eng.wgc.capturer {
                if wgc.emitted_frames > 0 && has_live_frame && !need_upscale_recapture {
                    // `SharedStreamHub` re-encodes `slot.latest` directly as an IDR keyframe;
                    // keep `wgc.has_hash = true` so `WinWgcCapturer` never spin-sleeps 20ms and
                    // oscillates `WGC <-> GDI` on static screens unless resolution just upgraded.
                    wgc_live_preserved = true;
                } else {
                    wgc.has_hash = false;
                }
            }
            if !wgc_live_preserved {
                eng.gdi.has_hash = false;
            }
        }
        let effective_has_live =
            has_live_frame && !need_upscale_recapture && (!kf_requested || wgc_live_preserved);

        // 3. When QoS target_fps < monitor refresh rate (and a live frame is already seeded),
        //    sleep until 1.5ms before due time (interruptible in 0µs by `wake_capture`), then
        //    snap cleanly to hardware VBlank!
        if effective_has_live && last_emit_us > 0 && target_fps * 2 <= mon_hz {
            let min_gap_us = (1_000_000u64 / u64::from(target_fps)).saturating_sub(1_500);
            let elapsed_us = win_monotonic_us().saturating_sub(last_emit_us);
            if elapsed_us < min_gap_us {
                let wait_us = min_gap_us - elapsed_us;
                let mut g = slot.wake_pair.0.lock().unwrap_or_else(|e| e.into_inner());
                if !*g {
                    let (ng, _) = slot
                        .wake_pair
                        .1
                        .wait_timeout(g, std::time::Duration::from_micros(wait_us))
                        .unwrap_or_else(|e| e.into_inner());
                    g = ng;
                }
                *g = false;
            }
        }
        if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
            eng.release_all();
            break;
        }

        // 4. VBlank wait ceiling exceeds 1 refresh period (`11ms @ >=100Hz`, `15ms @ 75..99Hz`,
        //    `20ms @ 60Hz`) so healthy frames wake immediately on VBlank instead of timing out early.
        let vblank_wait_ms: u32 = if mon_hz >= 100 {
            11
        } else if mon_hz >= 75 {
            15
        } else {
            20
        };

        let t_step = std::time::Instant::now();
        let gpu_direct_dev_ptr = slot.gpu_direct_dev_ptr.load(Ordering::Acquire);
        let last_cpu_poll = slot.last_cpu_rgba_poll_ms.load(Ordering::Relaxed);
        let need_cpu_rgba = gpu_direct_dev_ptr == 0
            || (last_cpu_poll > 0 && now_ms.saturating_sub(last_cpu_poll) < 2_000);
        match eng.capture_step(
            &mon,
            vblank_wait_ms,
            &slot.wake_pair,
            effective_has_live,
            gpu_direct_dev_ptr,
            need_cpu_rgba,
        ) {
            WinStepResult::GpuFrame {
                width,
                height,
                gpu_tex,
                capture_tenths_ms,
            } => {
                last_emit_us = win_monotonic_us();
                let seq = WIN_CAPTURE_SEQ
                    .fetch_add(1, Ordering::Relaxed)
                    .wrapping_add(1)
                    .max(1);
                let new_frame = WinCapturedFrame {
                    width,
                    height,
                    seq,
                    rgba: None,
                    gpu_tex: Some(gpu_tex),
                };
                let packed_move_hint = eng
                    .last_gpu_move_delta
                    .map(|(dx, dy)| {
                        ((seq as u64) << 32)
                            | (((dx as u16) as u64) << 16)
                            | ((dy as u16) as u64)
                    })
                    .unwrap_or(0);
                let evicted = {
                    let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                    let old = g.replace(new_frame);
                    slot.last_gpu_move_hint
                        .store(packed_move_hint, Ordering::Relaxed);
                    slot.last_capture_tenths_ms
                        .store(capture_tenths_ms, Ordering::Relaxed);
                    slot.latest_seq.store(seq, Ordering::Release);
                    slot.ready_cv.notify_all();
                    old
                };
                notify_win_frame_waiters();
                if let Some(old) = evicted {
                    recycle_captured_frame(old);
                }
            }
            WinStepResult::Frame {
                width,
                height,
                rgba,
                capture_tenths_ms,
            } => {
                last_emit_us = win_monotonic_us();
                let seq = WIN_CAPTURE_SEQ
                    .fetch_add(1, Ordering::Relaxed)
                    .wrapping_add(1)
                    .max(1);
                let new_frame = WinCapturedFrame {
                    width,
                    height,
                    seq,
                    rgba: Some(std::sync::Arc::new(rgba)),
                    gpu_tex: None,
                };
                let packed_move_hint = eng
                    .last_gpu_move_delta
                    .map(|(dx, dy)| {
                        ((seq as u64) << 32)
                            | (((dx as u16) as u64) << 16)
                            | ((dy as u16) as u64)
                    })
                    .unwrap_or(0);
                // Depth-1 Overwrite: evict any unconsumed older frame, wake cold/async consumers!
                let evicted = {
                    let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                    let old = g.replace(new_frame);
                    slot.last_gpu_move_hint
                        .store(packed_move_hint, Ordering::Relaxed);
                    slot.last_capture_tenths_ms
                        .store(capture_tenths_ms, Ordering::Relaxed);
                    slot.latest_seq.store(seq, Ordering::Release);
                    slot.ready_cv.notify_all();
                    old
                };
                notify_win_frame_waiters();
                if let Some(old) = evicted {
                    recycle_captured_frame(old);
                }
            }
            WinStepResult::TopologyChanged => {
                on_win_display_topology_changed();
                if let Some(fresh) = list_monitors()
                    .into_iter()
                    .find(|m| m.id == mon.id)
                    && let Ok(mut mg) = slot.monitor.write()
                {
                    *mg = fresh;
                }
            }
            WinStepResult::Unchanged { blocked_in_dxgi } => {
                if !blocked_in_dxgi {
                    let target_frame_ms = (1_000 / target_fps.max(1)).max(vblank_wait_ms);
                    let rem_ms =
                        target_frame_ms.saturating_sub(t_step.elapsed().as_millis() as u32);
                    if rem_ms > 0 {
                        let mut g = slot.wake_pair.0.lock().unwrap_or_else(|e| e.into_inner());
                        if !*g {
                            let (ng, _) = slot
                                .wake_pair
                                .1
                                .wait_timeout(
                                    g,
                                    std::time::Duration::from_millis(u64::from(rem_ms)),
                                )
                                .unwrap_or_else(|e| e.into_inner());
                            g = ng;
                        }
                        *g = false;
                    }
                }
            }
        }
    }
}

fn run_win_all_monitors_compositor_loop(slot: std::sync::Arc<WinMonitorVblankSlot>) {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };

    ensure_win_timer_1ms_once();
    enter_per_monitor_dpi_v2_thread();
    let _com_guard = WinComWorkerGuard::enter_already_counted();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }

    let mut observed_reset_epoch = WIN_CAPTURE_RESET_EPOCH.load(Ordering::Acquire);
    let mut observed_cursor_epoch = WIN_CURSOR_CONFIG_EPOCH.load(Ordering::Acquire);
    let mut observed_keyframe_epoch = WIN_FORCE_KEYFRAME_EPOCH.load(Ordering::Acquire);
    let mut last_child_seqs: std::collections::HashMap<String, u32> =
        std::collections::HashMap::with_capacity(6);
    let mut last_topo_sig = 0u64;
    let mut last_canvas_dims = (0u32, 0u32);
    let mut last_emit_us = 0u64;
    let mut was_secure_desktop = false;
    let mut uac_frame_delivered = false;

    loop {
        if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
            break;
        }
        let now_ms = win_monotonic_ms();
        let Some(usage) = slot.polls.active(now_ms) else {
            last_child_seqs.clear();
            last_topo_sig = 0;
            last_canvas_dims = (0, 0);
            let evicted = {
                let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                if slot.polls.active(win_monotonic_ms()).is_none() {
                    slot.latest_seq.store(0, Ordering::Release);
                    g.take()
                } else {
                    None
                }
            };
            if let Some(old) = evicted {
                recycle_captured_frame(old);
            }
            if !any_win_vblank_slot_active(win_monotonic_ms()) {
                trim_rgba_pool_to(1);
                if !WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire) {
                    set_win_high_res_timer_active(false);
                }
            }

            let mut guard = slot.wake_pair.0.lock().unwrap_or_else(|e| e.into_inner());
            while !WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire)
                && slot.polls.active(win_monotonic_ms()).is_none()
            {
                guard = slot.wake_pair.1.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            *guard = false;
            drop(guard);
            if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
                break;
            }
            set_win_high_res_timer_active(true);
            last_emit_us = 0;
            continue;
        };

        let cur_reset = WIN_CAPTURE_RESET_EPOCH.load(Ordering::Acquire);
        if cur_reset != observed_reset_epoch {
            observed_reset_epoch = cur_reset;
            last_child_seqs.clear();
            last_topo_sig = 0;
            let evicted = {
                let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                slot.latest_seq.store(0, Ordering::Release);
                g.take()
            };
            if let Some(old) = evicted {
                recycle_captured_frame(old);
            }
            last_emit_us = 0;
        }

        let cur_cursor_ep = WIN_CURSOR_CONFIG_EPOCH.load(Ordering::Acquire);
        let mut force_recomposite = false;
        if cur_cursor_ep != observed_cursor_epoch {
            observed_cursor_epoch = cur_cursor_ep;
            force_recomposite = true;
        }
        let cur_kf_ep = WIN_FORCE_KEYFRAME_EPOCH.load(Ordering::Acquire);
        if cur_kf_ep != observed_keyframe_epoch {
            observed_keyframe_epoch = cur_kf_ep;
            force_recomposite = true;
        }

        let has_live_frame = slot.latest_seq.load(Ordering::Acquire) > 0
            && slot
                .latest
                .lock()
                .map(|g| g.is_some())
                .unwrap_or(false);
        let target_fps = WIN_TARGET_CAPTURE_FPS.load(Ordering::Relaxed).clamp(8, 144);

        if has_live_frame && !force_recomposite && last_emit_us > 0 {
            let min_gap_us = (1_000_000u64 / u64::from(target_fps)).saturating_sub(1_000);
            let elapsed_us = win_monotonic_us().saturating_sub(last_emit_us);
            if elapsed_us < min_gap_us {
                let wait_us = min_gap_us - elapsed_us;
                let mut g = slot.wake_pair.0.lock().unwrap_or_else(|e| e.into_inner());
                if !*g {
                    let (ng, _) = slot
                        .wake_pair
                        .1
                        .wait_timeout(g, std::time::Duration::from_micros(wait_us))
                        .unwrap_or_else(|e| e.into_inner());
                    g = ng;
                }
                *g = false;
            }
        }

        let t_step = std::time::Instant::now();
        let is_system_worker = IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed);
        if !is_system_worker {
            if is_current_session_wts_disconnected() {
                was_secure_desktop = false;
                uac_frame_delivered = false;
                handle_win_wts_disconnected_state("compositor_loop");
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
            let secure_now = is_secure_desktop_active_cached();
            if secure_now != was_secure_desktop {
                was_secure_desktop = secure_now;
                uac_frame_delivered = false;
                last_child_seqs.clear();
                force_recomposite = true;
            }
            if secure_now {
                let mon_snapshot = slot
                    .monitor
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_else(|e| e.into_inner().clone());
                let want_cursor = super::is_cursor_capture_enabled();
                match WinThreadLocalCaptureEngine::capture_via_uac_bridge(
                    &mon_snapshot,
                    want_cursor,
                    !uac_frame_delivered || !has_live_frame || force_recomposite,
                ) {
                    WinStepResult::Frame {
                        width,
                        height,
                        rgba,
                        capture_tenths_ms,
                    } => {
                        uac_frame_delivered = true;
                        last_emit_us = win_monotonic_us();
                        let seq = WIN_CAPTURE_SEQ
                            .fetch_add(1, Ordering::Relaxed)
                            .wrapping_add(1)
                            .max(1);
                        let new_frame = WinCapturedFrame {
                            width,
                            height,
                            seq,
                            rgba: Some(std::sync::Arc::new(rgba)),
                            gpu_tex: None,
                        };
                        let evicted = {
                            let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                            let old = g.replace(new_frame);
                            slot.last_capture_tenths_ms
                                .store(capture_tenths_ms, Ordering::Relaxed);
                            slot.latest_seq.store(seq, Ordering::Release);
                            slot.ready_cv.notify_all();
                            old
                        };
                        notify_win_frame_waiters();
                        if let Some(old) = evicted {
                            recycle_captured_frame(old);
                        }
                        continue;
                    }
                    _ => {
                        std::thread::sleep(std::time::Duration::from_millis(12));
                        continue;
                    }
                }
            }
        }

        let mons: Vec<DesktopMonitorInfo> = list_monitors()
            .into_iter()
            .filter(|m| m.id != super::ALL_MONITORS_TARGET_ID)
            .take(6)
            .collect();

        if mons.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(20));
            continue;
        }

        if mons.len() == 1 {
            let single = &mons[0];
            if let Some((sw, sh, cseq, _rot, arc_rgba)) =
                read_captured_rgba(single, target_fps, usage)
            {
                let prev_cseq = last_child_seqs.get(&single.id).copied().unwrap_or(0);
                if cseq != prev_cseq || !has_live_frame || force_recomposite {
                    last_child_seqs.clear();
                    last_child_seqs.insert(single.id.clone(), cseq);
                    last_emit_us = win_monotonic_us();
                    let seq = WIN_CAPTURE_SEQ
                        .fetch_add(1, Ordering::Relaxed)
                        .wrapping_add(1)
                        .max(1);
                    let tenths = (t_step.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
                    let new_frame = WinCapturedFrame {
                        width: sw,
                        height: sh,
                        seq,
                        rgba: Some(arc_rgba),
                        gpu_tex: None,
                    };
                    let evicted = {
                        let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                        let old = g.replace(new_frame);
                        slot.last_capture_tenths_ms.store(tenths, Ordering::Relaxed);
                        slot.latest_seq.store(seq, Ordering::Release);
                        slot.ready_cv.notify_all();
                        old
                    };
                    notify_win_frame_waiters();
                    if let Some(old) = evicted {
                        recycle_captured_frame(old);
                    }
                    continue;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            continue;
        }

        let Some(vbounds) = super::compute_virtual_desktop_bounds(&mons) else {
            std::thread::sleep(std::time::Duration::from_millis(20));
            continue;
        };

        if let Ok(mut mg) = slot.monitor.write()
            && (mg.width != vbounds.width
                || mg.height != vbounds.height
                || mg.origin_x != vbounds.origin_x
                || mg.origin_y != vbounds.origin_y
                || mg.refresh_rate != vbounds.refresh_rate)
        {
            *mg = vbounds.clone();
        }

        let topo_sig = super::hash_monitor_topology(&mons);
        let raw_max_h = WIN_TARGET_MAX_HEIGHT.load(Ordering::Relaxed);
        let (canvas_w, canvas_h) =
            super::compute_all_monitors_canvas_dims(vbounds.width, vbounds.height, raw_max_h);
        let mut any_dirty = force_recomposite
            || !has_live_frame
            || topo_sig != last_topo_sig
            || (canvas_w, canvas_h) != last_canvas_dims;
        last_topo_sig = topo_sig;
        last_canvas_dims = (canvas_w, canvas_h);
        last_child_seqs.retain(|id, _| mons.iter().any(|m| &m.id == id));

        let child_poll_now = win_monotonic_ms().max(1);
        let mut child_frames: Vec<(usize, u32, u32, std::sync::Arc<Vec<u8>>)> =
            Vec::with_capacity(mons.len());

        for (idx, m) in mons.iter().enumerate() {
            let child_slot = get_or_spawn_win_vblank_slot(m);
            let asleep = child_slot.polls.active(child_poll_now).is_none();
            child_slot.polls.touch(child_poll_now, usage);
            if (asleep || child_slot.latest_seq.load(Ordering::Acquire) == 0)
                && let Ok(mut ready) = child_slot.wake_pair.0.lock()
            {
                *ready = true;
                child_slot.wake_pair.1.notify_all();
            }
            let mut cg = child_slot.latest.lock().unwrap_or_else(|e| e.into_inner());
            if cg.is_none() && !has_live_frame {
                let wait_dl =
                    std::time::Instant::now() + std::time::Duration::from_millis(60);
                while cg.is_none() && !WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
                    let now_i = std::time::Instant::now();
                    if now_i >= wait_dl {
                        break;
                    }
                    let (ng, tr) = child_slot
                        .ready_cv
                        .wait_timeout(cg, wait_dl - now_i)
                        .unwrap_or_else(|e| e.into_inner());
                    cg = ng;
                    if tr.timed_out() {
                        break;
                    }
                }
            }
            if let Some(cf) = cg.as_mut() {
                let prev_seq = last_child_seqs.get(&m.id).copied().unwrap_or(0);
                if cf.seq != prev_seq {
                    last_child_seqs.insert(m.id.clone(), cf.seq);
                    any_dirty = true;
                }
                if cf.rgba.is_none()
                    && let Some(ref gtex) = cf.gpu_tex
                {
                    cf.rgba = materialize_gpu_frame_rgba(gtex);
                }
                if let Some(ref rgba_arc) = cf.rgba {
                    child_frames.push((idx, cf.width, cf.height, std::sync::Arc::clone(rgba_arc)));
                }
            }
        }

        if any_dirty && !child_frames.is_empty() {
            let mut sources = Vec::with_capacity(child_frames.len());
            for (idx, cw, ch, rgba_arc) in &child_frames {
                sources.push(super::MonitorRgbaSource {
                    monitor: &mons[*idx],
                    src_w: *cw,
                    src_h: *ch,
                    rgba: rgba_arc.as_slice(),
                });
            }
            let needed_bytes = (canvas_w as usize) * (canvas_h as usize) * 4;
            let mut out_rgba = take_pooled_rgba_vec(needed_bytes);
            if super::composite_monitors_into_rgba_canvas(
                &vbounds,
                canvas_w,
                canvas_h,
                &sources,
                &mut out_rgba,
            ) {
                last_emit_us = win_monotonic_us();
                let seq = WIN_CAPTURE_SEQ
                    .fetch_add(1, Ordering::Relaxed)
                    .wrapping_add(1)
                    .max(1);
                let tenths = (t_step.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
                let new_frame = WinCapturedFrame {
                    width: canvas_w,
                    height: canvas_h,
                    seq,
                    rgba: Some(std::sync::Arc::new(out_rgba)),
                    gpu_tex: None,
                };
                let evicted = {
                    let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
                    let old = g.replace(new_frame);
                    slot.last_capture_tenths_ms.store(tenths, Ordering::Relaxed);
                    slot.latest_seq.store(seq, Ordering::Release);
                    slot.ready_cv.notify_all();
                    old
                };
                notify_win_frame_waiters();
                if let Some(old) = evicted {
                    recycle_captured_frame(old);
                }
                continue;
            }
            return_pooled_rgba_vec(out_rgba);
        }

        let rem_ms = 8u32.saturating_sub(t_step.elapsed().as_millis() as u32);
        if rem_ms > 0 {
            let mut g = slot.wake_pair.0.lock().unwrap_or_else(|e| e.into_inner());
            if !*g {
                let (ng, _) = slot
                    .wake_pair
                    .1
                    .wait_timeout(g, std::time::Duration::from_millis(u64::from(rem_ms)))
                    .unwrap_or_else(|e| e.into_inner());
                g = ng;
            }
            *g = false;
        }
    }
}

fn get_or_spawn_win_vblank_slot(
    monitor: &DesktopMonitorInfo,
) -> std::sync::Arc<WinMonitorVblankSlot> {
    let map_lk =
        WIN_VBLANK_SLOTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let slot = {
        let mut map = map_lk.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(monitor.id.clone())
            .or_insert_with(|| {
                std::sync::Arc::new(WinMonitorVblankSlot {
                    monitor: std::sync::RwLock::new(monitor.clone()),
                    latest: std::sync::Mutex::new(None),
                    ready_cv: std::sync::Condvar::new(),
                    latest_seq: AtomicU32::new(0),
                    last_gpu_move_hint: std::sync::atomic::AtomicU64::new(0),
                    last_capture_tenths_ms: std::sync::atomic::AtomicU16::new(0),
                    polls: CapturePolls::default(),
                    last_cpu_rgba_poll_ms: std::sync::atomic::AtomicU64::new(0),
                    gpu_direct_dev_ptr: std::sync::atomic::AtomicUsize::new(0),
                    wake_pair: std::sync::Arc::new((
                        std::sync::Mutex::new(false),
                        std::sync::Condvar::new(),
                    )),
                    worker_started: std::sync::atomic::AtomicBool::new(false),
                })
            })
            .clone()
    };
    if !WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire)
        && slot
            .worker_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        let worker_slot = std::sync::Arc::clone(&slot);
        let is_all = monitor.id == super::ALL_MONITORS_TARGET_ID;
        let tname = format!("kuku-vblank-{}", monitor.id);
        WIN_ACTIVE_COM_WORKERS.fetch_add(1, Ordering::AcqRel);
        if std::thread::Builder::new()
            .name(tname)
            .spawn(move || {
                if is_all {
                    run_win_all_monitors_compositor_loop(worker_slot);
                } else {
                    run_win_monitor_vblank_loop(worker_slot);
                }
            })
            .is_err()
        {
            WIN_ACTIVE_COM_WORKERS.fetch_sub(1, Ordering::AcqRel);
            slot.worker_started.store(false, Ordering::Release);
        }
    }
    slot
}

pub fn ensure_capture_started(monitor: &DesktopMonitorInfo, fps: u32) -> bool {
    ensure_capture_for(monitor, fps, CaptureUse::Stream)
}

fn ensure_capture_for(monitor: &DesktopMonitorInfo, fps: u32, usage: CaptureUse) -> bool {
    if cfg!(test) {
        return true;
    }
    set_win_high_res_timer_active(true);
    ensure_win_display_topology_watcher();
    if usage == CaptureUse::Stream {
        WIN_TARGET_CAPTURE_FPS.store(fps.clamp(8, 144), Ordering::Relaxed);
    }
    let slot = get_or_spawn_win_vblank_slot(monitor);
    let now_ms = win_monotonic_ms().max(1);
    let asleep = slot.polls.active(now_ms).is_none();
    slot.polls.touch(now_ms, usage);
    let needs_monitor_update = slot
        .monitor
        .read()
        .map(|mg| {
            mg.native_id != monitor.native_id
                || mg.width != monitor.width
                || mg.height != monitor.height
                || mg.origin_x != monitor.origin_x
                || mg.origin_y != monitor.origin_y
                || mg.refresh_rate != monitor.refresh_rate
        })
        .unwrap_or(false);
    let mut geom_changed = false;
    if needs_monitor_update
        && let Ok(mut mg) = slot.monitor.write()
        && (mg.native_id != monitor.native_id
            || mg.width != monitor.width
            || mg.height != monitor.height
            || mg.origin_x != monitor.origin_x
            || mg.origin_y != monitor.origin_y
            || mg.refresh_rate != monitor.refresh_rate)
    {
        geom_changed = mg.native_id != monitor.native_id
            || mg.width != monitor.width
            || mg.height != monitor.height
            || mg.origin_x != monitor.origin_x
            || mg.origin_y != monitor.origin_y;
        *mg = monitor.clone();
    }
    if geom_changed {
        let evicted = {
            let mut g = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
            slot.latest_seq.store(0, Ordering::Release);
            g.take()
        };
        if let Some(old) = evicted {
            recycle_captured_frame(old);
        }
    }
    let has_live_frame = slot.latest_seq.load(Ordering::Acquire) > 0
        && slot
            .latest
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
    let need_wake = !has_live_frame || asleep;
    if need_wake
        && let Ok(mut ready) = slot.wake_pair.0.lock()
    {
        *ready = true;
        slot.wake_pair.1.notify_all();
    }
    true
}

pub fn stop_capture() {
    if !WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire) {
        ensure_headless_virtual_mouse_present(false);
    }
    LAST_CAPTURE_EMBEDDED_CURSOR.store(false, Ordering::Release);
    WIN_CAPTURE_RESET_EPOCH.fetch_add(1, Ordering::AcqRel);
    let mut to_recycle: Vec<std::sync::Arc<Vec<u8>>> = Vec::new();
    if let Some(map_lk) = WIN_VBLANK_SLOTS.get()
        && let Ok(map) = map_lk.lock()
    {
        for slot in map.values() {
            slot.polls.clear();
            if let Ok(mut g) = slot.latest.lock() {
                slot.latest_seq.store(0, Ordering::Release);
                if let Some(old) = g.take()
                    && let Some(arc) = old.rgba
                {
                    to_recycle.push(arc);
                }
            }
            if let Ok(mut ready) = slot.wake_pair.0.lock() {
                *ready = true;
                slot.wake_pair.1.notify_all();
            }
        }
    }
    for arc in to_recycle {
        recycle_rgba_arc(arc);
    }
    if let Some(lock) = WIN_CURSOR_PATCH_CACHE.get()
        && let Ok(mut patch) = lock.lock()
    {
        patch.release_resources();
    }
}

pub fn shutdown_for_process_exit() {
    WIN_PROCESS_SHUTTING_DOWN.store(true, Ordering::SeqCst);
    if cfg!(test) {
        return;
    }
    wake_all_win_vblank_workers(true);
    if let Some(map_lk) = WIN_VBLANK_SLOTS.get()
        && let Ok(map) = map_lk.lock()
    {
        for slot in map.values() {
            slot.ready_cv.notify_all();
        }
    }
    notify_win_frame_waiters();
    if let Some((lock, cv)) = WIN_AUDIO_SHUTDOWN_WAKE.get() {
        if let Ok(mut g) = lock.lock() {
            *g = true;
        }
        cv.notify_all();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
    while WIN_ACTIVE_COM_WORKERS.load(Ordering::Acquire) > 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if let Some(patch) = WIN_CURSOR_PATCH_CACHE.get()
        && let Ok(mut patch_g) = patch.lock()
    {
        patch_g.release_resources();
    }
}

pub fn set_h264_mode(_enabled: bool) {}
pub fn set_hevc_mode(_enabled: bool) {}
pub fn set_h264_bitrate(_bitrate_bps: u32) {}
pub fn set_max_height(max_h: u32) {
    let prev = WIN_TARGET_MAX_HEIGHT.swap(max_h, Ordering::AcqRel);
    if is_win_max_height_upgrade(prev, max_h) {
        let mut to_recycle: Vec<std::sync::Arc<Vec<u8>>> = Vec::new();
        if let Some(map_lk) = WIN_VBLANK_SLOTS.get()
            && let Ok(map) = map_lk.lock()
        {
            for slot in map.values() {
                let mon = slot
                    .monitor
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_else(|e| e.into_inner().clone());
                let (exp_w, exp_h) = expected_win_slot_dims(&mon, max_h);
                if let Ok(mut g) = slot.latest.lock()
                    && g.as_ref()
                        .is_some_and(|f| f.width < exp_w || f.height < exp_h)
                {
                    slot.latest_seq.store(0, Ordering::Release);
                    if let Some(old) = g.take()
                        && let Some(arc) = old.rgba
                    {
                        to_recycle.push(arc);
                    }
                }
            }
        }
        for arc in to_recycle {
            recycle_rgba_arc(arc);
        }
        request_h264_keyframe();
    }
}
pub fn capture_rebind_epoch() -> u32 {
    WIN_CAPTURE_REBIND_EPOCH.load(Ordering::Acquire)
}
pub fn set_capture_fps(fps: u32) {
    WIN_TARGET_CAPTURE_FPS.store(fps.clamp(8, 144), Ordering::Relaxed);
}
pub fn request_h264_keyframe() {
    WIN_FORCE_KEYFRAME_EPOCH.fetch_add(1, Ordering::AcqRel);
    wake_active_streams();
}

fn wake_active_streams() {
    let now_ms = win_monotonic_ms().max(1);
    if let Some(map_lk) = WIN_VBLANK_SLOTS.get()
        && let Ok(map) = map_lk.lock()
    {
        for slot in map.values() {
            if !slot.polls.stream_active(now_ms) {
                continue;
            }
            if let Ok(mut ready) = slot.wake_pair.0.lock() {
                *ready = true;
                slot.wake_pair.1.notify_all();
            }
        }
    }
}
pub fn wake_capture_for_target(target_id: &str, wake_fps: u32) -> bool {
    let Some(slot) = lookup_win_vblank_slot(target_id) else {
        return false;
    };
    let now_ms = win_monotonic_ms().max(1);
    let Some(usage) = slot.polls.active(now_ms) else {
        return false;
    };
    if usage == CaptureUse::Stream {
        WIN_TARGET_CAPTURE_FPS.store(wake_fps.clamp(15, 144), Ordering::Relaxed);
    }
    slot.polls.touch(now_ms, usage);
    if let Ok(mut ready) = slot.wake_pair.0.lock() {
        *ready = true;
        slot.wake_pair.1.notify_all();
    }
    true
}
pub fn wake_capture(wake_fps: u32) {
    WIN_TARGET_CAPTURE_FPS.store(wake_fps.clamp(15, 144), Ordering::Relaxed);
    wake_active_streams();
}
pub fn take_captured_video(_after_seq: u32) -> Option<(bool, u32, u32, u32, bool, Vec<u8>)> {
    None
}
pub fn take_captured_h264(_after_seq: u32) -> Option<(u32, u32, u32, bool, Vec<u8>)> {
    None
}

pub fn latest_capture_seq_for(monitor: &DesktopMonitorInfo, fps: u32) -> u32 {
    ensure_capture_started(monitor, fps);
    lookup_win_vblank_slot(&monitor.id)
        .map(|s| s.latest_seq.load(Ordering::Acquire))
        .unwrap_or(0)
}

/// Returns the DWM GPU compositor `DXGI_OUTDUPL_MOVE_RECT` translation hint `(dx, dy)` associated
/// with capture sequence `seq`, or `None` when unavailable / sequence no longer matches.
pub fn latest_gpu_move_hint_for(monitor_id: &str, seq: u32) -> Option<(i32, i32)> {
    if seq == 0 {
        return None;
    }
    let packed = lookup_win_vblank_slot(monitor_id)?
        .last_gpu_move_hint
        .load(Ordering::Relaxed);
    if packed == 0 || (packed >> 32) != u64::from(seq) {
        return None;
    }
    let dx = ((packed >> 16) as u16) as i16 as i32;
    let dy = (packed as u16) as i16 as i32;
    if dx == 0 && dy == 0 {
        None
    } else {
        Some((dx, dy))
    }
}

pub fn set_gpu_direct_encode_hint(monitor_id: &str, d3d11_dev_ptr: usize, enabled: bool) {
    if let Some(slot) = lookup_win_vblank_slot(monitor_id) {
        let next = if enabled { d3d11_dev_ptr } else { 0 };
        slot.gpu_direct_dev_ptr.store(next, Ordering::Release);
    }
}

#[allow(clippy::type_complexity)]
pub fn latest_captured_d3d11_bgra(
    monitor: &DesktopMonitorInfo,
    fps: u32,
) -> Option<(u32, u32, u32, u16, kuku_remote::win_enc::SharedD3d11BgraTexture)> {
    ensure_capture_started(monitor, fps);
    let slot = get_or_spawn_win_vblank_slot(monitor);
    slot.polls.touch(win_monotonic_ms().max(1), CaptureUse::Stream);
    let guard = slot.latest.lock().ok()?;
    let f = guard.as_ref()?;
    let gtex = f.gpu_tex.as_ref()?;
    Some((f.width, f.height, f.seq, 0, gtex.clone()))
}

#[allow(clippy::type_complexity)]
pub fn latest_captured_rgba_arc(
    monitor: &DesktopMonitorInfo,
    fps: u32,
) -> Option<(u32, u32, u32, u16, std::sync::Arc<Vec<u8>>)> {
    read_captured_rgba(monitor, fps, CaptureUse::Stream)
}

#[allow(clippy::type_complexity)]
pub(crate) fn thumbnail_rgba_arc(
    monitor: &DesktopMonitorInfo,
    fps: u32,
) -> Option<(u32, u32, u32, u16, std::sync::Arc<Vec<u8>>)> {
    read_captured_rgba(monitor, fps, CaptureUse::Preview)
}

#[allow(clippy::type_complexity)]
fn read_captured_rgba(
    monitor: &DesktopMonitorInfo,
    fps: u32,
    usage: CaptureUse,
) -> Option<(u32, u32, u32, u16, std::sync::Arc<Vec<u8>>)> {
    ensure_capture_for(monitor, fps, usage);
    let slot = get_or_spawn_win_vblank_slot(monitor);
    let now_ms = win_monotonic_ms().max(1);
    slot.polls.touch(now_ms, usage);
    if usage == CaptureUse::Stream {
        slot.last_cpu_rgba_poll_ms.store(now_ms, Ordering::Release);
    }
    let mut guard = slot.latest.lock().ok()?;
    if guard.is_none() && !cfg!(test) {
        if let Ok(mut ready) = slot.wake_pair.0.lock() {
            *ready = true;
            slot.wake_pair.1.notify_all();
        }
        let wait_ms: u64 = if !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
            && is_secure_desktop_active_cached()
            && !crate::win_service::is_uac_bridge_available_fast()
        {
            20
        } else {
            320
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
        while guard.is_none() {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            let (ng, timeout_res) = slot
                .ready_cv
                .wait_timeout(guard, deadline.saturating_duration_since(now))
                .ok()?;
            guard = ng;
            if timeout_res.timed_out() {
                break;
            }
        }
    }
    let f = guard.as_mut()?;
    if f.rgba.is_none()
        && let Some(ref gtex) = f.gpu_tex
    {
        f.rgba = materialize_gpu_frame_rgba(gtex);
    }
    // A successful one-shot GPU readback need not force CPU frames for two seconds.
    if f.rgba.is_none() && usage == CaptureUse::Preview {
        slot.last_cpu_rgba_poll_ms.store(now_ms, Ordering::Release);
    }
    let arc = f.rgba.as_ref()?;
    Some((f.width, f.height, f.seq, 0, std::sync::Arc::clone(arc)))
}

pub fn last_capture_tenths_ms_for(monitor_id: &str) -> Option<u16> {
    lookup_win_vblank_slot(monitor_id)
        .map(|s| s.last_capture_tenths_ms.load(Ordering::Relaxed))
}

static WIN_AUDIO_LAST_POLL_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_AUDIO_WORKER_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
type WinAudioRingBuf = std::collections::VecDeque<(u32, std::sync::Arc<Vec<u8>>)>;
static WIN_AUDIO_RING: std::sync::OnceLock<std::sync::Mutex<WinAudioRingBuf>> =
    std::sync::OnceLock::new();

fn win_monotonic_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

unsafe fn query_mmdevice_id_string(
    device: &windows::Win32::Media::Audio::IMMDevice,
) -> Option<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    unsafe {
        let raw = device.GetId().ok()?;
        if raw.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *raw.0.add(len) != 0 && len < 512 {
            len += 1;
        }
        let id = String::from_utf16_lossy(std::slice::from_raw_parts(raw.0, len));
        CoTaskMemFree(Some(raw.0.cast_const().cast()));
        Some(id)
    }
}

fn ensure_win_wasapi_loopback_worker() {
    if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
        return;
    }
    if WIN_AUDIO_WORKER_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    WIN_ACTIVE_COM_WORKERS.fetch_add(1, Ordering::AcqRel);
    if std::thread::Builder::new()
        .name("kuku-win-wasapi".into())
        .spawn(|| {
            use windows::Win32::Media::Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
                AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient,
                IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole,
                eRender,
            };
            use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

            let _com_guard = WinComWorkerGuard::enter_already_counted();
            let ring_lock = WIN_AUDIO_RING.get_or_init(|| {
                std::sync::Mutex::new(std::collections::VecDeque::with_capacity(32))
            });

            // Keep `ImaAdpcmStereoEncoder` across endpoint hotplugs & idle pauses so its 32-bit
            // packet `seq` header stays strictly monotonic and `take_captured_audio(after_seq)`
            // never drops audio after plugging/unplugging Bluetooth or USB headphones!
            let mut encoder = kuku_proto::ImaAdpcmStereoEncoder::new(24_000);
            let mut accum: Vec<i16> = Vec::with_capacity(1920);
            let mut enumerator_opt: Option<IMMDeviceEnumerator> = None;
            let mut open_fail_streak: u8 = 0;

            loop {
                if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
                    break;
                }
                if win_monotonic_ms()
                    .saturating_sub(WIN_AUDIO_LAST_POLL_MS.load(Ordering::Relaxed))
                    > 4_000
                {
                    open_fail_streak = 0;
                    if sleep_win_audio_interruptible(std::time::Duration::from_millis(250)) {
                        break;
                    }
                    continue;
                }

                if enumerator_opt.is_none() {
                    enumerator_opt = unsafe {
                        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()
                    };
                }
                let Some(ref enumerator) = enumerator_opt else {
                    if sleep_win_audio_interruptible(std::time::Duration::from_millis(400)) {
                        break;
                    }
                    continue;
                };

                let init_res: Result<(IAudioClient, IAudioCaptureClient, String), ()> = unsafe {
                    (|| {
                        let device = enumerator
                            .GetDefaultAudioEndpoint(eRender, eConsole)
                            .map_err(|_| ())?;
                        // Loopback exclusion (docs/29 §6.1): never loop back a KuKu / VB-Cable
                        // virtual mic mirror sink into downstream desktop audio (echo/howling).
                        if let Ok(store) = device.OpenPropertyStore(
                            windows::Win32::System::Com::STGM_READ,
                        ) && let Ok(pv) = store.GetValue(
                            &windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
                        ) && let Ok(pw) =
                            windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc(
                                &pv,
                            )
                        {
                            let friendly = pw.to_string().unwrap_or_default();
                            windows::Win32::System::Com::CoTaskMemFree(Some(
                                pw.0.cast_const().cast(),
                            ));
                            if crate::mic_uplink::should_exclude_loopback_endpoint_name(&friendly) {
                                return Err(());
                            }
                        }
                        let dev_id = query_mmdevice_id_string(&device).unwrap_or_default();
                        let audio_client: IAudioClient =
                            device.Activate(CLSCTX_ALL, None).map_err(|_| ())?;
                        let wfx = WAVEFORMATEX {
                            wFormatTag: WAVE_FORMAT_PCM as u16,
                            nChannels: 2,
                            nSamplesPerSec: 24_000,
                            nAvgBytesPerSec: 24_000 * 4,
                            nBlockAlign: 4,
                            wBitsPerSample: 16,
                            cbSize: 0,
                        };
                        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
                            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                        audio_client
                            .Initialize(
                                AUDCLNT_SHAREMODE_SHARED,
                                flags,
                                400_000, // 40ms buffer in 100ns units
                                0,
                                &wfx,
                                None,
                            )
                            .map_err(|_| ())?;
                        let cap_client: IAudioCaptureClient =
                            audio_client.GetService().map_err(|_| ())?;
                        audio_client.Start().map_err(|_| ())?;
                        Ok((audio_client, cap_client, dev_id))
                    })()
                };

                let Ok((audio_client, cap_client, active_dev_id)) = init_res else {
                    open_fail_streak = open_fail_streak.saturating_add(1);
                    if open_fail_streak >= 4 {
                        enumerator_opt = None;
                    }
                    let backoff_ms = match open_fail_streak {
                        1 => 40,
                        2 => 120,
                        _ => 450,
                    };
                    if sleep_win_audio_interruptible(std::time::Duration::from_millis(backoff_ms)) {
                        break;
                    }
                    continue;
                };
                open_fail_streak = 0;
                accum.clear();
                let mut silent_frame_streak: u32 = 0;

                let mut last_default_check_ms = win_monotonic_ms();
                loop {
                    if WIN_PROCESS_SHUTTING_DOWN.load(Ordering::Acquire) {
                        unsafe {
                            let _ = audio_client.Stop();
                        }
                        break;
                    }
                    let now_ms = win_monotonic_ms();
                    if now_ms.saturating_sub(WIN_AUDIO_LAST_POLL_MS.load(Ordering::Relaxed)) > 4_000
                    {
                        unsafe {
                            let _ = audio_client.Stop();
                        }
                        break;
                    }

                    // Live hotplug check (every 250ms): detect when Windows switches the default
                    // render endpoint (e.g. connecting Bluetooth/USB headphones while motherboard
                    // speakers stay valid and silent) and switch immediately with 0ms gap!
                    if !active_dev_id.is_empty()
                        && now_ms.saturating_sub(last_default_check_ms) >= 250
                    {
                        last_default_check_ms = now_ms;
                        let switched = unsafe {
                            enumerator
                                .GetDefaultAudioEndpoint(eRender, eConsole)
                                .ok()
                                .and_then(|d| query_mmdevice_id_string(&d))
                                .is_some_and(|cur_id| !cur_id.is_empty() && cur_id != active_dev_id)
                        };
                        if switched {
                            unsafe {
                                let _ = audio_client.Stop();
                            }
                            break;
                        }
                    }

                    let mut got_any = false;
                    let mut stream_broken = false;
                    loop {
                        let next_frames = match unsafe { cap_client.GetNextPacketSize() } {
                            Ok(n) => n,
                            Err(_) => {
                                stream_broken = true;
                                break;
                            }
                        };
                        if next_frames == 0 {
                            break;
                        }
                        got_any = true;
                        let mut data_ptr: *mut u8 = std::ptr::null_mut();
                        let mut num_frames = 0u32;
                        let mut flags = 0u32;
                        if unsafe {
                            cap_client.GetBuffer(
                                &mut data_ptr,
                                &mut num_frames,
                                &mut flags,
                                None,
                                None,
                            )
                        }
                        .is_err()
                        {
                            stream_broken = true;
                            break;
                        }
                        let sample_count = (num_frames as usize) * 2;
                        if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                            || data_ptr.is_null()
                        {
                            accum.resize(accum.len() + sample_count, 0);
                        } else {
                            let slice = unsafe {
                                std::slice::from_raw_parts(data_ptr as *const i16, sample_count)
                            };
                            accum.extend_from_slice(slice);
                        }
                        let _ = unsafe { cap_client.ReleaseBuffer(num_frames) };

                        while accum.len() >= 960 {
                            let frame_slice = &accum[..960];
                            let is_digital_silence = frame_slice.iter().all(|&s| s.unsigned_abs() <= 20);
                            if is_digital_silence {
                                silent_frame_streak = silent_frame_streak.saturating_add(1);
                            } else {
                                silent_frame_streak = 0;
                            }
                            // Gate pure digital silence after a 200ms (10 × 20ms) tail so idle
                            // desktops stop encoding & sending 50 silent ADPCM packets/sec.
                            if silent_frame_streak <= 10
                                && let Some(pkt) = encoder.encode_frame(frame_slice)
                            {
                                let seq = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                                if let Ok(mut q) = ring_lock.lock() {
                                    while q.len() >= 28 {
                                        q.pop_front();
                                    }
                                    q.push_back((seq, std::sync::Arc::new(pkt)));
                                }
                            }
                            accum.drain(..960);
                        }
                    }
                    if stream_broken {
                        // `AUDCLNT_E_DEVICE_INVALIDATED` / endpoint unplugged: stop cleanly and
                        // re-open the new default render endpoint after a brief 25ms settle.
                        unsafe {
                            let _ = audio_client.Stop();
                        }
                        let _ = sleep_win_audio_interruptible(std::time::Duration::from_millis(25));
                        break;
                    }
                    if !got_any && sleep_win_audio_interruptible(std::time::Duration::from_millis(8))
                    {
                        unsafe {
                            let _ = audio_client.Stop();
                        }
                        break;
                    }
                }
            }
        })
        .is_err()
    {
        WIN_ACTIVE_COM_WORKERS.fetch_sub(1, Ordering::AcqRel);
        WIN_AUDIO_WORKER_STARTED.store(false, Ordering::Release);
    }
}

pub fn take_captured_audio(after_seq: u32) -> Option<(u32, std::sync::Arc<Vec<u8>>)> {
    WIN_AUDIO_LAST_POLL_MS.store(win_monotonic_ms(), Ordering::Relaxed);
    ensure_win_wasapi_loopback_worker();
    let q = WIN_AUDIO_RING.get()?.lock().ok()?;
    if q.is_empty() {
        return None;
    }
    if after_seq == 0 {
        return q.back().cloned();
    }
    q.iter()
        .find(|(s, _)| s.wrapping_sub(after_seq) < 0x8000_0000 && *s != after_seq)
        .cloned()
}

fn set_windows_endpoint_mute(mute: bool) -> bool {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    unsafe {
        let co_inited = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let ok = (|| -> bool {
            let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return false;
            };
            let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                return false;
            };
            let Ok(ep_vol): Result<IAudioEndpointVolume, _> = device.Activate(CLSCTX_ALL, None)
            else {
                return false;
            };
            ep_vol.SetMute(mute, std::ptr::null()).is_ok()
        })();
        if co_inited {
            CoUninitialize();
        }
        ok
    }
}

pub fn latest_capture_seq() -> u32 {
    WIN_CAPTURE_SEQ.load(Ordering::Relaxed)
}

pub fn latest_h264_seq() -> u32 {
    0
}

fn ensure_win_timer_1ms_once() {
    set_win_high_res_timer_active(true);
}

/// Returns the latest VBlank-captured RGBA8888 frame for `monitor` (waking the monitor's
/// dedicated VBlank worker if idle).
pub fn capture_monitor_rgba_now(
    monitor: &DesktopMonitorInfo,
) -> Option<(u32, u32, u32, Vec<u8>)> {
    let (w, h, seq, _rot, rgba_arc) = latest_captured_rgba_arc(monitor, 60)?;
    Some((w, h, seq, (*rgba_arc).clone()))
}

pub fn take_captured_rgba(_since_seq: u32) -> Option<(u32, u32, u32, Vec<u8>)> {
    let mon = list_monitors().into_iter().next()?;
    capture_monitor_rgba_now(&mon)
}

static WIN_SECURE_DESK_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_SECURE_DESK_CACHE_VAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_WTS_DISCONNECTED_CACHE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_WTS_DISCONNECTED_CACHE_VAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn query_current_session_wts_disconnected_uncached() -> bool {
    if cfg!(test) {
        return false;
    }
    const WTS_CURRENT_SESSION: u32 = 0xFFFF_FFFF;
    const WTS_CONNECT_STATE: u32 = 8;
    const WTS_DISCONNECTED: i32 = 4;
    type WtsQuerySessionInfoWFn =
        unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut u16, *mut u32) -> i32;
    type WtsFreeMemoryFn = unsafe extern "system" fn(*mut c_void);

    static WTS_QUERY_FNS: std::sync::OnceLock<Option<(WtsQuerySessionInfoWFn, WtsFreeMemoryFn)>> =
        std::sync::OnceLock::new();
    let fns = *WTS_QUERY_FNS.get_or_init(|| unsafe {
        let dll = wide_z("wtsapi32.dll");
        let mut hmod = GetModuleHandleW(dll.as_ptr());
        if hmod.is_null() {
            hmod = LoadLibraryW(dll.as_ptr());
        }
        if hmod.is_null() {
            return None;
        }
        let p_query = GetProcAddress(hmod, c"WTSQuerySessionInformationW".as_ptr());
        let p_free = GetProcAddress(hmod, c"WTSFreeMemory".as_ptr());
        if p_query.is_null() || p_free.is_null() {
            None
        } else {
            Some((
                std::mem::transmute::<*const c_void, WtsQuerySessionInfoWFn>(p_query),
                std::mem::transmute::<*const c_void, WtsFreeMemoryFn>(p_free),
            ))
        }
    });
    let Some((query_fn, free_fn)) = fns else {
        return false;
    };
    unsafe {
        let mut buf: *mut u16 = ptr::null_mut();
        let mut bytes: u32 = 0;
        let ok = query_fn(
            ptr::null_mut(),
            WTS_CURRENT_SESSION,
            WTS_CONNECT_STATE,
            &mut buf,
            &mut bytes,
        );
        if ok == 0 || buf.is_null() {
            return false;
        }
        let state = if bytes as usize >= size_of::<i32>() {
            *(buf as *const i32)
        } else {
            -1
        };
        free_fn(buf.cast::<c_void>());
        state == WTS_DISCONNECTED
    }
}

fn is_current_session_wts_disconnected() -> bool {
    let now_ms = win_monotonic_ms();
    let prev_ms = WIN_WTS_DISCONNECTED_CACHE_MS.load(Ordering::Acquire);
    if prev_ms > 0 && now_ms.saturating_sub(prev_ms) < 48 {
        return WIN_WTS_DISCONNECTED_CACHE_VAL.load(Ordering::Acquire);
    }
    let disconnected = query_current_session_wts_disconnected_uncached();
    WIN_WTS_DISCONNECTED_CACHE_VAL.store(disconnected, Ordering::Release);
    WIN_WTS_DISCONNECTED_CACHE_MS.store(now_ms.max(1), Ordering::Release);
    disconnected
}

fn handle_win_wts_disconnected_state(context: &str) {
    static LAST_WARN_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static LAST_REATTACH_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now_ms = win_monotonic_ms().max(1);
    let has_ctrl = WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire);

    let prev_warn = LAST_WARN_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev_warn) >= 5_000
        && LAST_WARN_MS
            .compare_exchange(prev_warn, now_ms, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
    {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "win.session",
            &format!(
                "Session is WTSDisconnected ({context}, has_remote_controller={has_ctrl}) — not UAC Secure Desktop"
            ),
        );
    }

    if !has_ctrl {
        return;
    }

    let prev_reattach = LAST_REATTACH_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev_reattach) >= 3_500
        && LAST_REATTACH_MS
            .compare_exchange(prev_reattach, now_ms, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
    {
        match crate::win_service::request_reattach_disconnected_session_to_console() {
            Ok(()) => {
                WIN_WTS_DISCONNECTED_CACHE_MS.store(0, Ordering::Release);
                WIN_SECURE_DESK_CACHE_MS.store(0, Ordering::Release);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "win.session",
                    &format!("Requested console reattach for disconnected session ({context})"),
                );
            }
            Err(err) => {
                let elevated = is_process_elevated_win32();
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "win.session",
                    &format!(
                        "Console reattach request failed ({context}, elevated={elevated}): {err}"
                    ),
                );
                if elevated {
                    crate::win_service::nudge_ensure_uac_service_async();
                }
            }
        }
    }
}

fn is_secure_desktop_active_cached() -> bool {
    let now_ms = win_monotonic_ms();
    let prev_ms = WIN_SECURE_DESK_CACHE_MS.load(Ordering::Acquire);
    if prev_ms > 0 && now_ms.saturating_sub(prev_ms) < 48 {
        return WIN_SECURE_DESK_CACHE_VAL.load(Ordering::Acquire);
    }
    is_secure_desktop_active()
}

/// Returns `true` if `host-guard-banner` should remain dodged, or `false` once restored home or inactive.
fn try_restore_dodged_host_guard_home(
    ghwnd: *mut c_void,
    now_ms: u64,
    ptr_opt: Option<(i32, i32)>,
) -> bool {
    if !HOST_GUARD_DODGE_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    unsafe {
        if ghwnd.is_null() || IsWindow(ghwnd) == 0 || IsWindowVisible(ghwnd) == 0 {
            HOST_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
            return false;
        }
        let mut rect: RECT = zeroed();
        if GetWindowRect(ghwnd, &mut rect) == 0 {
            HOST_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
            return false;
        }
        let win_w = (rect.right - rect.left).max(80);
        let win_h = (rect.bottom - rect.top).max(24);
        let home_x = HOST_GUARD_DODGE_HOME_X.load(Ordering::Acquire);
        let home_y = HOST_GUARD_DODGE_HOME_Y.load(Ordering::Acquire);

        let cur_ptr = ptr_opt.or_else(|| {
            let mut pt = POINT { x: 0, y: 0 };
            (GetCursorPos(&mut pt) != 0).then_some((pt.x, pt.y))
        });
        if let Some((px, py)) = cur_ptr
            && px >= home_x.saturating_sub(16)
            && px <= home_x.saturating_add(win_w).saturating_add(16)
            && py >= home_y.saturating_sub(16)
            && py <= home_y.saturating_add(win_h).saturating_add(16)
        {
            HOST_GUARD_DODGE_LAST_HIT_MS.store(now_ms, Ordering::Release);
            return true;
        }

        let last_hit = HOST_GUARD_DODGE_LAST_HIT_MS.load(Ordering::Acquire);
        if now_ms.saturating_sub(last_hit) < 900 {
            return true;
        }

        const MONITOR_DEFAULTTONEAREST: u32 = 0x0000_0002;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOACTIVATE: u32 = 0x0010;
        const SWP_ASYNCWINDOWPOS: u32 = 0x4000;
        let hwnd_topmost = (-1isize) as *mut c_void;
        let hmon = MonitorFromWindow(ghwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFOEXW = zeroed();
        mi.cb_size = size_of::<MONITORINFOEXW>() as u32;
        let rc_work = if !hmon.is_null() && GetMonitorInfoW(hmon, &mut mi) != 0 {
            mi.rc_work
        } else {
            RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640),
                bottom: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480),
            }
        };
        let min_x = rc_work.left + 8;
        let max_x = (rc_work.right - win_w - 12).max(min_x);
        let min_y = rc_work.top + 8;
        let max_y = (rc_work.bottom - win_h - 8).max(min_y);
        let clamped_x = home_x.clamp(min_x, max_x);
        let clamped_y = home_y.clamp(min_y, max_y);
        let _ = SetWindowPos(
            ghwnd,
            hwnd_topmost,
            clamped_x,
            clamped_y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
        HOST_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
        false
    }
}

/// Synchronously sidesteps `host-guard-banner` locally away from an incoming synthetic remote
/// pointer targeting `[rect.left - 8, rect.right + 8] × [rect.top - 8, rect.bottom + 8]`, ensuring
/// remote `SendInput` never clicks `[同意]`, `[立即断开]`, or drags the local guard banner, and
/// restores the banner smoothly to its original top-right anchor once the pointer leaves.
fn maybe_dodge_host_guard_from_remote_pointer(sx: i32, sy: i32) {
    if cfg!(test) {
        return;
    }
    let ghwnd_raw = HOST_GUARD_HWND.load(Ordering::Acquire);
    if ghwnd_raw == 0 {
        return;
    }
    let ghwnd = ghwnd_raw as *mut c_void;
    let now_ms = win_monotonic_ms();
    if HOST_GUARD_DODGE_ACTIVE.load(Ordering::Acquire) {
        let _ = try_restore_dodged_host_guard_home(ghwnd, now_ms, Some((sx, sy)));
    }
    unsafe {
        if IsWindow(ghwnd) == 0 || IsWindowVisible(ghwnd) == 0 {
            return;
        }
        let mut rect: RECT = zeroed();
        if GetWindowRect(ghwnd, &mut rect) == 0 {
            return;
        }
        if sx < rect.left.saturating_sub(8)
            || sx > rect.right.saturating_add(8)
            || sy < rect.top.saturating_sub(8)
            || sy > rect.bottom.saturating_add(8)
        {
            return;
        }
        const MONITOR_DEFAULTTONEAREST: u32 = 0x0000_0002;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOACTIVATE: u32 = 0x0010;
        const SWP_ASYNCWINDOWPOS: u32 = 0x4000;
        let hwnd_topmost = (-1isize) as *mut c_void;
        let win_w = (rect.right - rect.left).max(80);
        let win_h = (rect.bottom - rect.top).max(24);
        let hmon = MonitorFromWindow(ghwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFOEXW = zeroed();
        mi.cb_size = size_of::<MONITORINFOEXW>() as u32;
        let rc_work = if !hmon.is_null() && GetMonitorInfoW(hmon, &mut mi) != 0 {
            mi.rc_work
        } else {
            RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640),
                bottom: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480),
            }
        };
        if !HOST_GUARD_DODGE_ACTIVE.swap(true, Ordering::AcqRel) {
            HOST_GUARD_DODGE_HOME_X.store(rect.left, Ordering::Release);
            HOST_GUARD_DODGE_HOME_Y.store(rect.top, Ordering::Release);
        }
        HOST_GUARD_DODGE_LAST_HIT_MS.store(now_ms, Ordering::Release);
        let (new_x, new_y) = super::compute_host_guard_dodge_pos(
            super::HostGuardWorkRect {
                left: rc_work.left,
                top: rc_work.top,
                right: rc_work.right,
                bottom: rc_work.bottom,
            },
            (rect.left, rect.top),
            (win_w, win_h),
            (sx, sy),
        );
        let _ = SetWindowPos(
            ghwnd,
            hwnd_topmost,
            new_x,
            new_y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
        // Touch-mode taps and long-press right-clicks arrive with zero prior hover packets, so wait
        // briefly (<=4ms bounded) for the GUI thread to apply `SWP_ASYNCWINDOWPOS` before `SendInput`
        // so `win32k` never hit-tests the stale `host-guard-banner` rect. Skip the synchronous wait
        // while a left-button drag is already active so window dragging never stalls on the input
        // thread.
        if !WIN_DRAG_LEFT_HELD.load(Ordering::Relaxed) {
            for _ in 0..16 {
                let mut live_rc: RECT = zeroed();
                if GetWindowRect(ghwnd, &mut live_rc) == 0 {
                    break;
                }
                if sx < live_rc.left.saturating_sub(4)
                    || sx > live_rc.right.saturating_add(4)
                    || sy < live_rc.top.saturating_sub(4)
                    || sy > live_rc.bottom.saturating_add(4)
                    || (live_rc.left == new_x && live_rc.top == new_y)
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_micros(250));
            }
        }
        if !HOST_GUARD_DODGE_RESTORE_RUNNING.swap(true, Ordering::AcqRel) {
            std::thread::spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let cur_raw = HOST_GUARD_HWND.load(Ordering::Acquire);
                    if cur_raw == 0 {
                        HOST_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
                        break;
                    }
                    if !try_restore_dodged_host_guard_home(
                        cur_raw as *mut c_void,
                        win_monotonic_ms(),
                        None,
                    ) {
                        break;
                    }
                }
                HOST_GUARD_DODGE_RESTORE_RUNNING.store(false, Ordering::Release);
            });
        }
    }
}

static LAST_WIN_SEND_INPUT_ERR: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

fn log_system_worker_send_input_short(sent: u32, expected: u32, err: u32) {
    static LAST_WARN_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now_ms = win_monotonic_ms().max(1);
    let prev = LAST_WARN_MS.load(Ordering::Relaxed);
    if (prev == 0 || now_ms.saturating_sub(prev) >= 5_000)
        && LAST_WARN_MS
            .compare_exchange(prev, now_ms, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
    {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "host.input",
            &format!(
                "System desktop worker SendInput short write after desktop sync (sent={sent} expected={expected} last_err={err})"
            ),
        );
    }
}

fn send_inputs(inputs: &[INPUT]) -> bool {
    if inputs.is_empty() || cfg!(test) {
        return true;
    }
    unsafe {
        let sent = SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        );
        let expected = inputs.len() as u32;
        if sent == 0 && IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
            let _ = sync_calling_thread_to_input_desktop();
            let retry_sent = SendInput(expected, inputs.as_ptr(), size_of::<INPUT>() as i32);
            if retry_sent < expected {
                let err = GetLastError();
                LAST_WIN_SEND_INPUT_ERR.store(err, Ordering::Relaxed);
                log_system_worker_send_input_short(retry_sent, expected, err);
                return false;
            }
            LAST_WIN_SEND_INPUT_ERR.store(0, Ordering::Relaxed);
            return true;
        }
        if sent < expected {
            let err = GetLastError();
            LAST_WIN_SEND_INPUT_ERR.store(err, Ordering::Relaxed);
            if IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
                log_system_worker_send_input_short(sent, expected, err);
            }
            return false;
        }
        LAST_WIN_SEND_INPUT_ERR.store(0, Ordering::Relaxed);
        true
    }
}

fn maybe_log_win_hid_key_diag(via_uac_bridge: bool, sent_ok: bool) {
    if cfg!(test) {
        return;
    }
    let vm_guest = is_foreground_or_focus_vm_guest_window_cached();
    let exceeds_uipi = foreground_window_exceeds_own_uipi_cached();
    if !vm_guest && !exceeds_uipi {
        return;
    }
    static LAST_LOG_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static LAST_LOG_FG: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let fg = unsafe { GetForegroundWindow() };
    let fg_key = fg as usize;
    let now_ms = win_monotonic_ms().max(1);
    let prev_ms = LAST_LOG_MS.load(Ordering::Relaxed);
    let prev_fg = LAST_LOG_FG.load(Ordering::Relaxed);
    let fg_changed = fg_key != prev_fg;
    if prev_ms > 0 && now_ms.saturating_sub(prev_ms) < if fg_changed { 250 } else { 5_000 } {
        return;
    }
    if fg_changed {
        if LAST_LOG_FG
            .compare_exchange(prev_fg, fg_key, Ordering::SeqCst, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        LAST_LOG_MS.store(now_ms, Ordering::Relaxed);
    } else if LAST_LOG_MS
        .compare_exchange(prev_ms, now_ms, Ordering::SeqCst, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let focus = unsafe {
        let mut gti: GUITHREADINFO = zeroed();
        gti.cb_size = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(0, &mut gti) != 0 && !gti.hwnd_focus.is_null() {
            gti.hwnd_focus
        } else {
            fg
        }
    };
    let fg_class = win_hwnd_class_name(fg);
    let focus_class = if focus == fg {
        fg_class.clone()
    } else {
        win_hwnd_class_name(focus)
    };
    let fg_exe = win_hwnd_exe_basename(fg);
    let focus_exe = if focus == fg {
        fg_exe.clone()
    } else {
        win_hwnd_exe_basename(focus)
    };
    let is_system_worker = IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed);
    let scancode_path = vm_guest;
    let last_err = if sent_ok || via_uac_bridge {
        0
    } else {
        LAST_WIN_SEND_INPUT_ERR.load(Ordering::Relaxed)
    };
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "host.input",
        &format!(
            "HidKey route: fg_class={fg_class} focus_class={focus_class} fg_exe={fg_exe} focus_exe={focus_exe} vm_guest={vm_guest} exceeds_uipi={exceeds_uipi} via_uac_bridge={via_uac_bridge} scancode_path={scancode_path} sent_ok={sent_ok} is_system_worker={is_system_worker} last_err={last_err}"
        ),
    );
}

fn is_visual_mutating_input_packet(packet: &KrpInputPacket, prev_buttons: u8) -> bool {
    is_visual_mutating_input_packet_with_touch(packet, prev_buttons, false)
}

fn is_visual_mutating_input_packet_with_touch(
    packet: &KrpInputPacket,
    prev_buttons: u8,
    multitouch_down: bool,
) -> bool {
    match packet {
        KrpInputPacket::PointerMouse { buttons, .. } => {
            *buttons != 0 || *buttons != prev_buttons
        }
        KrpInputPacket::WheelScroll {
            line_units, dx, dy, ..
        } => {
            let (v_opt, h_opt) = compute_windows_wheel_deltas(*line_units, *dx, *dy);
            v_opt.is_some() || h_opt.is_some()
        }
        KrpInputPacket::Multitouch { slots, .. } => {
            slots.iter().any(|s| s.tracking_id >= 0 && s.pressure > 0)
                || prev_buttons != 0
                || multitouch_down
        }
        KrpInputPacket::HidKey { .. } => true,
        KrpInputPacket::TextCommit(text) => !text.is_empty(),
        KrpInputPacket::TrackpadGesture { .. } => true,
        KrpInputPacket::NavAction(_) => true,
        _ => false,
    }
}

type InitializeTouchInjectionFn = unsafe extern "system" fn(u32, u32) -> i32;
type InjectTouchInputFn =
    unsafe extern "system" fn(u32, *const super::WinPointerTouchInfo) -> i32;

#[derive(Clone, Copy)]
struct WinTouchApi {
    init: InitializeTouchInjectionFn,
    inject: InjectTouchInputFn,
}

static WIN_TOUCH_STATE: std::sync::OnceLock<std::sync::Mutex<super::WinTouchState>> =
    std::sync::OnceLock::new();

fn resolve_win_touch_api() -> Option<WinTouchApi> {
    static API: std::sync::OnceLock<Option<WinTouchApi>> = std::sync::OnceLock::new();
    *API.get_or_init(|| unsafe {
        let user32: Vec<u16> = "user32.dll\0".encode_utf16().collect();
        let mut hmod = GetModuleHandleW(user32.as_ptr());
        if hmod.is_null() {
            hmod = LoadLibraryW(user32.as_ptr());
        }
        if hmod.is_null() {
            return None;
        }
        let p_init = GetProcAddress(hmod, c"InitializeTouchInjection".as_ptr());
        let p_inject = GetProcAddress(hmod, c"InjectTouchInput".as_ptr());
        if p_init.is_null() || p_inject.is_null() {
            return None;
        }
        Some(WinTouchApi {
            init: std::mem::transmute::<*const c_void, InitializeTouchInjectionFn>(p_init),
            inject: std::mem::transmute::<*const c_void, InjectTouchInputFn>(p_inject),
        })
    })
}

pub fn supports_native_multitouch() -> bool {
    resolve_win_touch_api().is_some()
}

fn cancel_all_active_win_touches(reset_init: bool) {
    if cfg!(test) {
        if let Some(lock) = WIN_TOUCH_STATE.get()
            && let Ok(mut st) = lock.lock()
        {
            st.clear_active();
            if reset_init {
                st.initialized = false;
            }
        }
        return;
    }
    if let Some(lock) = WIN_TOUCH_STATE.get() {
        let mut st = match lock.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let frame = st.build_cancel_all_frame();
        if reset_init {
            st.initialized = false;
        }
        if !frame.is_empty()
            && let Some(api) = resolve_win_touch_api()
        {
            let _ = unsafe { (api.inject)(frame.len() as u32, frame.as_ptr()) };
        }
    }
}

fn resolve_target_monitor_rect(monitor: &DesktopMonitorInfo) -> RECT {
    let resolve_rect = |mon: &DesktopMonitorInfo| -> Option<RECT> {
        if mon.native_id == 0 {
            return None;
        }
        let mut mi: MONITORINFOEXW = unsafe { zeroed() };
        mi.cb_size = size_of::<MONITORINFOEXW>() as u32;
        let hmon = mon.native_id as usize as *mut c_void;
        (unsafe { GetMonitorInfoW(hmon, &mut mi) } != 0).then_some(mi.rc_monitor)
    };
    if monitor.id == super::ALL_MONITORS_TARGET_ID {
        let vb = super::compute_virtual_desktop_bounds(&list_monitors())
            .unwrap_or_else(|| monitor.clone());
        RECT {
            left: vb.origin_x,
            top: vb.origin_y,
            right: vb.origin_x + (vb.width as i32),
            bottom: vb.origin_y + (vb.height as i32),
        }
    } else {
        resolve_rect(monitor)
            .or_else(|| {
                // Stale HMONITOR after hotplug / DPI / mode switch: refresh immediately
                if let Some(mc) = WIN_MONITOR_CACHE.get()
                    && let Ok(mut g) = mc.lock()
                {
                    *g = None;
                }
                let refreshed = list_monitors();
                refreshed
                    .iter()
                    .find(|m| m.id == monitor.id)
                    .or_else(|| refreshed.first())
                    .map(|m| RECT {
                        left: m.origin_x,
                        top: m.origin_y,
                        right: m.origin_x + (m.width as i32),
                        bottom: m.origin_y + (m.height as i32),
                    })
            })
            .unwrap_or(RECT {
                left: monitor.origin_x,
                top: monitor.origin_y,
                right: monitor.origin_x + (monitor.width as i32),
                bottom: monitor.origin_y + (monitor.height as i32),
            })
    }
}

fn poke_winlogon_display_wake_if_needed(packet: &KrpInputPacket, prev_buttons: u8) {
    if cfg!(test) || !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        return;
    }
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
    let should_wake = is_visual_mutating_input_packet(packet, prev_buttons)
        || matches!(packet, KrpInputPacket::PointerMouse { .. });
    if !should_wake {
        return;
    }
    static LAST_WINLOGON_WAKE_MS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let now_ms = win_monotonic_ms().max(1);
    let prev = LAST_WINLOGON_WAKE_MS.load(Ordering::Relaxed);
    if prev > 0 && now_ms.saturating_sub(prev) < 1_500 {
        return;
    }
    if LAST_WINLOGON_WAKE_MS
        .compare_exchange(prev, now_ms, Ordering::SeqCst, Ordering::Relaxed)
        .is_ok()
    {
        unsafe {
            let _ = SetThreadExecutionState(ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
    }
}

fn record_win_remote_mouse_move_telemetry(
    relative: bool,
    x_or_dx: i32,
    y_or_dy: i32,
    inject_sx: i32,
    inject_sy: i32,
) {
    let moved_px = if relative {
        let rdx = i64::from(x_or_dx);
        let rdy = i64::from(y_or_dy);
        ((rdx.saturating_mul(rdx).saturating_add(rdy.saturating_mul(rdy))) as f64)
            .sqrt()
            .round() as u64
    } else {
        let mut dist = 0u64;
        if let Ok(mut prev) = WIN_LAST_REMOTE_MOUSE_ABS_PX.lock() {
            if let Some((px, py)) = *prev {
                let adx = i64::from(inject_sx) - i64::from(px);
                let ady = i64::from(inject_sy) - i64::from(py);
                dist = ((adx.saturating_mul(adx).saturating_add(ady.saturating_mul(ady))) as f64)
                    .sqrt()
                    .round() as u64;
                if dist >= 2 {
                    *prev = Some((inject_sx, inject_sy));
                }
            } else {
                *prev = Some((inject_sx, inject_sy));
            }
        }
        dist
    };
    if moved_px >= if relative { 1 } else { 2 } {
        WIN_REMOTE_MOUSE_DIST_PX.fetch_add(moved_px, Ordering::Relaxed);
        WIN_LAST_REMOTE_MOUSE_MOVE_MS.store(win_monotonic_ms(), Ordering::Relaxed);
    }
}

pub fn dispatch_input(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
) -> Result<(), String> {
    if !matches!(packet, KrpInputPacket::ReleaseAll) {
        let now_in_ms = win_monotonic_ms();
        WIN_LAST_INPUT_AT_MS.store(now_in_ms, Ordering::Relaxed);
        let active_prev_buttons = if state.routed_via_uac_bridge {
            state.uac_bridge_buttons
        } else {
            state.last_buttons
        };
        if is_visual_mutating_input_packet_with_touch(
            packet,
            active_prev_buttons,
            state.multitouch_down,
        ) {
            WIN_LAST_VISUAL_INPUT_AT_MS.store(now_in_ms, Ordering::Relaxed);
        }
    }
    if IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
        && !IN_BOUND_DESKTOP_INPUT_THREAD.with(|c| c.get())
        && !cfg!(test)
    {
        return dispatch_via_system_desktop_input_worker(monitor, state, packet);
    }
    dispatch_input_inner(monitor, state, packet, false)
}

fn dispatch_input_inner(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
    fail_on_send_blocked: bool,
) -> Result<(), String> {
    enter_per_monitor_dpi_v2_thread();
    poke_winlogon_display_wake_if_needed(packet, state.last_buttons);
    if !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        if is_current_session_wts_disconnected() {
            if !WIN_INPUT_WAS_SECURE_DESKTOP.load(Ordering::Acquire) {
                let _ = release_all_modifiers_with_state(None);
            }
            state.last_buttons = 0;
            WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
            state.held_modifier_mask = 0;
            handle_win_wts_disconnected_state("dispatch_input");
            return Ok(());
        }
        if is_secure_desktop_active_cached() {
            if !WIN_INPUT_WAS_SECURE_DESKTOP.swap(true, Ordering::SeqCst) {
                let _ = release_all_modifiers_with_state(None);
            }
            state.last_buttons = 0;
            WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
            state.held_modifier_mask = 0;
            if !crate::win_service::uac_bridge_dispatch_input(monitor, packet) {
                static LAST_WIN_SECURE_DESK_DIAG_MS: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let now_ms = win_monotonic_ms();
                let prev = LAST_WIN_SECURE_DESK_DIAG_MS.load(Ordering::Relaxed);
                if now_ms.saturating_sub(prev) >= 5_000
                    && LAST_WIN_SECURE_DESK_DIAG_MS
                        .compare_exchange(prev, now_ms, Ordering::SeqCst, Ordering::Relaxed)
                        .is_ok()
                {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "host.input",
                        &format!(
                            "Secure desktop / OpenInputDesktop blocked direct SendInput (is_elevated={} uac_bridge=false)",
                            is_process_elevated_win32()
                        ),
                    );
                }
                crate::win_service::nudge_ensure_uac_service_async();
            }
            return Ok(());
        } else if WIN_INPUT_WAS_SECURE_DESKTOP.swap(false, Ordering::SeqCst) {
            reset_win_capture_caches();
            let _ = release_all_modifiers_with_state(None);
            state.last_buttons = 0;
            WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
            state.held_modifier_mask = 0;
        }
    }
    if !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        if matches!(packet, KrpInputPacket::ReleaseAll) {
            if state.routed_via_uac_bridge {
                state.routed_via_uac_bridge = false;
                state.uac_bridge_buttons = 0;
                state.uac_bridge_mods = 0;
                WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
                let _ = crate::win_service::uac_bridge_dispatch_input(monitor, packet);
            }
        } else {
            let was_routed_via_uac_bridge = state.routed_via_uac_bridge;
            let prev_uac_bridge_buttons = state.uac_bridge_buttons;
            let carried_mods = if was_routed_via_uac_bridge {
                0
            } else {
                state.held_modifier_mask
            };
            let target_requires_bridge = packet_target_requires_uac_bridge(monitor, state, packet);
            let next_bridge_mods = match packet {
                KrpInputPacket::HidKey {
                    usb_hid_usage,
                    pressed,
                    modifiers,
                    ..
                } => {
                    let prev_bridge_mods = if was_routed_via_uac_bridge {
                        state.uac_bridge_mods
                    } else {
                        carried_mods
                    };
                    super::compute_uac_bridge_next_mods(
                        prev_bridge_mods,
                        *usb_hid_usage,
                        *pressed,
                        *modifiers,
                    )
                }
                KrpInputPacket::PointerMouse { .. } | KrpInputPacket::WheelScroll { .. }
                    if !was_routed_via_uac_bridge && carried_mods != 0 =>
                {
                    carried_mods
                }
                _ => state.uac_bridge_mods,
            };
            let next_bridge_buttons = match packet {
                KrpInputPacket::PointerMouse { buttons, .. } => *buttons,
                _ => state.uac_bridge_buttons,
            };
            let bridge_interaction_still_held = was_routed_via_uac_bridge
                && match packet {
                    KrpInputPacket::PointerMouse { buttons, .. } => {
                        *buttons != 0 || state.uac_bridge_mods != 0
                    }
                    KrpInputPacket::WheelScroll { .. } => {
                        state.uac_bridge_mods != 0 || state.uac_bridge_buttons != 0
                    }
                    KrpInputPacket::Multitouch { slots, .. } => {
                        slots.iter().any(|s| s.tracking_id >= 0 && s.pressure > 0)
                    }
                    KrpInputPacket::HidKey { .. } => {
                        next_bridge_mods != 0 || state.uac_bridge_buttons != 0
                    }
                    _ => false,
                };
            let completing_bridge_release = was_routed_via_uac_bridge
                && match packet {
                    KrpInputPacket::PointerMouse { buttons, .. } => {
                        *buttons == 0
                            && state.uac_bridge_buttons != 0
                            && state.uac_bridge_mods == 0
                    }
                    KrpInputPacket::Multitouch { slots, .. } => {
                        slots.iter().all(|s| s.tracking_id < 0 || s.pressure == 0)
                            && state.uac_bridge_mods == 0
                    }
                    KrpInputPacket::HidKey { pressed, .. } => {
                        !*pressed && next_bridge_mods == 0 && state.uac_bridge_buttons == 0
                    }
                    _ => false,
                };
            let want_uac_bridge =
                target_requires_bridge || bridge_interaction_still_held || completing_bridge_release;

            if want_uac_bridge {
                let bridge_ready = was_routed_via_uac_bridge
                    || crate::win_service::is_uac_bridge_available_fast();
                let mut bridge_ok = false;
                let mut bridge_ptr_target: Option<(f64, f64, i32, i32)> = None;
                let mut bridge_escaped_clip_cursor = false;
                if bridge_ready {
                    let mut entry_ok = true;
                    if !was_routed_via_uac_bridge {
                        if state.last_buttons != 0
                            || state.multitouch_down
                            || state.held_modifier_mask != 0
                        {
                            let _ = release_all_modifiers_with_state(Some(state));
                            state.last_buttons = 0;
                            WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
                            state.multitouch_down = false;
                        }
                        if matches!(
                            packet,
                            KrpInputPacket::HidKey { .. }
                                | KrpInputPacket::PointerMouse { .. }
                                | KrpInputPacket::WheelScroll { .. }
                        ) && carried_mods != 0
                        {
                            for mod_hid in super::held_modifier_hid_usages_from_mask(carried_mods) {
                                if !crate::win_service::uac_bridge_dispatch_input(
                                    monitor,
                                    &KrpInputPacket::HidKey {
                                        usb_hid_usage: mod_hid,
                                        pressed: true,
                                        modifiers: carried_mods,
                                        lock_flags: 0,
                                    },
                                ) {
                                    entry_ok = false;
                                    break;
                                }
                            }
                        }
                    }
                    if entry_ok {
                        match packet {
                            KrpInputPacket::PointerMouse {
                                relative,
                                buttons,
                                x_or_dx,
                                y_or_dy,
                            } => {
                                if !cfg!(test)
                                    && WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Relaxed)
                                    && unsafe { GetSystemMetrics(SM_MOUSEPRESENT) } == 0
                                {
                                    ensure_headless_virtual_mouse_present(true);
                                }
                                LAST_REMOTE_POINTER_INJECT_MS
                                    .store(kuku_remote::now_epoch_ms(), Ordering::Release);
                                let (mx, my, sx, sy) = if !*relative {
                                    let (mx, my) =
                                        super::map_pointer_to_monitor(monitor, *x_or_dx, *y_or_dy);
                                    (mx, my, mx.round() as i32, my.round() as i32)
                                } else {
                                    let mut cur_pt = POINT { x: 0, y: 0 };
                                    if !cfg!(test) {
                                        unsafe {
                                            let _ = GetCursorPos(&mut cur_pt);
                                        }
                                    }
                                    let sx = cur_pt.x.saturating_add(*x_or_dx);
                                    let sy = cur_pt.y.saturating_add(*y_or_dy);
                                    (f64::from(sx), f64::from(sy), sx, sy)
                                };
                                let prev_btns = if was_routed_via_uac_bridge {
                                    prev_uac_bridge_buttons
                                } else {
                                    0
                                };
                                if !cfg!(test)
                                    && !*relative
                                    && (*buttons & !prev_btns & 0x07) != 0
                                    && WIN_SMART_RELATIVE_DETECTOR.get().is_some()
                                {
                                    let mut clip_rc: RECT = unsafe { zeroed() };
                                    if unsafe { GetClipCursor(&mut clip_rc) } != 0 {
                                        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
                                        let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
                                        let vw =
                                            (unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }).max(1);
                                        let vh =
                                            (unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }).max(1);
                                        bridge_escaped_clip_cursor =
                                            super::should_clear_host_clip_cursor(
                                                false,
                                                true,
                                                sx,
                                                sy,
                                                (
                                                    clip_rc.left,
                                                    clip_rc.top,
                                                    clip_rc.right,
                                                    clip_rc.bottom,
                                                ),
                                                (vx, vy, vx.saturating_add(vw), vy.saturating_add(vh)),
                                            );
                                    }
                                }
                                maybe_dodge_host_guard_from_remote_pointer(sx, sy);
                                bridge_ptr_target = Some((mx, my, sx, sy));
                            }
                            KrpInputPacket::Multitouch { normalized, slots } => {
                                if let Some(s) =
                                    slots.iter().find(|s| s.tracking_id >= 0 && s.pressure > 0)
                                {
                                    LAST_REMOTE_POINTER_INJECT_MS
                                        .store(kuku_remote::now_epoch_ms(), Ordering::Release);
                                    let (sx, sy) = if *normalized {
                                        let (mx, my) = super::map_pointer_to_monitor(
                                            monitor,
                                            s.x as i32,
                                            s.y as i32,
                                        );
                                        (mx.round() as i32, my.round() as i32)
                                    } else {
                                        (
                                            monitor.origin_x.saturating_add(s.x as i32),
                                            monitor.origin_y.saturating_add(s.y as i32),
                                        )
                                    };
                                    maybe_dodge_host_guard_from_remote_pointer(sx, sy);
                                }
                            }
                            KrpInputPacket::WheelScroll { .. } => {
                                let mut cursor_pt = POINT { x: 0, y: 0 };
                                if !cfg!(test) && unsafe { GetCursorPos(&mut cursor_pt) } != 0 {
                                    maybe_dodge_host_guard_from_remote_pointer(
                                        cursor_pt.x,
                                        cursor_pt.y,
                                    );
                                }
                            }
                            _ => {}
                        }
                        bridge_ok = crate::win_service::uac_bridge_dispatch_input(monitor, packet);
                    }
                }
                if bridge_ok {
                    if completing_bridge_release
                        && !target_requires_bridge
                        && !bridge_interaction_still_held
                    {
                        if next_bridge_buttons != 0 || next_bridge_mods != 0 {
                            let _ = crate::win_service::uac_bridge_dispatch_input(
                                monitor,
                                &KrpInputPacket::ReleaseAll,
                            );
                        }
                        state.routed_via_uac_bridge = false;
                        state.uac_bridge_buttons = 0;
                        state.uac_bridge_mods = 0;
                        WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
                    } else {
                        state.routed_via_uac_bridge = true;
                        state.uac_bridge_buttons = next_bridge_buttons;
                        state.uac_bridge_mods = next_bridge_mods;
                    }
                    match packet {
                        KrpInputPacket::PointerMouse {
                            relative,
                            buttons,
                            x_or_dx,
                            y_or_dy,
                        } => {
                            let (mx, my, sx, sy) = bridge_ptr_target.unwrap_or_else(|| {
                                let (mx, my) =
                                    super::map_pointer_to_monitor(monitor, *x_or_dx, *y_or_dy);
                                (mx, my, mx.round() as i32, my.round() as i32)
                            });
                            if !*relative {
                                state.last_abs_x = mx;
                                state.last_abs_y = my;
                                state.seeded_abs = true;
                            }
                            if bridge_escaped_clip_cursor
                                && let Some(det) = WIN_SMART_RELATIVE_DETECTOR.get()
                                && let Ok(mut guard) = det.lock()
                            {
                                *guard = super::WinSmartRelativeCursorDetector::default();
                            }
                            let prev_btns = if was_routed_via_uac_bridge {
                                prev_uac_bridge_buttons
                            } else {
                                0
                            };
                            let left_now = (*buttons & 0x01) != 0 && state.routed_via_uac_bridge;
                            if left_now && (prev_btns & 0x01) == 0 {
                                WIN_DRAG_DOWN_X.store(sx, Ordering::Relaxed);
                                WIN_DRAG_DOWN_Y.store(sy, Ordering::Relaxed);
                            }
                            WIN_DRAG_LEFT_HELD.store(left_now, Ordering::Release);
                            // Keep user-process `state.last_buttons == 0` while routed via the
                            // UAC bridge so `state.uac_bridge_buttons` exclusively owns bridge
                            // button state without double-releasing or swallowing direct clicks.
                            state.last_buttons = 0;
                            record_win_remote_mouse_move_telemetry(
                                *relative, *x_or_dx, *y_or_dy, sx, sy,
                            );
                        }
                        KrpInputPacket::HidKey { pressed, .. } => {
                            if *pressed {
                                WIN_LAST_REMOTE_KEY_MS
                                    .store(win_monotonic_ms(), Ordering::Relaxed);
                            }
                            maybe_log_win_hid_key_diag(true, true);
                        }
                        KrpInputPacket::TextCommit(text) if !text.is_empty() => {
                            WIN_LAST_REMOTE_KEY_MS.store(win_monotonic_ms(), Ordering::Relaxed);
                        }
                        _ => {}
                    }
                    return Ok(());
                }
                state.routed_via_uac_bridge = false;
                state.uac_bridge_buttons = 0;
                state.uac_bridge_mods = 0;
                WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
                if was_routed_via_uac_bridge && prev_uac_bridge_buttons != 0 {
                    let _ = crate::win_service::uac_bridge_dispatch_input(
                        monitor,
                        &KrpInputPacket::ReleaseAll,
                    );
                    state.last_buttons = prev_uac_bridge_buttons;
                }
                static LAST_WIN_UIPI_FG_DIAG_MS: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let now_ms = win_monotonic_ms();
                let prev = LAST_WIN_UIPI_FG_DIAG_MS.load(Ordering::Relaxed);
                if now_ms.saturating_sub(prev) >= 5_000
                    && LAST_WIN_UIPI_FG_DIAG_MS
                        .compare_exchange(prev, now_ms, Ordering::SeqCst, Ordering::Relaxed)
                        .is_ok()
                {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "host.input",
                        &format!(
                            "Target window/chord exceeds process UIPI (is_elevated={} uac_bridge=false) — falling back to direct SendInput",
                            is_process_elevated_win32()
                        ),
                    );
                }
                crate::win_service::nudge_ensure_uac_service_async();
            } else if state.routed_via_uac_bridge {
                state.routed_via_uac_bridge = false;
                state.uac_bridge_buttons = 0;
                state.uac_bridge_mods = 0;
                WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
                let _ = crate::win_service::uac_bridge_dispatch_input(
                    monitor,
                    &KrpInputPacket::ReleaseAll,
                );
            }
        }
    }
    let mut send_blocked = false;
    match packet {
        KrpInputPacket::PointerMouse {
            relative,
            buttons,
            x_or_dx,
            y_or_dy,
        } => {
            if !cfg!(test)
                && WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Relaxed)
                && !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
                && unsafe { GetSystemMetrics(SM_MOUSEPRESENT) } == 0
            {
                ensure_headless_virtual_mouse_present(true);
            }
            LAST_REMOTE_POINTER_INJECT_MS.store(kuku_remote::now_epoch_ms(), Ordering::Release);
            if !*relative {
                state.last_abs_x = f64::from(*x_or_dx);
                state.last_abs_y = f64::from(*y_or_dy);
                state.seeded_abs = true;
            }
            let mut flags = 0u32;
            let ((dx, dy), (inject_sx, inject_sy), virt_rect_opt) = if *relative {
                flags |= MOUSEEVENTF_MOVE;
                let mut cur_pt = POINT { x: 0, y: 0 };
                if !cfg!(test) {
                    unsafe {
                        let _ = GetCursorPos(&mut cur_pt);
                    }
                }
                (
                    (*x_or_dx, *y_or_dy),
                    (
                        cur_pt.x.saturating_add(*x_or_dx),
                        cur_pt.y.saturating_add(*y_or_dy),
                    ),
                    None,
                )
            } else {
                let rc = resolve_target_monitor_rect(monitor);
                let mw = (rc.right - rc.left).max(1) as f64;
                let mh = (rc.bottom - rc.top).max(1) as f64;
                let nx = (*x_or_dx).clamp(0, 65_535) as f64 / 65_535.0;
                let ny = (*y_or_dy).clamp(0, 65_535) as f64 / 65_535.0;
                let target_x = ((rc.left as f64) + nx * (mw - 1.0).max(0.0)).round() as i64;
                let target_y = ((rc.top as f64) + ny * (mh - 1.0).max(0.0)).round() as i64;

                let vx = i64::from(unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) });
                let vy = i64::from(unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) });
                let vw = i64::from((unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }).max(1));
                let vh = i64::from((unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }).max(1));
                let rel_x = (target_x - vx).clamp(0, vw - 1);
                let rel_y = (target_y - vy).clamp(0, vh - 1);
                // Exact 64-bit integer pixel-center inverse of win32k's `vx + (ax * vw) / 65536`
                let ax = (((rel_x * 65_536) + 32_768 + (vw - 1)) / vw).clamp(0, 65_535) as i32;
                let ay = (((rel_y * 65_536) + 32_768 + (vh - 1)) / vh).clamp(0, 65_535) as i32;
                flags |= MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
                (
                    (ax, ay),
                    (target_x as i32, target_y as i32),
                    Some((
                        vx as i32,
                        vy as i32,
                        (vx + vw) as i32,
                        (vy + vh) as i32,
                    )),
                )
            };
            maybe_dodge_host_guard_from_remote_pointer(inject_sx, inject_sy);
            let prev = state.last_buttons;
            let cur = *buttons;
            let changed = prev ^ cur;
            let logical_left_changed = (changed & 0x01) != 0;
            let logical_left_down = logical_left_changed && (cur & 0x01) != 0;
            let logical_right_changed = (changed & 0x02) != 0;
            // Keep drag-hold tracking strictly bound to logical primary button (KRP `0x01`),
            // independent of whether the Windows host swaps physical mouse buttons (`SM_SWAPBUTTON`).
            if logical_left_changed {
                if logical_left_down {
                    if !cfg!(test) {
                        let down_pt = if !*relative {
                            let (mx, my) =
                                super::map_pointer_to_monitor(monitor, *x_or_dx, *y_or_dy);
                            POINT {
                                x: mx.round() as i32,
                                y: my.round() as i32,
                            }
                        } else {
                            let mut pt = POINT { x: 0, y: 0 };
                            unsafe {
                                let _ = GetCursorPos(&mut pt);
                            }
                            pt
                        };
                        WIN_DRAG_DOWN_X.store(down_pt.x, Ordering::Relaxed);
                        WIN_DRAG_DOWN_Y.store(down_pt.y, Ordering::Relaxed);
                        WIN_DRAG_LEFT_HELD.store(true, Ordering::Relaxed);
                    }
                } else {
                    WIN_DRAG_LEFT_HELD.store(false, Ordering::Relaxed);
                }
            }
            let swapped = win_mouse_buttons_swapped();
            let (phys_left_changed, phys_right_changed) = map_logical_mouse_buttons_for_win32(
                logical_left_changed,
                logical_right_changed,
                swapped,
            );
            let (phys_left_cur, phys_right_cur) = map_logical_mouse_buttons_for_win32(
                (cur & 0x01) != 0,
                (cur & 0x02) != 0,
                swapped,
            );
            let mut btn_flags = 0u32;
            if phys_left_changed {
                btn_flags |= if phys_left_cur {
                    MOUSEEVENTF_LEFTDOWN
                } else {
                    MOUSEEVENTF_LEFTUP
                };
            }
            if phys_right_changed {
                btn_flags |= if phys_right_cur {
                    MOUSEEVENTF_RIGHTDOWN
                } else {
                    MOUSEEVENTF_RIGHTUP
                };
            }
            if (changed & 0x04) != 0 {
                btn_flags |= if (cur & 0x04) != 0 {
                    MOUSEEVENTF_MIDDLEDOWN
                } else {
                    MOUSEEVENTF_MIDDLEUP
                };
            }
            state.last_buttons = cur;
            let has_btn_down = (btn_flags
                & (MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_RIGHTDOWN | MOUSEEVENTF_MIDDLEDOWN))
                != 0;
            if !cfg!(test)
                && !*relative
                && has_btn_down
                && let Some(virt_rc) = virt_rect_opt
            {
                let mut clip_rc: RECT = unsafe { zeroed() };
                if unsafe { GetClipCursor(&mut clip_rc) } != 0
                    && super::should_clear_host_clip_cursor(
                        false,
                        true,
                        inject_sx,
                        inject_sy,
                        (clip_rc.left, clip_rc.top, clip_rc.right, clip_rc.bottom),
                        virt_rc,
                    )
                {
                    unsafe {
                        let _ = ClipCursor(ptr::null());
                        let _ = SetCursorPos(inject_sx, inject_sy);
                    }
                    if let Some(det) = WIN_SMART_RELATIVE_DETECTOR.get()
                        && let Ok(mut guard) = det.lock()
                    {
                        *guard = super::WinSmartRelativeCursorDetector::default();
                    }
                }
            }
            let mut batch = Vec::with_capacity(5);
            if !*relative && btn_flags != 0 {
                // Separate absolute pointer positioning from button down/up so XAML / WinUI
                // controls (such as `consent.exe` UAC prompts) update hover hit-testing before click!
                batch.push(INPUT {
                    r#type: INPUT_MOUSE,
                    u: INPUT_UNION {
                        mi: MOUSEINPUT {
                            dx,
                            dy,
                            mouse_data: 0,
                            dw_flags: flags,
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
                let logical_wake_btn_flags = if logical_left_down {
                    MOUSEEVENTF_LEFTDOWN
                } else {
                    0
                };
                if super::should_emit_winlogon_click_wake_pulse(
                    IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed),
                    *relative,
                    logical_wake_btn_flags,
                ) {
                    batch.push(INPUT {
                        r#type: INPUT_MOUSE,
                        u: INPUT_UNION {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouse_data: 0,
                                dw_flags: MOUSEEVENTF_MOVE,
                                time: 0,
                                dw_extra_info: 0,
                            },
                        },
                    });
                }
                batch.push(INPUT {
                    r#type: INPUT_MOUSE,
                    u: INPUT_UNION {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouse_data: 0,
                            dw_flags: btn_flags,
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
            } else {
                batch.push(INPUT {
                    r#type: INPUT_MOUSE,
                    u: INPUT_UNION {
                        mi: MOUSEINPUT {
                            dx,
                            dy,
                            mouse_data: 0,
                            dw_flags: flags | btn_flags,
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
            }
            const MOUSEEVENTF_XDOWN: u32 = 0x0080;
            const MOUSEEVENTF_XUP: u32 = 0x0100;
            if (changed & 0x08) != 0 {
                batch.push(INPUT {
                    r#type: INPUT_MOUSE,
                    u: INPUT_UNION {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouse_data: 1, // XBUTTON1 (Back)
                            dw_flags: if (cur & 0x08) != 0 { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP },
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
            }
            if (changed & 0x10) != 0 {
                batch.push(INPUT {
                    r#type: INPUT_MOUSE,
                    u: INPUT_UNION {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouse_data: 2, // XBUTTON2 (Forward)
                            dw_flags: if (cur & 0x10) != 0 { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP },
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
            }
            if !send_inputs(&batch) {
                send_blocked = true;
            } else {
                record_win_remote_mouse_move_telemetry(
                    *relative, *x_or_dx, *y_or_dy, inject_sx, inject_sy,
                );
            }
        }
        KrpInputPacket::Multitouch { normalized, slots } => {
            if !cfg!(test)
                && let Some(api) = resolve_win_touch_api()
            {
                let rc = resolve_target_monitor_rect(monitor);
                let mw = (rc.right - rc.left).max(1) as f64;
                let mh = (rc.bottom - rc.top).max(1) as f64;
                let max_dx = (rc.right - rc.left - 1).max(0);
                let max_dy = (rc.bottom - rc.top - 1).max(0);
                let mut mapped = Vec::with_capacity(slots.len());
                let mut primary_pt: Option<(i32, i32)> = None;
                for s in slots {
                    let is_active = s.tracking_id >= 0 && s.pressure > 0;
                    let (px, py) = if !is_active && s.x == 0 && s.y == 0 {
                        (0, 0)
                    } else if *normalized {
                        let nx = f64::from(s.x.min(65_535)) / 65_535.0;
                        let ny = f64::from(s.y.min(65_535)) / 65_535.0;
                        let tx = ((rc.left as f64) + nx * (mw - 1.0).max(0.0)).round() as i32;
                        let ty = ((rc.top as f64) + ny * (mh - 1.0).max(0.0)).round() as i32;
                        (tx, ty)
                    } else {
                        let tx = rc.left.saturating_add((s.x as i32).clamp(0, max_dx));
                        let ty = rc.top.saturating_add((s.y as i32).clamp(0, max_dy));
                        (tx, ty)
                    };
                    if is_active && primary_pt.is_none() {
                        primary_pt = Some((px, py));
                    }
                    mapped.push(super::WinTouchContactInput {
                        slot: s.slot,
                        tracking_id: s.tracking_id,
                        px,
                        py,
                        pressure: s.pressure,
                    });
                }

                let warn_win_touch_error = |stage: &str, err: u32, len: usize, flags: u32| {
                    static LAST_WIN_TOUCH_DIAG_MS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let now_ms = win_monotonic_ms();
                    let prev = LAST_WIN_TOUCH_DIAG_MS.load(Ordering::Relaxed);
                    if (prev == 0 || now_ms.saturating_sub(prev) >= 3_000)
                        && LAST_WIN_TOUCH_DIAG_MS
                            .compare_exchange(
                                prev,
                                now_ms.max(1),
                                Ordering::SeqCst,
                                Ordering::Relaxed,
                            )
                            .is_ok()
                    {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "host.input",
                            &format!(
                                "Win32 touch {stage} failed (err={err} primary_len={len} flags=0x{flags:x})"
                            ),
                        );
                    }
                };
                let touch_lock = WIN_TOUCH_STATE
                    .get_or_init(|| std::sync::Mutex::new(super::WinTouchState::default()));
                let (ok, has_active, was_active) = 'native_touch: {
                    let mut guard = match touch_lock.lock() {
                        Ok(g) => g,
                        Err(e) => e.into_inner(),
                    };
                    let was_active = state.multitouch_down || guard.has_active();
                    let (pre_frame, primary_frame) = guard.build_frames(&mapped);
                    if pre_frame.is_none() && primary_frame.is_empty() {
                        if !state.multitouch_down {
                            return Ok(());
                        }
                        break 'native_touch (false, false, was_active);
                    }
                    let primary_flags = primary_frame
                        .first()
                        .map_or(0, |c| c.pointer_info.pointer_flags);
                    let mut init_ok = true;
                    if !guard.initialized {
                        let initialized = unsafe {
                            (api.init)(
                                super::WIN_MAX_TOUCH_CONTACTS as u32,
                                super::WIN_TOUCH_FEEDBACK_DEFAULT,
                            )
                        } != 0;
                        if initialized {
                            guard.initialized = true;
                        } else {
                            let err = unsafe { GetLastError() };
                            warn_win_touch_error(
                                "init",
                                err,
                                primary_frame.len(),
                                super::WIN_TOUCH_FEEDBACK_DEFAULT,
                            );
                            guard.clear_active();
                            init_ok = false;
                        }
                    }
                    let mut injected_ok = false;
                    if init_ok {
                        let mut ok = true;
                        if let Some(ref pre) = pre_frame
                            && !pre.is_empty()
                        {
                            ok = unsafe { (api.inject)(pre.len() as u32, pre.as_ptr()) } != 0;
                            if !ok {
                                let err = unsafe { GetLastError() };
                                let pre_flags =
                                    pre.first().map_or(0, |c| c.pointer_info.pointer_flags);
                                warn_win_touch_error("pre", err, pre.len(), pre_flags);
                            }
                        }
                        if ok && !primary_frame.is_empty() {
                            ok = unsafe {
                                (api.inject)(primary_frame.len() as u32, primary_frame.as_ptr())
                            } != 0;
                            if !ok {
                                let err = unsafe { GetLastError() };
                                warn_win_touch_error(
                                    "primary",
                                    err,
                                    primary_frame.len(),
                                    primary_flags,
                                );
                            }
                        }
                        if !ok {
                            let pure_downs = pre_frame.is_none()
                                && !primary_frame.is_empty()
                                && primary_frame.iter().all(|c| {
                                    (c.pointer_info.pointer_flags & super::WIN_POINTER_FLAG_DOWN)
                                        != 0
                                });
                            guard.initialized = false;
                            let reinit = unsafe {
                                (api.init)(
                                    super::WIN_MAX_TOUCH_CONTACTS as u32,
                                    super::WIN_TOUCH_FEEDBACK_DEFAULT,
                                )
                            } != 0;
                            if reinit {
                                guard.initialized = true;
                                if pure_downs {
                                    ok = unsafe {
                                        (api.inject)(
                                            primary_frame.len() as u32,
                                            primary_frame.as_ptr(),
                                        )
                                    } != 0;
                                    if !ok {
                                        let err = unsafe { GetLastError() };
                                        warn_win_touch_error(
                                            "reinit_primary",
                                            err,
                                            primary_frame.len(),
                                            primary_flags,
                                        );
                                        guard.clear_active();
                                    }
                                } else {
                                    let cancel = guard.build_cancel_all_frame();
                                    if !cancel.is_empty() {
                                        let _ = unsafe {
                                            (api.inject)(cancel.len() as u32, cancel.as_ptr())
                                        };
                                    }
                                    guard.clear_active();
                                }
                            } else {
                                let err = unsafe { GetLastError() };
                                warn_win_touch_error(
                                    "reinit",
                                    err,
                                    primary_frame.len(),
                                    super::WIN_TOUCH_FEEDBACK_DEFAULT,
                                );
                                guard.clear_active();
                            }
                        }
                        injected_ok = ok;
                    }
                    (injected_ok, guard.has_active(), was_active)
                };
                if ok {
                    state.multitouch_down = has_active;
                    LAST_REMOTE_POINTER_INJECT_MS
                        .store(kuku_remote::now_epoch_ms(), Ordering::Release);
                    if let Some((px, py)) = primary_pt {
                        maybe_dodge_host_guard_from_remote_pointer(px, py);
                    }
                    return Ok(());
                }
                state.multitouch_down = was_active;
            }
            if let Some(synthetic) =
                super::translate_desktop_multitouch_packet(monitor, state, *normalized, slots)
            {
                return dispatch_input_inner(monitor, state, &synthetic, fail_on_send_blocked);
            }
        }
        KrpInputPacket::WheelScroll {
            line_units,
            dx,
            dy,
            phase_flags,
        } => {
            let mut cursor_pt = POINT { x: 0, y: 0 };
            let has_cursor_pt =
                !cfg!(test) && unsafe { GetCursorPos(&mut cursor_pt) } != 0;
            if has_cursor_pt {
                maybe_dodge_host_guard_from_remote_pointer(cursor_pt.x, cursor_pt.y);
            }
            let wheel_target = if cfg!(test) {
                WinWheelTargetInfo::default()
            } else {
                inspect_win_wheel_target(has_cursor_pt.then_some(cursor_pt))
            };
            let (raw_v, raw_h) = compute_windows_wheel_deltas(*line_units, *dx, *dy);
            let now_ms = if cfg!(test) { 1 } else { win_monotonic_ms() };
            let (v_opt, h_opt) = super::quantize_windows_wheel_detents(
                &mut state.win_wheel_quantizer,
                raw_v,
                raw_h,
                *phase_flags,
                *line_units,
                wheel_target.quantize_120,
                now_ms,
            );
            let mut batch = Vec::with_capacity(2);
            if let Some(v) = v_opt {
                batch.push(INPUT {
                    r#type: INPUT_MOUSE,
                    u: INPUT_UNION {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouse_data: v as u32,
                            dw_flags: MOUSEEVENTF_WHEEL,
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
            }
            if let Some(h) = h_opt {
                batch.push(INPUT {
                    r#type: INPUT_MOUSE,
                    u: INPUT_UNION {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouse_data: h as u32,
                            dw_flags: MOUSEEVENTF_HWHEEL,
                            time: 0,
                            dw_extra_info: 0,
                        },
                    },
                });
            }
            if !batch.is_empty() {
                let mut posted_direct = false;
                if !cfg!(test) && !wheel_target.direct_post_child_hwnd.is_null() {
                    const WM_MOUSEWHEEL: u32 = 0x020A;
                    const WM_MOUSEHWHEEL: u32 = 0x020E;
                    let mut post_ok = true;
                    if let Some(v) = v_opt {
                        let (wparam, lparam) = super::encode_win_mousewheel_message_params(
                            v,
                            state.last_buttons,
                            state.held_modifier_mask,
                            cursor_pt.x,
                            cursor_pt.y,
                        );
                        if unsafe {
                            PostMessageW(
                                wheel_target.direct_post_child_hwnd,
                                WM_MOUSEWHEEL,
                                wparam,
                                lparam,
                            )
                        } == 0
                        {
                            post_ok = false;
                        }
                    }
                    if post_ok && let Some(h) = h_opt {
                        let (wparam, lparam) = super::encode_win_mousewheel_message_params(
                            h,
                            state.last_buttons,
                            state.held_modifier_mask,
                            cursor_pt.x,
                            cursor_pt.y,
                        );
                        if unsafe {
                            PostMessageW(
                                wheel_target.direct_post_child_hwnd,
                                WM_MOUSEHWHEEL,
                                wparam,
                                lparam,
                            )
                        } == 0
                        {
                            post_ok = false;
                        }
                    }
                    posted_direct = post_ok;
                }
                if !posted_direct && !send_inputs(&batch) {
                    send_blocked = true;
                }
            }
        }
        KrpInputPacket::TrackpadGesture {
            kind,
            phase,
            value,
            ..
        } => {
            use kuku_proto::{TrackpadGestureKind, TrackpadGesturePhase};
            match kind {
                TrackpadGestureKind::Magnify => {
                    match phase {
                        TrackpadGesturePhase::Began => {
                            state.pinch_zoom_accum = *value;
                        }
                        TrackpadGesturePhase::Changed | TrackpadGesturePhase::None => {
                            state.pinch_zoom_accum += *value;
                        }
                        TrackpadGesturePhase::Ended | TrackpadGesturePhase::Cancelled => {
                            state.pinch_zoom_accum += *value;
                        }
                        TrackpadGesturePhase::MayBegin => {}
                    }
                    if state.pinch_zoom_accum.abs() >= 0.015 {
                        let wheel_delta =
                            (state.pinch_zoom_accum * 480.0).round().clamp(-960.0, 960.0) as i32;
                        state.pinch_zoom_accum = 0.0;
                        if wheel_delta != 0 && !cfg!(test) {
                            let need_ctrl = (state.held_modifier_mask & 0x11) == 0;
                            let mut batch = Vec::with_capacity(3);
                            if need_ctrl {
                                batch.push(make_vk_input(0xA2, 0xE0, true));
                            }
                            batch.push(INPUT {
                                r#type: INPUT_MOUSE,
                                u: INPUT_UNION {
                                    mi: MOUSEINPUT {
                                        dx: 0,
                                        dy: 0,
                                        mouse_data: wheel_delta as u32,
                                        dw_flags: MOUSEEVENTF_WHEEL,
                                        time: 0,
                                        dw_extra_info: 0,
                                    },
                                },
                            });
                            if need_ctrl {
                                batch.push(make_vk_input(0xA2, 0xE0, false));
                            }
                            if !send_inputs(&batch) {
                                send_blocked = true;
                            }
                        }
                    }
                    if matches!(
                        phase,
                        TrackpadGesturePhase::Ended | TrackpadGesturePhase::Cancelled
                    ) {
                        state.pinch_zoom_accum = 0.0;
                    }
                }
                TrackpadGestureKind::Rotate => {}
                TrackpadGestureKind::SmartMagnify => {
                    if !send_vk_chord(&[0x11, 0x30]) {
                        send_blocked = true;
                    }
                }
                TrackpadGestureKind::SwipeNav => {
                    if (*value < -0.05 && !send_vk_tap(0xA6))
                        || (*value > 0.05 && !send_vk_tap(0xA7))
                    {
                        send_blocked = true;
                    }
                }
                TrackpadGestureKind::MissionControl | TrackpadGestureKind::AppExpose => {
                    if !send_vk_chord(&[0x5B, 0x09]) {
                        send_blocked = true;
                    }
                }
                TrackpadGestureKind::SwitchSpace => {
                    if (*value < -0.05 && !send_vk_chord(&[0x11, 0x5B, 0x25]))
                        || (*value > 0.05 && !send_vk_chord(&[0x11, 0x5B, 0x27]))
                    {
                        send_blocked = true;
                    }
                }
                TrackpadGestureKind::Launchpad => {
                    if !send_vk_tap(0x5B) {
                        send_blocked = true;
                    }
                }
                TrackpadGestureKind::ShowDesktop => {
                    if !send_vk_chord(&[0x5B, 0x44]) {
                        send_blocked = true;
                    }
                }
                TrackpadGestureKind::LookupQuickLook => {
                    if !send_vk_tap(0x20) {
                        send_blocked = true;
                    }
                }
            }
        }
        KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed,
            modifiers,
            lock_flags,
        } => {
            let reconcile_lock_key = |vk: u16,
                                      hid: u16,
                                      want_on: bool,
                                      now_ms: u64,
                                      slot: &mut Option<(bool, u64)>,
                                      out: &mut Vec<INPUT>| {
                if cfg!(test) {
                    return;
                }
                let os_on = (unsafe { GetKeyState(i32::from(vk)) } & 1) != 0;
                if let Some((pend_want, ts_ms)) = *slot {
                    if os_on == pend_want {
                        *slot = None;
                    } else if pend_want == want_on && now_ms.saturating_sub(ts_ms) < 250 {
                        return;
                    }
                }
                if os_on != want_on {
                    out.push(make_vk_input(vk, hid, true));
                    out.push(make_vk_input(vk, hid, false));
                    *slot = Some((want_on, now_ms));
                }
            };

            if *usb_hid_usage == 0x39
                && (*lock_flags & kuku_proto::HID_LOCK_FLAG_CAPS_SYNC) != 0
            {
                let want_on = (*lock_flags & kuku_proto::HID_LOCK_FLAG_CAPS_ON) != 0;
                let mut batch = Vec::with_capacity(2);
                reconcile_lock_key(
                    0x14,
                    0x39,
                    want_on,
                    win_monotonic_ms(),
                    &mut state.pending_caps_sync,
                    &mut batch,
                );
                if !batch.is_empty() && !send_inputs(&batch) {
                    send_blocked = true;
                }
            } else if *usb_hid_usage == 0x53
                && (*lock_flags & kuku_proto::HID_LOCK_FLAG_NUM_SYNC) != 0
            {
                let want_on = (*lock_flags & kuku_proto::HID_LOCK_FLAG_NUM_ON) != 0;
                let mut batch = Vec::with_capacity(2);
                reconcile_lock_key(
                    0x90,
                    0x53,
                    want_on,
                    win_monotonic_ms(),
                    &mut state.pending_num_sync,
                    &mut batch,
                );
                if !batch.is_empty() && !send_inputs(&batch) {
                    send_blocked = true;
                }
            } else if (0xE0..=0xE7).contains(usb_hid_usage) {
                let (stale_mods, _effective_mods) = super::reconcile_held_modifier_mask(
                    &mut state.held_modifier_mask,
                    *usb_hid_usage,
                    *pressed,
                    *modifiers,
                );
                let mut batch: Vec<INPUT> = Vec::with_capacity(stale_mods.len() + 1);
                for stale_hid in stale_mods {
                    if let Some(stale_vk) = hid_usage_to_windows_vk(stale_hid) {
                        batch.push(make_vk_input(stale_vk, stale_hid, false));
                    }
                }
                if let Some(vk) = hid_usage_to_windows_vk(*usb_hid_usage) {
                    batch.push(make_vk_input(vk, *usb_hid_usage, *pressed));
                }
                if !batch.is_empty() {
                    if send_inputs(&batch) {
                        if *pressed {
                            WIN_LAST_REMOTE_KEY_MS.store(win_monotonic_ms(), Ordering::Relaxed);
                        }
                    } else {
                        send_blocked = true;
                    }
                }
            } else if let Some(vk) = hid_usage_to_windows_vk(*usb_hid_usage) {
                let (stale_mods, effective_mods) = super::reconcile_held_modifier_mask(
                    &mut state.held_modifier_mask,
                    *usb_hid_usage,
                    *pressed,
                    *modifiers,
                );
                let mut batch: Vec<INPUT> = Vec::with_capacity(8);
                for stale_hid in stale_mods {
                    if let Some(stale_vk) = hid_usage_to_windows_vk(stale_hid) {
                        batch.push(make_vk_input(stale_vk, stale_hid, false));
                    }
                }
                if *pressed && *lock_flags != 0 {
                    let now_ms = win_monotonic_ms();
                    if (0x04..=0x1D).contains(usb_hid_usage)
                        && (effective_mods & 0xDD) == 0
                        && (*lock_flags & kuku_proto::HID_LOCK_FLAG_CAPS_SYNC) != 0
                    {
                        reconcile_lock_key(
                            0x14,
                            0x39,
                            (*lock_flags & kuku_proto::HID_LOCK_FLAG_CAPS_ON) != 0,
                            now_ms,
                            &mut state.pending_caps_sync,
                            &mut batch,
                        );
                    }
                    if (0x59..=0x63).contains(usb_hid_usage)
                        && (*lock_flags & kuku_proto::HID_LOCK_FLAG_NUM_SYNC) != 0
                    {
                        reconcile_lock_key(
                            0x90,
                            0x53,
                            (*lock_flags & kuku_proto::HID_LOCK_FLAG_NUM_ON) != 0,
                            now_ms,
                            &mut state.pending_num_sync,
                            &mut batch,
                        );
                    }
                }
                let ok = if *pressed && effective_mods != 0 {
                    const MOD_TABLE: [(u8, u8, u16, u16); 8] = [
                        (0x01, 0x01 | 0x10, 0xA2, 0xE0), // LCtrl
                        (0x02, 0x02 | 0x20, 0xA0, 0xE1), // LShift
                        (0x04, 0x04 | 0x40, 0xA4, 0xE2), // LAlt
                        (0x08, 0x08 | 0x80, 0x5B, 0xE3), // LWin
                        (0x10, 0x10, 0xA3, 0xE4),        // RCtrl
                        (0x20, 0x20, 0xA1, 0xE5),        // RShift
                        (0x40, 0x40, 0xA5, 0xE6),        // RAlt
                        (0x80, 0x80, 0x5C, 0xE7),        // RWin
                    ];
                    let mut transient: Vec<(u16, u16)> = Vec::new();
                    for &(req_bit, sat_mask, mod_vk, mod_hid) in &MOD_TABLE {
                        if (effective_mods & req_bit) != 0
                            && (state.held_modifier_mask & sat_mask) == 0
                        {
                            transient.push((mod_vk, mod_hid));
                        }
                    }
                    for &(mod_vk, mod_hid) in &transient {
                        batch.push(make_vk_input(mod_vk, mod_hid, true));
                    }
                    batch.push(make_vk_input(vk, *usb_hid_usage, true));
                    for &(mod_vk, mod_hid) in transient.iter().rev() {
                        batch.push(make_vk_input(mod_vk, mod_hid, false));
                    }
                    send_inputs(&batch)
                } else if !batch.is_empty() {
                    batch.push(make_vk_input(vk, *usb_hid_usage, *pressed));
                    send_inputs(&batch)
                } else {
                    send_inputs(&[make_vk_input(vk, *usb_hid_usage, *pressed)])
                };
                if ok {
                    if *pressed {
                        WIN_LAST_REMOTE_KEY_MS.store(win_monotonic_ms(), Ordering::Relaxed);
                    }
                } else {
                    send_blocked = true;
                }
            }
        }
        KrpInputPacket::TextCommit(text) => {
            if text.is_empty() {
                return Ok(());
            }
            if cfg!(test) {
                return Ok(());
            }
            let (focus_hwnd, is_paced_wnd, use_vk_ascii) = inspect_foreground_for_text_commit();
            let (total_u16, _has_ctrl_vk, chunks) = if use_vk_ascii {
                build_win_vm_text_commit_chunks(text, focus_hwnd)
            } else {
                build_win_text_commit_chunks_with_cap(text, if is_paced_wnd { 2 } else { 16 })
            };
            if chunks.is_empty() {
                return Ok(());
            }

            // 1. Temporarily release any held/stuck Ctrl/Alt/Shift/Win modifiers so `KEYEVENTF_UNICODE`
            //    and `VK_RETURN` / `VK_TAB` / `VK_BACK` are never misinterpreted as Ctrl+Enter / shortcuts.
            const HELD_MOD_VKS: [(u8, u16, u16); 8] = [
                (0x01, 0xA2, 0xE0), // LCtrl
                (0x02, 0xA0, 0xE1), // LShift
                (0x04, 0xA4, 0xE2), // LAlt
                (0x08, 0x5B, 0xE3), // LWin
                (0x10, 0xA3, 0xE4), // RCtrl
                (0x20, 0xA1, 0xE5), // RShift
                (0x40, 0xA5, 0xE6), // RAlt
                (0x80, 0x5C, 0xE7), // RWin
            ];
            let saved_mask = state.held_modifier_mask;
            let mut mod_release = Vec::new();
            for &(bit, vk, hid) in &HELD_MOD_VKS {
                if (saved_mask & bit) != 0 {
                    mod_release.push(make_vk_input(vk, hid, false));
                }
            }
            if saved_mask == 0 {
                for &(vk, hid) in &[
                    (0xA2u16, 0xE0u16), // LCtrl
                    (0xA0, 0xE1),       // LShift
                    (0xA3, 0xE4),       // RCtrl
                    (0xA1, 0xE5),       // RShift
                    (0xA4, 0xE2),       // LAlt
                    (0xA5, 0xE6),       // RAlt
                    (0x5B, 0xE3),       // LWin
                    (0x5C, 0xE7),       // RWin
                ] {
                    if (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16 & 0x8000) != 0 {
                        mod_release.push(make_vk_input(vk, hid, false));
                    }
                }
            }
            let mut local_uipi_blocked =
                !mod_release.is_empty() && !send_inputs(&mod_release);

            if !local_uipi_blocked {
                // 2. Suspend active IME composition window so Chinese/CJK IMEs cannot intercept or
                //    mangle `TextCommit` events or `VK_RETURN` / `VK_TAB` / `VK_BACK`.
                let _ime_guard = ScopedWinImeSuspend::try_suspend(focus_hwnd);

                // 3. Chunked & paced `SendInput` (`<= 16` UTF-16 units by default, `<= 2` on nested
                //    RDP / SSH / terminal / Java / X11 / VNC hosts).
                let pace = total_u16 > 20 || is_paced_wnd;
                let pace_ms = if is_paced_wnd { 2 } else { 3 };
                for (idx, chunk) in chunks.iter().enumerate() {
                    if idx > 0 && pace {
                        std::thread::sleep(std::time::Duration::from_millis(pace_ms));
                    }
                    if !send_inputs(chunk) {
                        if idx == 0 {
                            local_uipi_blocked = true;
                        } else {
                            WIN_SECURE_DESK_CACHE_MS.store(0, Ordering::Relaxed);
                        }
                        break;
                    }
                    WIN_LAST_REMOTE_KEY_MS.store(win_monotonic_ms(), Ordering::Relaxed);
                }

                // 4. Restore intentionally held modifiers in `state.held_modifier_mask`, if any.
                if !local_uipi_blocked && saved_mask != 0 {
                    let mut mod_restore = Vec::new();
                    for &(bit, vk, hid) in &HELD_MOD_VKS {
                        if (saved_mask & bit) != 0 {
                            mod_restore.push(make_vk_input(vk, hid, true));
                        }
                    }
                    if !mod_restore.is_empty() {
                        let _ = send_inputs(&mod_restore);
                    }
                }
            }
            if local_uipi_blocked {
                send_blocked = true;
            }
        }
        KrpInputPacket::NavAction(NavActionCode::LockScreen) => {
            unsafe {
                LockWorkStation();
            }
        }
        KrpInputPacket::NavAction(NavActionCode::Back) => {
            send_blocked |= !send_vk_tap(0x1B);
        }
        KrpInputPacket::ReleaseAll => {
            send_blocked |= !release_all_modifiers_with_state(Some(state));
        }
        _ => {}
    }
    if send_blocked && fail_on_send_blocked {
        return Err("win_send_input_blocked".into());
    }
    let mut hid_via_uac_bridge = false;
    let mut hid_sent_ok = !send_blocked;
    if send_blocked && !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        WIN_SECURE_DESK_CACHE_MS.store(0, Ordering::Relaxed);
        if crate::win_service::uac_bridge_dispatch_input(monitor, packet) {
            hid_via_uac_bridge = true;
            hid_sent_ok = true;
        } else {
            static LAST_WIN_INPUT_BLOCK_DIAG_MS: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            let now_ms = win_monotonic_ms();
            let prev = LAST_WIN_INPUT_BLOCK_DIAG_MS.load(Ordering::Relaxed);
            if now_ms.saturating_sub(prev) >= 5_000
                && LAST_WIN_INPUT_BLOCK_DIAG_MS
                    .compare_exchange(prev, now_ms, Ordering::SeqCst, Ordering::Relaxed)
                    .is_ok()
            {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "host.input",
                    &format!(
                        "SendInput blocked by Windows UIPI/secure desktop (is_elevated={} secure_desktop={} uac_bridge=false)",
                        is_process_elevated_win32(),
                        is_secure_desktop_active_cached()
                    ),
                );
            }
            crate::win_service::nudge_ensure_uac_service_async();
        }
    }
    if matches!(packet, KrpInputPacket::HidKey { .. }) {
        maybe_log_win_hid_key_diag(hid_via_uac_bridge, hid_sent_ok);
    }
    Ok(())
}

fn release_all_modifiers_with_state(state: Option<&mut DesktopInputState>) -> bool {
    release_all_modifiers_with_state_ex(state, false)
}

fn release_all_modifiers_with_state_ex(
    state: Option<&mut DesktopInputState>,
    reset_touch_init: bool,
) -> bool {
    if cfg!(test) {
        if let Some(st) = state {
            st.last_buttons = 0;
            WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
            st.multitouch_down = false;
            st.held_modifier_mask = 0;
            st.fn_globe_held = false;
            st.pinch_zoom_accum = 0.0;
            st.win_wheel_quantizer = super::WinWheelDetentQuantizer::default();
        }
        cancel_all_active_win_touches(reset_touch_init);
        return true;
    }
    cancel_all_active_win_touches(reset_touch_init);
    const SPECIFIC_MOD_VKS: [(u16, u16); 8] = [
        (0xA2, 0xE0), // VK_LCONTROL
        (0xA3, 0xE4), // VK_RCONTROL
        (0xA0, 0xE1), // VK_LSHIFT
        (0xA1, 0xE5), // VK_RSHIFT
        (0xA4, 0xE2), // VK_LMENU
        (0xA5, 0xE6), // VK_RMENU
        (0x5B, 0xE3), // VK_LWIN
        (0x5C, 0xE7), // VK_RWIN
    ];
    const GENERIC_MOD_VKS: [u16; 3] = [
        0x11, // VK_CONTROL
        0x10, // VK_SHIFT
        0x12, // VK_MENU
    ];
    let mut batch = Vec::with_capacity(24);
    for &(vk, hid) in &SPECIFIC_MOD_VKS {
        let scan = unsafe { MapVirtualKeyW(u32::from(vk), 0) } as u16;
        let ext = if super::is_windows_extended_vk(vk, hid) {
            KEYEVENTF_EXTENDEDKEY
        } else {
            0
        };
        if scan != 0 {
            batch.push(INPUT {
                r#type: INPUT_KEYBOARD,
                u: INPUT_UNION {
                    ki: KEYBDINPUT {
                        w_vk: 0,
                        w_scan: scan,
                        dw_flags: KEYEVENTF_KEYUP | KEYEVENTF_SCANCODE | ext,
                        time: 0,
                        dw_extra_info: crate::desktop_host::KUKU_SYNTHETIC_WIN_EXTRA_INFO,
                    },
                },
            });
        }
        batch.push(INPUT {
            r#type: INPUT_KEYBOARD,
            u: INPUT_UNION {
                ki: KEYBDINPUT {
                    w_vk: vk,
                    w_scan: scan,
                    dw_flags: KEYEVENTF_KEYUP | ext,
                    time: 0,
                    dw_extra_info: crate::desktop_host::KUKU_SYNTHETIC_WIN_EXTRA_INFO,
                },
            },
        });
    }
    for &vk in &GENERIC_MOD_VKS {
        let scan = unsafe { MapVirtualKeyW(u32::from(vk), 0) } as u16;
        batch.push(INPUT {
            r#type: INPUT_KEYBOARD,
            u: INPUT_UNION {
                ki: KEYBDINPUT {
                    w_vk: vk,
                    w_scan: scan,
                    dw_flags: KEYEVENTF_KEYUP,
                    time: 0,
                    dw_extra_info: crate::desktop_host::KUKU_SYNTHETIC_WIN_EXTRA_INFO,
                },
            },
        });
    }

    const MOUSEEVENTF_XUP: u32 = 0x0100;
    let (phys_left_up, phys_right_up, held_btns) = if let Some(st) = state {
        let b = st.last_buttons;
        st.last_buttons = 0;
        WIN_DRAG_LEFT_HELD.store(false, Ordering::Release);
        st.multitouch_down = false;
        st.held_modifier_mask = 0;
        st.fn_globe_held = false;
        st.pinch_zoom_accum = 0.0;
        st.win_wheel_quantizer = super::WinWheelDetentQuantizer::default();
        // `st.last_buttons` stores logical KRP buttons; translate primary/secondary back to the
        // physical Win32 buttons that were pressed under `SM_SWAPBUTTON`.
        let (phys_left, phys_right) = map_logical_mouse_buttons_for_win32(
            (b & 0x01) != 0,
            (b & 0x02) != 0,
            win_mouse_buttons_swapped(),
        );
        (phys_left, phys_right, b)
    } else {
        // Per MSDN, `GetAsyncKeyState(VK_LBUTTON/VK_RBUTTON)` reports *physical* mouse button
        // state regardless of `SM_SWAPBUTTON`, so it maps 1:1 to `MOUSEEVENTF_LEFTUP/RIGHTUP`.
        let mut phys_left = false;
        let mut phys_right = false;
        let mut b = 0u8;
        unsafe {
            if (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0 {
                phys_left = true;
            }
            if (GetAsyncKeyState(0x02) as u16 & 0x8000) != 0 {
                phys_right = true;
            }
            if (GetAsyncKeyState(0x04) as u16 & 0x8000) != 0 {
                b |= 0x04;
            }
            if (GetAsyncKeyState(0x05) as u16 & 0x8000) != 0 {
                b |= 0x08;
            }
            if (GetAsyncKeyState(0x06) as u16 & 0x8000) != 0 {
                b |= 0x10;
            }
        }
        (phys_left, phys_right, b)
    };
    let mut mouse_up_flags = 0u32;
    if phys_left_up {
        mouse_up_flags |= MOUSEEVENTF_LEFTUP;
    }
    if phys_right_up {
        mouse_up_flags |= MOUSEEVENTF_RIGHTUP;
    }
    if (held_btns & 0x04) != 0 {
        mouse_up_flags |= MOUSEEVENTF_MIDDLEUP;
    }
    if mouse_up_flags != 0 {
        batch.push(INPUT {
            r#type: INPUT_MOUSE,
            u: INPUT_UNION {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouse_data: 0,
                    dw_flags: mouse_up_flags,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        });
    }
    if (held_btns & 0x08) != 0 {
        batch.push(INPUT {
            r#type: INPUT_MOUSE,
            u: INPUT_UNION {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouse_data: 1,
                    dw_flags: MOUSEEVENTF_XUP,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        });
    }
    if (held_btns & 0x10) != 0 {
        batch.push(INPUT {
            r#type: INPUT_MOUSE,
            u: INPUT_UNION {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouse_data: 2,
                    dw_flags: MOUSEEVENTF_XUP,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        });
    }
    send_inputs(&batch)
}

/// Unconditionally releases all held Win32 keyboard modifiers (`Ctrl`, `Shift`, `Alt`, `Win`)
/// and mouse buttons (`docs/11` §8.4).
pub fn release_all_modifiers() {
    if IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
        && !IN_BOUND_DESKTOP_INPUT_THREAD.with(|c| c.get())
        && !cfg!(test)
        && let Some(mon) = list_monitors().into_iter().next()
    {
        let mut st = DesktopInputState::default();
        let _ = dispatch_via_system_desktop_input_worker(&mon, &mut st, &KrpInputPacket::ReleaseAll);
        return;
    }
    enter_per_monitor_dpi_v2_thread();
    if !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) && is_secure_desktop_active_cached() {
        if let Some(mon) = list_monitors().into_iter().next() {
            let _ =
                crate::win_service::uac_bridge_dispatch_input(&mon, &KrpInputPacket::ReleaseAll);
        }
        let _ = release_all_modifiers_with_state(None);
        return;
    }
    if !release_all_modifiers_with_state(None) && !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
    {
        WIN_SECURE_DESK_CACHE_MS.store(0, Ordering::Relaxed);
        if let Some(mon) = list_monitors().into_iter().next()
            && !crate::win_service::uac_bridge_dispatch_input(&mon, &KrpInputPacket::ReleaseAll)
        {
            crate::win_service::nudge_ensure_uac_service_async();
        }
    }
}

/// Converts KRP wheel scroll deltas into Win32 `MOUSEEVENTF_WHEEL` / `MOUSEEVENTF_HWHEEL` `mouseData`:
/// - `line_units == true`: `1.0` line = `120` (`WHEEL_DELTA`),
/// - `line_units == false`: `1.0` pixel/detent unit = `1` (`dy = -120.0` -> `-120` = 1 notch down,
///   eliminating the previous 3x vertical over-amplification),
/// - Negates `dx` for `MOUSEEVENTF_HWHEEL` because Win32 `MOUSEEVENTF_HWHEEL > 0` scrolls RIGHT
///   whereas KRP wire `dx` uses `-deltaX` (`dx < 0` = scroll RIGHT).
fn compute_windows_wheel_deltas(
    line_units: bool,
    dx: f32,
    dy: f32,
) -> (Option<i32>, Option<i32>) {
    let scale = if line_units { 120.0_f32 } else { 1.0_f32 };
    let v_delta = if dy.is_finite() && dy.abs() > 0.01 {
        let r = (dy * scale).round() as i32;
        Some(if r != 0 {
            r
        } else if dy > 0.0 {
            1
        } else {
            -1
        })
    } else {
        None
    };
    let h_delta = if dx.is_finite() && dx.abs() > 0.01 {
        let neg_dx = -dx;
        let r = (neg_dx * scale).round() as i32;
        Some(if r != 0 {
            r
        } else if neg_dx > 0.0 {
            1
        } else {
            -1
        })
    } else {
        None
    };
    (v_delta, h_delta)
}

#[derive(Clone, Copy, Default)]
struct WinWheelTargetInfo {
    quantize_120: bool,
    direct_post_child_hwnd: *mut c_void,
}

fn classify_win_wheel_hwnd_uncached(hwnd: *mut c_void, root: *mut c_void) -> u32 {
    if hwnd.is_null() {
        return 0;
    }
    let hit_cls = win_hwnd_class_name(hwnd);
    if super::is_windows_android_emulator_window_class(&hit_cls) {
        return 2;
    }
    if super::is_windows_vm_guest_window_class(&hit_cls) {
        return 1;
    }
    if !root.is_null() && root != hwnd {
        let root_cls = win_hwnd_class_name(root);
        if super::is_windows_android_emulator_window_class(&root_cls) {
            return 2;
        }
        if super::is_windows_vm_guest_window_class(&root_cls) {
            return 1;
        }
    }
    let hit_exe = win_hwnd_exe_basename(hwnd);
    if super::is_windows_android_emulator_process_name(&hit_exe) {
        return 2;
    }
    if super::is_windows_vm_guest_process_name(&hit_exe) {
        return 1;
    }
    if !root.is_null() && root != hwnd {
        let root_exe = win_hwnd_exe_basename(root);
        if super::is_windows_android_emulator_process_name(&root_exe) {
            return 2;
        }
        if super::is_windows_vm_guest_process_name(&root_exe) {
            return 1;
        }
    }
    0
}

fn classify_win_wheel_hwnd_cached_with(
    hwnd: *mut c_void,
    root: *mut c_void,
    cache_hwnd: &std::sync::atomic::AtomicUsize,
    cache_root: &std::sync::atomic::AtomicUsize,
    cache_ms: &std::sync::atomic::AtomicU64,
    cache_kind: &std::sync::atomic::AtomicU32,
) -> u32 {
    if hwnd.is_null() {
        return 0;
    }
    let hwnd_key = hwnd as usize;
    let root_key = root as usize;
    let now_ms = win_monotonic_ms();
    let prev_ms = cache_ms.load(Ordering::Acquire);
    if prev_ms > 0
        && now_ms.saturating_sub(prev_ms) < 400
        && cache_hwnd.load(Ordering::Acquire) == hwnd_key
        && cache_root.load(Ordering::Acquire) == root_key
    {
        return cache_kind.load(Ordering::Acquire);
    }
    let kind = classify_win_wheel_hwnd_uncached(hwnd, root);
    cache_hwnd.store(hwnd_key, Ordering::Release);
    cache_root.store(root_key, Ordering::Release);
    cache_kind.store(kind, Ordering::Release);
    cache_ms.store(now_ms.max(1), Ordering::Release);
    kind
}

fn win_mouse_wheel_routes_to_mouse_pos_cached() -> bool {
    const SPI_GETMOUSEWHEELROUTING: u32 = 0x201C;
    const MOUSEWHEEL_ROUTING_MOUSE_POS: u32 = 2;
    let now_ms = win_monotonic_ms();
    let prev_ms = WIN_WHEEL_ROUTING_CACHE_MS.load(Ordering::Acquire);
    if prev_ms > 0 && now_ms.saturating_sub(prev_ms) < 2_000 {
        return WIN_WHEEL_ROUTING_MOUSE_POS.load(Ordering::Acquire);
    }
    let mut routing: u32 = 0;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETMOUSEWHEELROUTING,
            0,
            (&mut routing as *mut u32).cast::<c_void>(),
            0,
        )
    };
    let routes_to_mouse_pos = ok != 0 && routing == MOUSEWHEEL_ROUTING_MOUSE_POS;
    WIN_WHEEL_ROUTING_MOUSE_POS.store(routes_to_mouse_pos, Ordering::Release);
    WIN_WHEEL_ROUTING_CACHE_MS.store(now_ms.max(1), Ordering::Release);
    routes_to_mouse_pos
}

fn inspect_win_wheel_target(pt: Option<POINT>) -> WinWheelTargetInfo {
    const GA_ROOT: u32 = 2;
    unsafe {
        let hit = pt.map(|p| WindowFromPoint(p)).unwrap_or(ptr::null_mut());
        let root_hit = if !hit.is_null() {
            let r = GetAncestor(hit, GA_ROOT);
            if r.is_null() { hit } else { r }
        } else {
            ptr::null_mut()
        };
        let mut kind = classify_win_wheel_hwnd_cached_with(
            hit,
            root_hit,
            &WIN_WHEEL_TARGET_CACHE_HWND,
            &WIN_WHEEL_TARGET_CACHE_ROOT,
            &WIN_WHEEL_TARGET_CACHE_MS,
            &WIN_WHEEL_TARGET_CACHE_KIND,
        );
        if kind == 0 {
            let fg = GetForegroundWindow();
            if !fg.is_null() && fg != hit && fg != root_hit {
                let root_fg = {
                    let r = GetAncestor(fg, GA_ROOT);
                    if r.is_null() { fg } else { r }
                };
                kind = classify_win_wheel_hwnd_cached_with(
                    fg,
                    root_fg,
                    &WIN_WHEEL_FG_CACHE_HWND,
                    &WIN_WHEEL_FG_CACHE_ROOT,
                    &WIN_WHEEL_FG_CACHE_MS,
                    &WIN_WHEEL_FG_CACHE_KIND,
                );
            }
            if kind == 0 && is_foreground_or_focus_vm_guest_window_cached() {
                kind = 1;
            }
        }
        let mut direct_post_child_hwnd = ptr::null_mut();
        if kind == 2
            && !hit.is_null()
            && !root_hit.is_null()
            && hit != root_hit
            && !win_mouse_wheel_routes_to_mouse_pos_cached()
        {
            let fg = GetForegroundWindow();
            let root_fg = if !fg.is_null() {
                let r = GetAncestor(fg, GA_ROOT);
                if r.is_null() { fg } else { r }
            } else {
                ptr::null_mut()
            };
            let (_, focus) = query_gui_thread_active_and_focus_hwnds(0);
            if root_fg == root_hit
                && focus != hit
                && (focus.is_null() || IsChild(hit, focus) == 0)
            {
                direct_post_child_hwnd = hit;
            }
        }
        WinWheelTargetInfo {
            quantize_120: kind != 0,
            direct_post_child_hwnd,
        }
    }
}

fn make_unicode_input(unit: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        u: INPUT_UNION {
            ki: KEYBDINPUT {
                w_vk: 0,
                w_scan: unit,
                dw_flags: if key_up {
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_UNICODE
                },
                time: 0,
                dw_extra_info: crate::desktop_host::KUKU_SYNTHETIC_WIN_EXTRA_INFO,
            },
        },
    }
}

/// Segments `TextCommit` text into `SendInput` chunks of at most `16` UTF-16 code units (`<= 32`
/// `INPUT` structs per chunk), preserving surrogate pairs intact in `[hi_down, lo_down, lo_up, hi_up]`
/// order and isolating `VK_RETURN` (`\n`), `VK_TAB` (`\t`), and `VK_BACK` (`\x08` / `\x7f`).
#[cfg(test)]
fn build_win_text_commit_chunks(text: &str) -> (usize, bool, Vec<Vec<INPUT>>) {
    build_win_text_commit_chunks_with_cap(text, 16)
}

fn build_win_text_commit_chunks_with_cap(
    text: &str,
    max_units_per_chunk: usize,
) -> (usize, bool, Vec<Vec<INPUT>>) {
    let max_chunk_utf16_units = max_units_per_chunk.clamp(1, 16);
    let mut chunks: Vec<Vec<INPUT>> = Vec::new();
    let mut cur_chunk: Vec<INPUT> = Vec::with_capacity(max_chunk_utf16_units * 2);
    let mut cur_units = 0usize;
    let mut total_units = 0usize;
    let mut has_ctrl_vk = false;

    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' && chars.peek() == Some(&'\n') {
            let _ = chars.next();
        }
        let ctrl_vk = match ch {
            '\r' | '\n' => Some((0x0Du16, 0x28u16)), // VK_RETURN
            '\t' => Some((0x09, 0x2B)),              // VK_TAB
            '\x08' | '\x7f' => Some((0x08, 0x2A)),   // VK_BACK
            _ => None,
        };
        if let Some((vk, hid)) = ctrl_vk {
            has_ctrl_vk = true;
            if !cur_chunk.is_empty() {
                chunks.push(std::mem::take(&mut cur_chunk));
                cur_units = 0;
            }
            total_units += 1;
            chunks.push(vec![
                make_vk_input(vk, hid, true),
                make_vk_input(vk, hid, false),
            ]);
            continue;
        }

        let mut u16_buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut u16_buf);
        if cur_units + encoded.len() > max_chunk_utf16_units && !cur_chunk.is_empty() {
            chunks.push(std::mem::take(&mut cur_chunk));
            cur_units = 0;
        }
        if encoded.len() == 2 {
            let (hi, lo) = (encoded[0], encoded[1]);
            cur_chunk.push(make_unicode_input(hi, false));
            cur_chunk.push(make_unicode_input(lo, false));
            cur_chunk.push(make_unicode_input(lo, true));
            cur_chunk.push(make_unicode_input(hi, true));
        } else {
            let u = encoded[0];
            cur_chunk.push(make_unicode_input(u, false));
            cur_chunk.push(make_unicode_input(u, true));
        }
        cur_units += encoded.len();
        total_units += encoded.len();
    }
    if !cur_chunk.is_empty() {
        chunks.push(cur_chunk);
    }
    (total_units, has_ctrl_vk, chunks)
}

fn hwnd_class_requires_text_pacing(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut buf = [0u16; 96];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    super::is_windows_paced_text_window_class(&cls)
}

/// Builds `SendInput` chunks for hypervisor guest windows (e.g. VMware Workstation `MKSEmbedded` /
/// `VMUIFrame`), translating printable ASCII via foreground-thread `GetKeyboardLayout` +
/// `VkKeyScanExW` into real VK/scancode key events (accounting for `CapsLock` and Ctrl/AltGr
/// chords) because VMware MKS ignores `KEYEVENTF_UNICODE` (`VK_PACKET`) events.
fn build_win_vm_text_commit_chunks(text: &str, focus_hwnd: *mut c_void) -> (usize, bool, Vec<Vec<INPUT>>) {
    const MAX_CHUNK_INPUTS: usize = 32;
    let mut chunks: Vec<Vec<INPUT>> = Vec::new();
    let mut cur_chunk: Vec<INPUT> = Vec::with_capacity(MAX_CHUNK_INPUTS);
    let mut total_units = 0usize;
    let mut has_ctrl_vk = false;
    let hkl = unsafe { foreground_keyboard_layout(focus_hwnd) };
    let caps_lock_on = unsafe { (GetKeyState(0x14) & 1) != 0 };

    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' && chars.peek() == Some(&'\n') {
            let _ = chars.next();
        }
        let ctrl_vk = match ch {
            '\r' | '\n' => Some((0x0Du16, 0x28u16)), // VK_RETURN
            '\t' => Some((0x09, 0x2B)),              // VK_TAB
            '\x08' | '\x7f' => Some((0x08, 0x2A)),   // VK_BACK
            _ => None,
        };
        if let Some((vk, hid)) = ctrl_vk {
            has_ctrl_vk = true;
            if !cur_chunk.is_empty() {
                chunks.push(std::mem::take(&mut cur_chunk));
            }
            total_units += 1;
            chunks.push(vec![
                make_vk_input(vk, hid, true),
                make_vk_input(vk, hid, false),
            ]);
            continue;
        }

        if ch.is_ascii() && (0x20..=0x7E).contains(&(ch as u32)) {
            let vk_scan = unsafe { VkKeyScanExW(ch as u16, hkl) };
            let vk = (vk_scan & 0xFF) as u16;
            let shift_state = (vk_scan >> 8) & 0xFF;
            if vk_scan != -1 && vk != 0 && (shift_state & !0x07) == 0 {
                let mut need_shift = (shift_state & 0x01) != 0;
                if caps_lock_on && ch.is_ascii_alphabetic() {
                    need_shift = !need_shift;
                }
                let need_ctrl = (shift_state & 0x02) != 0;
                let need_alt = (shift_state & 0x04) != 0;
                let needed_inputs =
                    2 + usize::from(need_shift) * 2 + usize::from(need_ctrl) * 2 + usize::from(need_alt) * 2;
                if cur_chunk.len() + needed_inputs > MAX_CHUNK_INPUTS && !cur_chunk.is_empty() {
                    chunks.push(std::mem::take(&mut cur_chunk));
                }
                if need_ctrl {
                    cur_chunk.push(make_vk_input(0xA2, 0xE0, true)); // LCtrl down
                }
                if need_alt {
                    cur_chunk.push(make_vk_input(0xA4, 0xE2, true)); // LAlt down
                }
                if need_shift {
                    cur_chunk.push(make_vk_input(0xA0, 0xE1, true)); // LShift down
                }
                cur_chunk.push(make_vk_input(vk, 0, true));
                cur_chunk.push(make_vk_input(vk, 0, false));
                if need_shift {
                    cur_chunk.push(make_vk_input(0xA0, 0xE1, false)); // LShift up
                }
                if need_alt {
                    cur_chunk.push(make_vk_input(0xA4, 0xE2, false)); // LAlt up
                }
                if need_ctrl {
                    cur_chunk.push(make_vk_input(0xA2, 0xE0, false)); // LCtrl up
                }
                total_units += 1;
                continue;
            }
        }

        let mut u16_buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut u16_buf);
        let needed_inputs = encoded.len() * 2;
        if cur_chunk.len() + needed_inputs > MAX_CHUNK_INPUTS && !cur_chunk.is_empty() {
            chunks.push(std::mem::take(&mut cur_chunk));
        }
        if encoded.len() == 2 {
            let (hi, lo) = (encoded[0], encoded[1]);
            cur_chunk.push(make_unicode_input(hi, false));
            cur_chunk.push(make_unicode_input(lo, false));
            cur_chunk.push(make_unicode_input(lo, true));
            cur_chunk.push(make_unicode_input(hi, true));
        } else {
            let u = encoded[0];
            cur_chunk.push(make_unicode_input(u, false));
            cur_chunk.push(make_unicode_input(u, true));
        }
        total_units += encoded.len();
    }
    if !cur_chunk.is_empty() {
        chunks.push(cur_chunk);
    }
    (total_units, has_ctrl_vk, chunks)
}

fn hwnd_is_vm_guest_class(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut buf = [0u16; 96];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    super::is_windows_vm_guest_window_class(&cls)
}

fn hwnd_uses_vk_ascii_text_commit(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut buf = [0u16; 96];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    super::is_windows_vk_ascii_text_window_class(&cls)
}

fn inspect_foreground_for_text_commit() -> (*mut c_void, bool, bool) {
    unsafe {
        const GA_ROOT: u32 = 2;
        let fg = GetForegroundWindow();
        let mut gti: GUITHREADINFO = zeroed();
        gti.cb_size = size_of::<GUITHREADINFO>() as u32;
        let focus = if GetGUIThreadInfo(0, &mut gti) != 0 && !gti.hwnd_focus.is_null() {
            gti.hwnd_focus
        } else {
            fg
        };
        let paced = hwnd_class_requires_text_pacing(fg)
            || (focus != fg && hwnd_class_requires_text_pacing(focus));
        let root = if !fg.is_null() {
            let r = GetAncestor(fg, GA_ROOT);
            if r.is_null() { fg } else { r }
        } else {
            ptr::null_mut()
        };
        let use_vk_ascii = hwnd_uses_vk_ascii_text_commit(fg)
            || (focus != fg && hwnd_uses_vk_ascii_text_commit(focus))
            || (root != fg && hwnd_uses_vk_ascii_text_commit(root))
            || (!focus.is_null() && IsWindowUnicode(focus) == 0)
            || is_foreground_or_focus_vm_guest_window_cached();
        (focus, paced, use_vk_ascii)
    }
}

struct ScopedWinImeSuspend {
    ime_wnd: *mut c_void,
}

impl ScopedWinImeSuspend {
    fn try_suspend(focus_hwnd: *mut c_void) -> Option<Self> {
        if focus_hwnd.is_null() {
            return None;
        }
        type ImmGetDefaultImeWndFn = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
        static IMM_DEFAULT_WND_FN: std::sync::OnceLock<Option<ImmGetDefaultImeWndFn>> =
            std::sync::OnceLock::new();
        let get_ime_wnd = (*IMM_DEFAULT_WND_FN.get_or_init(|| unsafe {
            let dll = wide_z("imm32.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            let proc = GetProcAddress(hmod, c"ImmGetDefaultIMEWnd".as_ptr());
            if proc.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*const c_void, ImmGetDefaultImeWndFn>(proc))
            }
        }))?;

        const WM_IME_CONTROL: u32 = 0x0283;
        const IMC_GETOPENSTATUS: usize = 0x0005;
        const IMC_SETOPENSTATUS: usize = 0x0006;
        const SMTO_ABORTIFHUNG: u32 = 0x0002;

        unsafe {
            let ime_wnd = get_ime_wnd(focus_hwnd);
            if ime_wnd.is_null() {
                return None;
            }
            let mut is_open: usize = 0;
            if SendMessageTimeoutW(
                ime_wnd,
                WM_IME_CONTROL,
                IMC_GETOPENSTATUS,
                0,
                SMTO_ABORTIFHUNG,
                40,
                &mut is_open,
            ) == 0
                || is_open == 0
            {
                return None;
            }
            let mut dummy: usize = 0;
            let _ = SendMessageTimeoutW(
                ime_wnd,
                WM_IME_CONTROL,
                IMC_SETOPENSTATUS,
                0,
                SMTO_ABORTIFHUNG,
                40,
                &mut dummy,
            );
            Some(Self { ime_wnd })
        }
    }
}

impl Drop for ScopedWinImeSuspend {
    fn drop(&mut self) {
        const WM_IME_CONTROL: u32 = 0x0283;
        const IMC_SETOPENSTATUS: usize = 0x0006;
        const SMTO_ABORTIFHUNG: u32 = 0x0002;
        let mut dummy: usize = 0;
        unsafe {
            let _ = SendMessageTimeoutW(
                self.ime_wnd,
                WM_IME_CONTROL,
                IMC_SETOPENSTATUS,
                1,
                SMTO_ABORTIFHUNG,
                40,
                &mut dummy,
            );
        }
    }
}

unsafe fn foreground_keyboard_layout(hwnd: *mut c_void) -> *mut c_void {
    let tid = if !hwnd.is_null() {
        unsafe { GetWindowThreadProcessId(hwnd, ptr::null_mut()) }
    } else {
        0
    };
    unsafe { GetKeyboardLayout(tid) }
}

unsafe fn pid_is_vm_guest_process(pid: u32) -> bool {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    if pid == 0 {
        return false;
    }
    let hproc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if hproc.is_null() {
        return false;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len) };
    unsafe {
        let _ = CloseHandle(hproc);
    }
    if ok == 0 || len == 0 {
        return false;
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    let basename = full.rsplit(['\\', '/']).next().unwrap_or("");
    super::is_windows_vm_guest_process_name(basename)
}

fn is_foreground_or_focus_vm_guest_window_cached() -> bool {
    if cfg!(test) {
        return false;
    }
    unsafe {
        const GA_ROOT: u32 = 2;
        const GA_ROOTOWNER: u32 = 3;
        let fg = GetForegroundWindow();
        let mut gti: GUITHREADINFO = zeroed();
        gti.cb_size = size_of::<GUITHREADINFO>() as u32;
        let focus = if GetGUIThreadInfo(0, &mut gti) != 0 && !gti.hwnd_focus.is_null() {
            gti.hwnd_focus
        } else {
            fg
        };
        let fg_key = fg as usize;
        let focus_key = focus as usize;
        let now_ms = win_monotonic_ms();
        let prev_ms = WIN_VM_GUEST_CACHE_MS.load(Ordering::Acquire);
        if prev_ms > 0
            && now_ms.saturating_sub(prev_ms) < 400
            && WIN_VM_GUEST_CACHE_FG.load(Ordering::Acquire) == fg_key
            && WIN_VM_GUEST_CACHE_FOCUS.load(Ordering::Acquire) == focus_key
        {
            return WIN_VM_GUEST_CACHE_VAL.load(Ordering::Acquire);
        }
        let root_fg = if !fg.is_null() {
            let r = GetAncestor(fg, GA_ROOT);
            if r.is_null() { fg } else { r }
        } else {
            ptr::null_mut()
        };
        let root_owner_fg = if !fg.is_null() {
            let r = GetAncestor(fg, GA_ROOTOWNER);
            if r.is_null() { fg } else { r }
        } else {
            ptr::null_mut()
        };
        let root_focus = if !focus.is_null() && focus != fg {
            let r = GetAncestor(focus, GA_ROOT);
            if r.is_null() { focus } else { r }
        } else {
            ptr::null_mut()
        };
        let root_owner_focus = if !focus.is_null() && focus != fg {
            let r = GetAncestor(focus, GA_ROOTOWNER);
            if r.is_null() { focus } else { r }
        } else {
            ptr::null_mut()
        };
        let mut is_vm_guest = hwnd_is_vm_guest_class(fg)
            || (focus != fg && hwnd_is_vm_guest_class(focus))
            || (root_fg != fg && hwnd_is_vm_guest_class(root_fg))
            || (root_owner_fg != fg
                && root_owner_fg != root_fg
                && hwnd_is_vm_guest_class(root_owner_fg))
            || (!root_focus.is_null()
                && root_focus != focus
                && root_focus != root_fg
                && root_focus != root_owner_fg
                && hwnd_is_vm_guest_class(root_focus))
            || (!root_owner_focus.is_null()
                && root_owner_focus != focus
                && root_owner_focus != root_focus
                && root_owner_focus != root_fg
                && root_owner_focus != root_owner_fg
                && hwnd_is_vm_guest_class(root_owner_focus));
        if !is_vm_guest {
            let mut fg_pid: u32 = 0;
            if !fg.is_null() {
                GetWindowThreadProcessId(fg, &mut fg_pid);
            }
            if fg_pid != 0 && pid_is_vm_guest_process(fg_pid) {
                is_vm_guest = true;
            } else if !focus.is_null() && focus != fg {
                let mut focus_pid: u32 = 0;
                GetWindowThreadProcessId(focus, &mut focus_pid);
                if focus_pid != 0 && focus_pid != fg_pid && pid_is_vm_guest_process(focus_pid) {
                    is_vm_guest = true;
                }
            }
        }
        WIN_VM_GUEST_CACHE_FG.store(fg_key, Ordering::Release);
        WIN_VM_GUEST_CACHE_FOCUS.store(focus_key, Ordering::Release);
        WIN_VM_GUEST_CACHE_VAL.store(is_vm_guest, Ordering::Release);
        WIN_VM_GUEST_CACHE_MS.store(now_ms.max(1), Ordering::Release);
        is_vm_guest
    }
}

fn make_vk_input(vk: u16, hid_usage: u16, pressed: bool) -> INPUT {
    const MAPVK_VK_TO_VSC: u32 = 0;
    const MAPVK_VK_TO_VSC_EX: u32 = 4;
    const VK_PAUSE: u16 = 0x13;
    let mapped = unsafe {
        let fg = GetForegroundWindow();
        let mut gti: GUITHREADINFO = zeroed();
        gti.cb_size = size_of::<GUITHREADINFO>() as u32;
        let layout_hwnd = if GetGUIThreadInfo(0, &mut gti) != 0 && !gti.hwnd_focus.is_null() {
            gti.hwnd_focus
        } else {
            fg
        };
        let target_hkl = foreground_keyboard_layout(layout_hwnd);
        let ex = if !target_hkl.is_null() {
            MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC_EX, target_hkl)
        } else {
            0
        };
        if ex != 0 {
            ex
        } else {
            let legacy = if !target_hkl.is_null() {
                MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC, target_hkl)
            } else {
                0
            };
            if legacy != 0 {
                legacy
            } else {
                let ex_default = MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX);
                if ex_default != 0 {
                    ex_default
                } else {
                    MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC)
                }
            }
        }
    };
    let prefix = mapped >> 8;
    let scan = (mapped & 0xFF) as u16;
    let mut flags = if pressed { 0 } else { KEYEVENTF_KEYUP };
    if super::is_windows_extended_vk(vk, hid_usage) || prefix == 0xE0 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let skip_scancode = vk == VK_PAUSE || prefix == 0xE1;
    let (w_vk, dw_flags) =
        if scan != 0 && !skip_scancode && is_foreground_or_focus_vm_guest_window_cached() {
            // VMware MKS (`MKSEmbedded` / `mkssandbox.exe`) requires hardware scancodes; keep
            // `w_vk: vk` alongside `KEYEVENTF_SCANCODE` for compatibility with VMware 26H1+.
            (vk, flags | KEYEVENTF_SCANCODE)
        } else {
            (vk, flags)
        };
    INPUT {
        r#type: INPUT_KEYBOARD,
        u: INPUT_UNION {
            ki: KEYBDINPUT {
                w_vk,
                w_scan: scan,
                dw_flags,
                time: 0,
                dw_extra_info: crate::desktop_host::KUKU_SYNTHETIC_WIN_EXTRA_INFO,
            },
        },
    }
}

fn send_vk_tap(vk: u16) -> bool {
    if cfg!(test) {
        return true;
    }
    send_inputs(&[make_vk_input(vk, 0, true), make_vk_input(vk, 0, false)])
}

fn send_vk_chord(vks: &[u16]) -> bool {
    if cfg!(test) {
        return true;
    }
    let mut batch = Vec::with_capacity(vks.len() * 2);
    for &vk in vks {
        batch.push(make_vk_input(vk, 0, true));
    }
    for &vk in vks.iter().rev() {
        batch.push(make_vk_input(vk, 0, false));
    }
    send_inputs(&batch)
}

struct WinStdCursorsState {
    table: [(usize, CursorShapeKind); 26],
    last_refresh_ms: u64,
}

static WIN_STD_CURSORS_STATE: std::sync::OnceLock<std::sync::Mutex<WinStdCursorsState>> =
    std::sync::OnceLock::new();
type WinCursorLru = std::collections::VecDeque<(usize, CursorShapeSync, bool, u64)>;
static WIN_LAST_CURSOR_CACHE: std::sync::OnceLock<std::sync::Mutex<WinCursorLru>> =
    std::sync::OnceLock::new();
static WIN_CURSOR_CLOAKED_FLAG: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_BUSY_CURSOR_STATE: std::sync::OnceLock<std::sync::Mutex<(u64, CursorShapeKind)>> =
    std::sync::OnceLock::new();
static WIN_LAST_REMOTE_MOUSE_MOVE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_REMOTE_MOUSE_DIST_PX: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_LAST_REMOTE_KEY_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static WIN_LAST_REMOTE_MOUSE_ABS_PX: std::sync::Mutex<Option<(i32, i32)>> =
    std::sync::Mutex::new(None);
static WIN_SMART_RELATIVE_DETECTOR: std::sync::OnceLock<
    std::sync::Mutex<super::WinSmartRelativeCursorDetector>,
> = std::sync::OnceLock::new();
type WinCursorPointInferCache = (i32, i32, u64, Option<CursorShapeKind>);
static WIN_CURSOR_POINT_INFER_CACHE: std::sync::OnceLock<
    std::sync::Mutex<WinCursorPointInferCache>,
> = std::sync::OnceLock::new();

fn load_win_std_cursors_table() -> [(usize, CursorShapeKind); 26] {
    unsafe {
        [
            (LoadCursorW(ptr::null_mut(), 32512) as usize, CursorShapeKind::Default),    // IDC_ARROW
            (LoadCursorW(ptr::null_mut(), 32649) as usize, CursorShapeKind::Pointer),    // IDC_HAND
            (LoadCursorW(ptr::null_mut(), 32513) as usize, CursorShapeKind::Text),       // IDC_IBEAM
            (LoadCursorW(ptr::null_mut(), 32515) as usize, CursorShapeKind::Crosshair),  // IDC_CROSS
            (LoadCursorW(ptr::null_mut(), 32646) as usize, CursorShapeKind::Grab),       // IDC_SIZEALL
            (LoadCursorW(ptr::null_mut(), 32640) as usize, CursorShapeKind::Grab),       // IDC_SIZE
            (LoadCursorW(ptr::null_mut(), 32644) as usize, CursorShapeKind::EwResize),   // IDC_SIZEWE
            (LoadCursorW(ptr::null_mut(), 32645) as usize, CursorShapeKind::NsResize),   // IDC_SIZENS
            (LoadCursorW(ptr::null_mut(), 32642) as usize, CursorShapeKind::NwseResize), // IDC_SIZENWSE
            (LoadCursorW(ptr::null_mut(), 32643) as usize, CursorShapeKind::NeswResize), // IDC_SIZENESW
            (LoadCursorW(ptr::null_mut(), 32648) as usize, CursorShapeKind::NotAllowed), // IDC_NO
            (LoadCursorW(ptr::null_mut(), 32514) as usize, CursorShapeKind::Wait),       // IDC_WAIT
            (LoadCursorW(ptr::null_mut(), 32650) as usize, CursorShapeKind::Progress),   // IDC_APPSTARTING
            (LoadCursorW(ptr::null_mut(), 32651) as usize, CursorShapeKind::Pointer),    // IDC_HELP
            (LoadCursorW(ptr::null_mut(), 32516) as usize, CursorShapeKind::NsResize),   // IDC_UPARROW
            (LoadCursorW(ptr::null_mut(), 32631) as usize, CursorShapeKind::Default),    // OCR_PEN / HandWriting
            (LoadCursorW(ptr::null_mut(), 32671) as usize, CursorShapeKind::Pointer),    // IDC_PIN
            (LoadCursorW(ptr::null_mut(), 32672) as usize, CursorShapeKind::Pointer),    // IDC_PERSON
            (LoadCursorW(ptr::null_mut(), 32652) as usize, CursorShapeKind::NsResize),   // Autoscroll NS
            (LoadCursorW(ptr::null_mut(), 32653) as usize, CursorShapeKind::EwResize),   // Autoscroll WE
            (LoadCursorW(ptr::null_mut(), 32654) as usize, CursorShapeKind::Grab),       // Autoscroll 4-way
            (LoadCursorW(ptr::null_mut(), 32655) as usize, CursorShapeKind::NsResize),   // Autoscroll N
            (LoadCursorW(ptr::null_mut(), 32656) as usize, CursorShapeKind::NsResize),   // Autoscroll S
            (LoadCursorW(ptr::null_mut(), 32657) as usize, CursorShapeKind::EwResize),   // Autoscroll W
            (LoadCursorW(ptr::null_mut(), 32658) as usize, CursorShapeKind::EwResize),   // Autoscroll E
            (LoadCursorW(ptr::null_mut(), 32663) as usize, CursorShapeKind::Grabbing),   // OLE Drag Hand
        ]
    }
}

fn clear_win_cursor_lru_cache() {
    if let Some(cache) = WIN_LAST_CURSOR_CACHE.get()
        && let Ok(mut q) = cache.lock()
    {
        q.clear();
    }
}

fn invalidate_win_cursor_caches(refresh_std: bool) {
    clear_win_cursor_lru_cache();
    if refresh_std && !WIN_CURSOR_CLOAKED_FLAG.load(Ordering::Acquire) {
        let store = WIN_STD_CURSORS_STATE.get_or_init(|| {
            std::sync::Mutex::new(WinStdCursorsState {
                table: load_win_std_cursors_table(),
                last_refresh_ms: win_monotonic_ms(),
            })
        });
        if let Ok(mut guard) = store.lock() {
            guard.table = load_win_std_cursors_table();
            guard.last_refresh_ms = win_monotonic_ms();
        }
    }
}

fn lookup_win_std_cursor(hc_key: usize, allow_refresh: bool) -> Option<CursorShapeKind> {
    let store = WIN_STD_CURSORS_STATE.get_or_init(|| {
        std::sync::Mutex::new(WinStdCursorsState {
            table: load_win_std_cursors_table(),
            last_refresh_ms: win_monotonic_ms(),
        })
    });
    let mut table_changed = false;
    let found = {
        let Ok(mut guard) = store.lock() else {
            return None;
        };
        if hc_key == 0 {
            return None;
        }
        if let Some(shape) = guard
            .table
            .iter()
            .find_map(|&(k, s)| (k != 0 && k == hc_key).then_some(s))
        {
            Some(shape)
        } else if allow_refresh {
            let now_ms = win_monotonic_ms();
            if now_ms.saturating_sub(guard.last_refresh_ms) >= 500 {
                guard.last_refresh_ms = now_ms;
                let fresh = load_win_std_cursors_table();
                if fresh != guard.table {
                    guard.table = fresh;
                    table_changed = true;
                }
                guard
                    .table
                    .iter()
                    .find_map(|&(k, s)| (k != 0 && k == hc_key).then_some(s))
            } else {
                None
            }
        } else {
            None
        }
    };
    if table_changed {
        clear_win_cursor_lru_cache();
    }
    found
}

const WIN_OCR_SLOTS: [u32; 16] = [
    32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650,
    32651, 32631, 32640,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WinCursorCloakMode {
    None,
    Magnification,
    SetSystemCursor,
}

enum WinMagCmd {
    Hide(std::sync::mpsc::SyncSender<bool>),
    Show(std::sync::mpsc::SyncSender<()>),
}

static WIN_BLANK_CURSOR_MASTER: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static WIN_CURSOR_CLOAKED_MODE: std::sync::Mutex<WinCursorCloakMode> =
    std::sync::Mutex::new(WinCursorCloakMode::None);
static WIN_MAG_TX: std::sync::Mutex<Option<std::sync::mpsc::Sender<WinMagCmd>>> =
    std::sync::Mutex::new(None);
static WIN_CURSOR_WATCHDOG_CHILD: std::sync::OnceLock<std::sync::Mutex<Option<std::process::Child>>> =
    std::sync::OnceLock::new();
static WIN_HEADLESS_MOUSEKEYS_ORIG_FLAGS: std::sync::Mutex<Option<u32>> =
    std::sync::Mutex::new(None);
static WIN_HEADLESS_MOUSEKEYS_LAST_TRY_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static LAST_NON_DEFAULT_RESIZE_SHAPE: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(0);

fn win_cursor_cloak_lock_path() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| WIN_USER_DATA_DIR.get().cloned())
        .unwrap_or_else(std::env::temp_dir);
    base.join("KuKuRemote").join("cursor_cloak.lock")
}

fn win_headless_mousekeys_lock_path() -> std::path::PathBuf {
    win_cursor_cloak_lock_path().with_file_name("mouse_keys_virtual.lock")
}

fn parse_headless_mousekeys_lock(raw: &str) -> Option<(u32, u32)> {
    let mut parts = raw.trim().split(':');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let orig_flags = parts.next()?.parse::<u32>().ok()?;
    (pid > 0).then_some((pid, orig_flags))
}

fn compute_headless_mousekeys_active_flags(orig_flags: u32) -> u32 {
    (orig_flags | MKF_MOUSEKEYSON | MKF_AVAILABLE)
        & !(MKF_INDICATOR | MKF_HOTKEYSOUND | MKF_REPLACENUMBERS)
}

fn recover_crashed_headless_mousekeys() {
    let mk_lock_path = win_headless_mousekeys_lock_path();
    let Ok(raw) = std::fs::read_to_string(&mk_lock_path) else {
        return;
    };
    if let Some((pid, orig_flags)) = parse_headless_mousekeys_lock(&raw) {
        if pid != std::process::id() && !is_windows_pid_alive(pid) {
            unsafe {
                let mut mk: WinMouseKeys = zeroed();
                mk.cb_size = size_of::<WinMouseKeys>() as u32;
                if SystemParametersInfoW(
                    SPI_GETMOUSEKEYS,
                    mk.cb_size,
                    (&mut mk as *mut WinMouseKeys).cast(),
                    0,
                ) != 0
                {
                    mk.dw_flags = orig_flags;
                    let _ = SystemParametersInfoW(
                        SPI_SETMOUSEKEYS,
                        mk.cb_size,
                        (&mut mk as *mut WinMouseKeys).cast(),
                        0,
                    );
                }
            }
            let _ = std::fs::remove_file(&mk_lock_path);
        }
    } else {
        let _ = std::fs::remove_file(&mk_lock_path);
    }
}

/// Session-scoped volatile (`fWinIni = 0`) `SPI_SETMOUSEKEYS` virtual pointer activation when a
/// headless Windows + VDD PC has no physical/HID mouse attached (`GetSystemMetrics(SM_MOUSEPRESENT) == 0`).
/// Without a virtual mouse present, `win32kfull` leaves GUI thread queues at `iCursorLevel = -1`,
/// causing `GetCursorInfo` to return `flags = 0` and `h_cursor = NULL`.
fn ensure_headless_virtual_mouse_present(want_active: bool) {
    if IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        return;
    }
    if !want_active {
        WIN_HEADLESS_MOUSEKEYS_LAST_TRY_MS.store(0, Ordering::Relaxed);
        if cfg!(test) {
            return;
        }
        let mut guard = WIN_HEADLESS_MOUSEKEYS_ORIG_FLAGS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(orig_flags) = guard.take() {
            unsafe {
                let mut mk: WinMouseKeys = zeroed();
                mk.cb_size = size_of::<WinMouseKeys>() as u32;
                if SystemParametersInfoW(
                    SPI_GETMOUSEKEYS,
                    mk.cb_size,
                    (&mut mk as *mut WinMouseKeys).cast(),
                    0,
                ) != 0
                {
                    mk.dw_flags = orig_flags;
                    let _ = SystemParametersInfoW(
                        SPI_SETMOUSEKEYS,
                        mk.cb_size,
                        (&mut mk as *mut WinMouseKeys).cast(),
                        0,
                    );
                }
            }
            let _ = std::fs::remove_file(win_headless_mousekeys_lock_path());
        }
        return;
    }

    if cfg!(test) {
        return;
    }
    if unsafe { GetSystemMetrics(SM_MOUSEPRESENT) } != 0 {
        return;
    }
    let now_ms = win_monotonic_ms();
    let last_try = WIN_HEADLESS_MOUSEKEYS_LAST_TRY_MS.load(Ordering::Relaxed);
    if last_try > 0 && now_ms.saturating_sub(last_try) < 2_000 {
        return;
    }
    WIN_HEADLESS_MOUSEKEYS_LAST_TRY_MS.store(now_ms.max(1), Ordering::Relaxed);

    let mut guard = WIN_HEADLESS_MOUSEKEYS_ORIG_FLAGS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        if GetSystemMetrics(SM_MOUSEPRESENT) != 0 {
            return;
        }
        let mut mk: WinMouseKeys = zeroed();
        mk.cb_size = size_of::<WinMouseKeys>() as u32;
        if SystemParametersInfoW(
            SPI_GETMOUSEKEYS,
            mk.cb_size,
            (&mut mk as *mut WinMouseKeys).cast(),
            0,
        ) == 0
        {
            return;
        }
        if let Some(orig_flags) = *guard {
            if (mk.dw_flags & MKF_MOUSEKEYSON) == 0 {
                mk.dw_flags = compute_headless_mousekeys_active_flags(orig_flags);
                let _ = SystemParametersInfoW(
                    SPI_SETMOUSEKEYS,
                    mk.cb_size,
                    (&mut mk as *mut WinMouseKeys).cast(),
                    0,
                );
            }
            return;
        }
        if (mk.dw_flags & MKF_MOUSEKEYSON) == 0 {
            let orig_flags = mk.dw_flags;
            let mk_lock_path = win_headless_mousekeys_lock_path();
            if let Some(parent) = mk_lock_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let pid = std::process::id();
            let _ = std::fs::write(&mk_lock_path, format!("{pid}:{orig_flags}"));
            mk.dw_flags = compute_headless_mousekeys_active_flags(orig_flags);
            if SystemParametersInfoW(
                SPI_SETMOUSEKEYS,
                mk.cb_size,
                (&mut mk as *mut WinMouseKeys).cast(),
                0,
            ) != 0
            {
                *guard = Some(orig_flags);
            } else {
                let _ = std::fs::remove_file(&mk_lock_path);
            }
        }
    }
}

fn is_windows_pid_alive(pid: u32) -> bool {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_ACCESS_DENIED: u32 = 5;
    if pid == 0 {
        return false;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == STILL_ACTIVE
    }
}

fn kill_win_cursor_cloak_watchdog() {
    if let Some(lk) = WIN_CURSOR_WATCHDOG_CHILD.get()
        && let Ok(mut g) = lk.lock()
        && let Some(mut child) = g.take()
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn spawn_win_cursor_cloak_watchdog(lock_path: &std::path::Path, pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let store = WIN_CURSOR_WATCHDOG_CHILD.get_or_init(|| std::sync::Mutex::new(None));
    let Ok(mut g) = store.lock() else {
        return;
    };
    if let Some(ref mut existing) = *g
        && matches!(existing.try_wait(), Ok(None))
    {
        return;
    }
    let escaped_lock = lock_path.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$p=Get-Process -Id {pid} -ErrorAction SilentlyContinue;if($p){{$p.WaitForExit()}};if(Test-Path -LiteralPath '{escaped_lock}'){{$c=Get-Content -LiteralPath '{escaped_lock}' -Raw -ErrorAction SilentlyContinue;if($c -match '^{pid}:'){{try{{Add-Type -TypeDefinition 'using System;using System.Runtime.InteropServices;public class KM{{[DllImport(\"magnification.dll\")]public static extern bool MagInitialize();[DllImport(\"magnification.dll\")]public static extern bool MagUninitialize();[DllImport(\"magnification.dll\")]public static extern bool MagShowSystemCursor(bool s);}}';if([KM]::MagInitialize()){{[KM]::MagShowSystemCursor($true)|Out-Null;[KM]::MagUninitialize()|Out-Null}}}}catch{{}};Add-Type -TypeDefinition 'using System;using System.Runtime.InteropServices;public class K{{[DllImport(\"user32.dll\")]public static extern bool SystemParametersInfo(uint a,uint b,IntPtr c,uint d);}}';[K]::SystemParametersInfo(0x0057,0,[IntPtr]::Zero,0)|Out-Null;Remove-Item -LiteralPath '{escaped_lock}' -Force -ErrorAction SilentlyContinue}}}}"
    );
    if let Ok(child) = std::process::Command::new("powershell.exe")
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        *g = Some(child);
    }
}

pub fn supports_host_cursor_cloak() -> bool {
    true
}

pub fn is_virtual_display_ready() -> bool {
    has_windows_virtual_display_driver()
}

fn win_mag_restore_cursor_once() {
    unsafe {
        let mod_name: Vec<u16> = "Magnification.dll\0".encode_utf16().collect();
        let h_mod = LoadLibraryW(mod_name.as_ptr());
        if h_mod.is_null() {
            return;
        }
        let init_ptr = GetProcAddress(h_mod, c"MagInitialize".as_ptr());
        let uninit_ptr = GetProcAddress(h_mod, c"MagUninitialize".as_ptr());
        let show_ptr = GetProcAddress(h_mod, c"MagShowSystemCursor".as_ptr());
        if !init_ptr.is_null() && !uninit_ptr.is_null() && !show_ptr.is_null() {
            type MagInitFn = unsafe extern "system" fn() -> i32;
            type MagShowFn = unsafe extern "system" fn(i32) -> i32;
            let mag_init = std::mem::transmute::<*const c_void, MagInitFn>(init_ptr);
            let mag_uninit = std::mem::transmute::<*const c_void, MagInitFn>(uninit_ptr);
            let mag_show = std::mem::transmute::<*const c_void, MagShowFn>(show_ptr);
            if mag_init() != 0 {
                let _ = mag_show(1);
                let _ = mag_uninit();
            }
        }
        let _ = FreeLibrary(h_mod);
    }
}

fn ensure_win_mag_worker_sender() -> Option<std::sync::mpsc::Sender<WinMagCmd>> {
    let mut g = WIN_MAG_TX.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(tx) = g.as_ref() {
        return Some(tx.clone());
    }
    let (tx, rx) = std::sync::mpsc::channel::<WinMagCmd>();
    let spawned = std::thread::Builder::new()
        .name("kuku-win-mag-cloak".into())
        .spawn(move || {
            type MagInitFn = unsafe extern "system" fn() -> i32;
            type MagShowFn = unsafe extern "system" fn(i32) -> i32;
            let mut h_mod: *mut c_void = ptr::null_mut();
            let mut fns: Option<(MagInitFn, MagInitFn, MagShowFn)> = None;
            let mut load_attempted = false;
            let mut mag_initialized = false;

            while let Ok(cmd) = rx.recv() {
                match cmd {
                    WinMagCmd::Hide(reply) => {
                        if !load_attempted {
                            load_attempted = true;
                            unsafe {
                                let mod_name: Vec<u16> =
                                    "Magnification.dll\0".encode_utf16().collect();
                                h_mod = LoadLibraryW(mod_name.as_ptr());
                                if !h_mod.is_null() {
                                    let init_ptr =
                                        GetProcAddress(h_mod, c"MagInitialize".as_ptr());
                                    let uninit_ptr =
                                        GetProcAddress(h_mod, c"MagUninitialize".as_ptr());
                                    let show_ptr =
                                        GetProcAddress(h_mod, c"MagShowSystemCursor".as_ptr());
                                    if !init_ptr.is_null()
                                        && !uninit_ptr.is_null()
                                        && !show_ptr.is_null()
                                    {
                                        fns = Some((
                                            std::mem::transmute::<*const c_void, MagInitFn>(
                                                init_ptr,
                                            ),
                                            std::mem::transmute::<*const c_void, MagInitFn>(
                                                uninit_ptr,
                                            ),
                                            std::mem::transmute::<*const c_void, MagShowFn>(
                                                show_ptr,
                                            ),
                                        ));
                                    }
                                }
                            }
                        }
                        let mut ok = false;
                        if let Some((mag_init, _mag_uninit, mag_show)) = fns {
                            if !mag_initialized {
                                mag_initialized = unsafe { mag_init() } != 0;
                            }
                            if mag_initialized {
                                ok = unsafe { mag_show(0) } != 0;
                            }
                        }
                        let _ = reply.send(ok);
                    }
                    WinMagCmd::Show(reply) => {
                        if mag_initialized
                            && let Some((_mag_init, mag_uninit, mag_show)) = fns
                        {
                            let _ = unsafe { mag_show(1) };
                            let _ = unsafe { mag_uninit() };
                            mag_initialized = false;
                        }
                        let _ = reply.send(());
                    }
                }
            }

            if mag_initialized
                && let Some((_mag_init, mag_uninit, mag_show)) = fns
            {
                let _ = unsafe { mag_show(1) };
                let _ = unsafe { mag_uninit() };
            }
            if !h_mod.is_null() {
                let _ = unsafe { FreeLibrary(h_mod) };
            }
        })
        .is_ok();
    if !spawned {
        return None;
    }
    *g = Some(tx.clone());
    Some(tx)
}

fn try_win_mag_hide_cursor() -> bool {
    let Some(tx) = ensure_win_mag_worker_sender() else {
        return false;
    };
    let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
    if tx.send(WinMagCmd::Hide(reply_tx)).is_err() {
        return false;
    }
    reply_rx
        .recv_timeout(std::time::Duration::from_millis(800))
        .unwrap_or(false)
}

fn restore_win_mag_cursor_if_started() {
    let tx_opt = WIN_MAG_TX
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(tx) = tx_opt {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        if tx.send(WinMagCmd::Show(reply_tx)).is_ok() {
            let _ = reply_rx.recv_timeout(std::time::Duration::from_millis(800));
        }
    }
}

pub fn startup_recover_host_cursor_cloak() {
    if cfg!(test) {
        return;
    }
    let lock_path = win_cursor_cloak_lock_path();
    if let Ok(raw) = std::fs::read_to_string(&lock_path) {
        let pid = raw
            .trim()
            .split(':')
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let cur_pid = std::process::id();
        if pid != cur_pid && !is_windows_pid_alive(pid) {
            win_mag_restore_cursor_once();
            unsafe {
                let _ = SystemParametersInfoW(SPI_SETCURSORS, 0, ptr::null_mut(), 0);
            }
            let _ = std::fs::remove_file(&lock_path);
        }
    }
    recover_crashed_headless_mousekeys();
}

pub fn set_host_cursor_hidden(_target_id: &str, hidden: bool) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    // CRITICAL SAFETY: cache default system cursor handles BEFORE any cursor cloak override!
    let _ = lookup_win_std_cursor(0, false);

    let mut mode = WIN_CURSOR_CLOAKED_MODE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let lock_path = win_cursor_cloak_lock_path();

    if hidden {
        if *mode != WinCursorCloakMode::None {
            return Ok(());
        }
        if let Some(parent) = lock_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let pid = std::process::id();
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = std::fs::write(&lock_path, format!("{pid}:{ts_ms}"));
        spawn_win_cursor_cloak_watchdog(&lock_path, pid);

        // Primary: `Magnification.dll::MagShowSystemCursor(FALSE)` hides BOTH standard OCR
        // system cursors AND custom app cursors while leaving `GetCursorInfo()` intact so the
        // remote controller keeps seeing accurate cursor shapes.
        if try_win_mag_hide_cursor() {
            *mode = WinCursorCloakMode::Magnification;
            WIN_CURSOR_CLOAKED_FLAG.store(true, Ordering::Release);
            invalidate_win_cursor_caches(false);
            return Ok(());
        }

        // Fallback: `SetSystemCursor` across `WIN_OCR_SLOTS` using a properly sized
        // `SM_CXCURSOR x SM_CYCURSOR` monochrome transparent cursor.
        let mut master_guard = WIN_BLANK_CURSOR_MASTER
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *master_guard == 0 {
            const SM_CXCURSOR: i32 = 13;
            const SM_CYCURSOR: i32 = 14;
            let cx = unsafe { GetSystemMetrics(SM_CXCURSOR) }.max(32) as usize;
            let cy = unsafe { GetSystemMetrics(SM_CYCURSOR) }.max(32) as usize;
            let row_bytes = cx.div_ceil(16) * 2;
            let mask_len = row_bytes * cy;
            let and_mask = vec![0xFFu8; mask_len];
            let xor_mask = vec![0x00u8; mask_len];
            let created = unsafe {
                let h_inst = GetModuleHandleW(ptr::null());
                CreateCursor(
                    h_inst,
                    0,
                    0,
                    cx as i32,
                    cy as i32,
                    and_mask.as_ptr().cast(),
                    xor_mask.as_ptr().cast(),
                ) as usize
            };
            if created == 0 {
                let err = unsafe { GetLastError() };
                let _ = std::fs::remove_file(&lock_path);
                kill_win_cursor_cloak_watchdog();
                return Err(format!(
                    "WIN_CURSOR_CLOAK_FAILED: CreateCursor({cx}x{cy}) failed (err={err})"
                ));
            }
            *master_guard = created;
        }
        let master = *master_guard as *mut c_void;
        drop(master_guard);

        let mut applied = 0usize;
        unsafe {
            for ocr_id in WIN_OCR_SLOTS {
                let copy = CopyImage(master, IMAGE_CURSOR, 0, 0, 0);
                if copy.is_null() {
                    continue;
                }
                if SetSystemCursor(copy, ocr_id) != 0 {
                    applied += 1;
                } else {
                    let _ = DestroyCursor(copy);
                }
            }
        }
        if applied == 0 {
            let _ = std::fs::remove_file(&lock_path);
            kill_win_cursor_cloak_watchdog();
            return Err("WIN_CURSOR_CLOAK_FAILED: SetSystemCursor failed for all OCR slots".into());
        }
        *mode = WinCursorCloakMode::SetSystemCursor;
        WIN_CURSOR_CLOAKED_FLAG.store(true, Ordering::Release);
        invalidate_win_cursor_caches(false);
    } else {
        if *mode == WinCursorCloakMode::Magnification || lock_path.exists() {
            restore_win_mag_cursor_if_started();
        }
        if *mode == WinCursorCloakMode::SetSystemCursor || lock_path.exists() {
            unsafe {
                let _ = SystemParametersInfoW(SPI_SETCURSORS, 0, ptr::null_mut(), 0);
            }
        }
        if lock_path.exists() {
            let _ = std::fs::remove_file(&lock_path);
        }
        kill_win_cursor_cloak_watchdog();
        *mode = WinCursorCloakMode::None;
        WIN_CURSOR_CLOAKED_FLAG.store(false, Ordering::Release);
        invalidate_win_cursor_caches(true);
        if !WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Acquire) {
            ensure_headless_virtual_mouse_present(false);
        }
    }
    Ok(())
}

fn encode_latched_resize_shape(shape: CursorShapeKind) -> u8 {
    match shape {
        CursorShapeKind::EwResize => 1,
        CursorShapeKind::NsResize => 2,
        CursorShapeKind::NwseResize => 3,
        CursorShapeKind::NeswResize => 4,
        CursorShapeKind::Grab => 5,
        CursorShapeKind::Grabbing => 6,
        _ => 0,
    }
}

fn decode_latched_resize_shape(code: u8) -> Option<CursorShapeKind> {
    match code {
        1 => Some(CursorShapeKind::EwResize),
        2 => Some(CursorShapeKind::NsResize),
        3 => Some(CursorShapeKind::NwseResize),
        4 => Some(CursorShapeKind::NeswResize),
        5 => Some(CursorShapeKind::Grab),
        6 => Some(CursorShapeKind::Grabbing),
        _ => None,
    }
}

fn map_wm_nchittest_to_cursor_shape(hit: i32) -> Option<CursorShapeKind> {
    match hit {
        10 | 11 => Some(CursorShapeKind::EwResize),   // HTLEFT | HTRIGHT
        12 | 15 => Some(CursorShapeKind::NsResize),   // HTTOP | HTBOTTOM
        13 | 17 => Some(CursorShapeKind::NwseResize), // HTTOPLEFT | HTBOTTOMRIGHT
        14 | 16 => Some(CursorShapeKind::NeswResize), // HTTOPRIGHT | HTBOTTOMLEFT
        21 => Some(CursorShapeKind::Pointer),         // HTHELP
        _ => None,
    }
}

fn infer_uipi_window_border_resize_shape(
    pt_x: i32,
    pt_y: i32,
    rc: RECT,
    border_px: i32,
) -> Option<CursorShapeKind> {
    if rc.right - rc.left < border_px * 3 || rc.bottom - rc.top < border_px * 3 {
        return None;
    }
    if pt_x < rc.left - 2
        || pt_x > rc.right + 2
        || pt_y < rc.top - 2
        || pt_y > rc.bottom + 2
    {
        return None;
    }
    let on_left = pt_x < rc.left + border_px;
    let on_right = pt_x >= rc.right - border_px;
    let on_top = pt_y < rc.top + border_px;
    let on_bottom = pt_y >= rc.bottom - border_px;
    if !(on_left || on_right || on_top || on_bottom) {
        return None;
    }
    let corner_px = border_px * 2;
    let near_left = pt_x < rc.left + corner_px;
    let near_right = pt_x >= rc.right - corner_px;
    let near_top = pt_y < rc.top + corner_px;
    let near_bottom = pt_y >= rc.bottom - corner_px;
    if (on_left && near_top)
        || (on_top && near_left)
        || (on_right && near_bottom)
        || (on_bottom && near_right)
    {
        Some(CursorShapeKind::NwseResize)
    } else if (on_right && near_top)
        || (on_top && near_right)
        || (on_left && near_bottom)
        || (on_bottom && near_left)
    {
        Some(CursorShapeKind::NeswResize)
    } else if on_left || on_right {
        Some(CursorShapeKind::EwResize)
    } else {
        Some(CursorShapeKind::NsResize)
    }
}

fn is_text_input_window_class_name(cls: &str) -> bool {
    if cls.eq_ignore_ascii_case("Edit") {
        return true;
    }
    let lower = cls.to_ascii_lowercase();
    lower.contains("richedit") || lower.contains("scintilla")
}

unsafe fn get_window_class_cursor_handle(hwnd: *mut c_void) -> *mut c_void {
    const GCLP_HCURSOR: i32 = -12;
    #[cfg(target_pointer_width = "64")]
    {
        (unsafe { GetClassLongPtrW(hwnd, GCLP_HCURSOR) }) as *mut c_void
    }
    #[cfg(target_pointer_width = "32")]
    {
        (unsafe { GetClassLongW(hwnd, GCLP_HCURSOR) } as usize) as *mut c_void
    }
}

fn classify_win_cursor_handle_cached(hc: *mut c_void, host_cloaked: bool) -> CursorShapeSync {
    let hc_key = hc as usize;
    if hc_key == 0 {
        return CursorShapeSync::default();
    }
    let now_ms = win_monotonic_ms();
    let cache = WIN_LAST_CURSOR_CACHE
        .get_or_init(|| std::sync::Mutex::new(std::collections::VecDeque::with_capacity(64)));
    if let Ok(mut q) = cache.lock()
        && let Some(pos) = q.iter().position(|(k, _, _, _)| *k == hc_key)
    {
        let entry = q
            .remove(pos)
            .unwrap_or((hc_key, CursorShapeSync::default(), false, 0));
        if entry.2 || now_ms.saturating_sub(entry.3) < 2500 {
            let base = entry.1;
            q.push_front(entry);
            return base;
        }
    }

    let (base_sync, cacheable, is_std) =
        if let Some(std_shape) = lookup_win_std_cursor(hc_key, !host_cloaked) {
            let (hx, hy) = cursor_hotspot_win32(hc);
            (
                CursorShapeSync {
                    shape: std_shape,
                    visible: true,
                    hot_x: hx.clamp(0, 255) as u16,
                    hot_y: hy.clamp(0, 255) as u16,
                },
                true,
                true,
            )
        } else if let Some((custom_shape, hx, hy)) = inspect_custom_cursor_win32(hc) {
            (
                CursorShapeSync {
                    shape: custom_shape,
                    visible: custom_shape != CursorShapeKind::Hidden,
                    hot_x: hx.clamp(0, 255) as u16,
                    hot_y: hy.clamp(0, 255) as u16,
                },
                true,
                false,
            )
        } else {
            let (hx, hy) = cursor_hotspot_win32(hc);
            (
                CursorShapeSync {
                    shape: CursorShapeKind::Default,
                    visible: true,
                    hot_x: hx.clamp(0, 255) as u16,
                    hot_y: hy.clamp(0, 255) as u16,
                },
                false,
                false,
            )
        };

    if cacheable && let Ok(mut q) = cache.lock() {
        while q.len() >= 64 {
            q.pop_back();
        }
        q.push_front((hc_key, base_sync, is_std, now_ms));
    }
    base_sync
}

unsafe fn infer_cursor_shape_from_point_win32(pt: POINT) -> Option<CursorShapeKind> {
    if (unsafe { GetAsyncKeyState(0x01) } as u16 & 0x8000) != 0 {
        let mut gti: GUITHREADINFO = unsafe { zeroed() };
        gti.cb_size = size_of::<GUITHREADINFO>() as u32;
        if unsafe { GetGUIThreadInfo(0, &mut gti) } != 0
            && (gti.flags & 0x0002 /* GUI_INMOVESIZE */) != 0
            && let Some(latched) =
                decode_latched_resize_shape(LAST_NON_DEFAULT_RESIZE_SHAPE.load(Ordering::Relaxed))
        {
            return Some(if latched == CursorShapeKind::Grab {
                CursorShapeKind::Grabbing
            } else {
                latched
            });
        }
    }

    let qx = pt.x >> 2;
    let qy = pt.y >> 2;
    let now_ms = win_monotonic_ms();
    let cache = WIN_CURSOR_POINT_INFER_CACHE
        .get_or_init(|| std::sync::Mutex::new((i32::MIN, i32::MIN, 0, None)));
    if let Ok(g) = cache.lock()
        && g.0 == qx
        && g.1 == qy
        && now_ms.saturating_sub(g.2) < 45
    {
        return g.3;
    }

    let resolved = unsafe { infer_cursor_shape_from_point_uncached_win32(pt) };
    if let Ok(mut g) = cache.lock() {
        *g = (qx, qy, now_ms, resolved);
    }
    resolved
}

unsafe fn infer_cursor_shape_from_point_uncached_win32(pt: POINT) -> Option<CursorShapeKind> {
    let mut hwnd = unsafe { WindowFromPoint(pt) };
    if hwnd.is_null() {
        return None;
    }

    const WM_NCHITTEST: u32 = 0x0084;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;
    let lparam = (((pt.y as i16 as u16 as usize) << 16) | (pt.x as i16 as u16 as usize)) as isize;
    let mut cur_hwnd = hwnd;
    let mut hit_raw: usize = 0;
    let mut smto_ok = false;
    for _ in 0..4 {
        hit_raw = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                cur_hwnd,
                WM_NCHITTEST,
                0,
                lparam,
                SMTO_ABORTIFHUNG,
                4,
                &mut hit_raw,
            )
        };
        if ok == 0 {
            smto_ok = false;
            break;
        }
        smto_ok = true;
        if (hit_raw as i32) != -1 {
            hwnd = cur_hwnd;
            break;
        }
        let parent = unsafe { GetParent(cur_hwnd) };
        if parent.is_null() || parent == cur_hwnd {
            break;
        }
        cur_hwnd = parent;
    }

    if smto_ok && let Some(hit_shape) = map_wm_nchittest_to_cursor_shape(hit_raw as i32) {
        return Some(hit_shape);
    }

    // UIPI elevated / non-responsive window border fallback (`8px` resize frame on non-maximized `WS_THICKFRAME`)
    if !smto_ok {
        const GA_ROOT: u32 = 2;
        const GWL_STYLE: i32 = -16;
        const WS_MAXIMIZE_OR_THICKFRAME: u32 = 0x0104_0000;
        const WS_THICKFRAME: u32 = 0x0004_0000;
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        let target_root = if root.is_null() { hwnd } else { root };
        let style = (unsafe { GetWindowLongW(target_root, GWL_STYLE) }) as u32;
        if (style & WS_MAXIMIZE_OR_THICKFRAME) == WS_THICKFRAME {
            let mut rc: RECT = unsafe { zeroed() };
            if unsafe { GetWindowRect(target_root, &mut rc) } != 0
                && let Some(border_shape) = infer_uipi_window_border_resize_shape(pt.x, pt.y, rc, 8)
            {
                return Some(border_shape);
            }
        }
    }

    // Client area Edit / RichEdit / Scintilla & `GCLP_HCURSOR` window-class cursor fallback
    if !smto_ok || (hit_raw as i32) == 1 {
        let mut cls_buf = [0u16; 96];
        let cls_len = unsafe { GetClassNameW(hwnd, cls_buf.as_mut_ptr(), cls_buf.len() as i32) };
        if cls_len > 0 {
            let cls_name = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            if is_text_input_window_class_name(&cls_name) {
                return Some(CursorShapeKind::Text);
            }
        }
        let h_cls_cur = unsafe { get_window_class_cursor_handle(hwnd) };
        if !h_cls_cur.is_null() {
            let host_cloaked = WIN_CURSOR_CLOAKED_FLAG.load(Ordering::Acquire);
            let sync = classify_win_cursor_handle_cached(h_cls_cur, host_cloaked);
            if sync.visible
                && !matches!(
                    sync.shape,
                    CursorShapeKind::Hidden | CursorShapeKind::Wait | CursorShapeKind::Progress
                )
            {
                return Some(sync.shape);
            }
        }
    }

    None
}

fn detect_win_smart_relative_cursor(ci: &CURSORINFO, target_monitor_rect: Option<RECT>) -> bool {
    if WIN_CURSOR_CLOAKED_FLAG.load(Ordering::Acquire) {
        if let Some(det) = WIN_SMART_RELATIVE_DETECTOR.get()
            && let Ok(mut guard) = det.lock()
        {
            *guard = super::WinSmartRelativeCursorDetector::default();
        }
        return false;
    }
    let now_ms = win_monotonic_ms();
    let last_switch_ms = WIN_LAST_MODE_SWITCH_MS.load(Ordering::Acquire);
    if last_switch_ms > 0 && now_ms.saturating_sub(last_switch_ms) < 1_500 {
        if let Some(det) = WIN_SMART_RELATIVE_DETECTOR.get()
            && let Ok(mut guard) = det.lock()
        {
            *guard = super::WinSmartRelativeCursorDetector::default();
        }
        return false;
    }
    if let Some(rc) = target_monitor_rect
        && (ci.pt_screen_pos.x < rc.left
            || ci.pt_screen_pos.x >= rc.right
            || ci.pt_screen_pos.y < rc.top
            || ci.pt_screen_pos.y >= rc.bottom)
    {
        return false;
    }
    unsafe {
        let mouse_present = GetSystemMetrics(SM_MOUSEPRESENT) != 0;
        let cursor_suppressed = (ci.flags & 0x0000_0002) != 0;
        let cursor_showing = (ci.flags & 0x0000_0001) != 0;
        let has_hcursor = !ci.h_cursor.is_null();

        let fg = GetForegroundWindow();
        let (is_shell_foreground, is_vm_guest_foreground) = if !fg.is_null() {
            let mut cls_buf = [0u16; 64];
            let cls_len = GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
            let cls_shell_vm = if cls_len > 0 {
                let cls = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
                let shell = matches!(
                    cls.as_str(),
                    "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                );
                let vm = super::is_windows_vm_guest_window_class(&cls);
                (shell, vm)
            } else {
                (false, false)
            };
            let root_vm = if !cls_shell_vm.1 {
                const GA_ROOT: u32 = 2;
                let root = GetAncestor(fg, GA_ROOT);
                !root.is_null() && root != fg && hwnd_is_vm_guest_class(root)
            } else {
                false
            };
            (cls_shell_vm.0, cls_shell_vm.1 || root_vm)
        } else {
            (false, false)
        };

        let mut clip_rc: RECT = zeroed();
        let (is_tight_clip, is_sub_monitor_clip, cursor_in_clip_rect) =
            if GetClipCursor(&mut clip_rc) != 0 {
                let clip_w = (clip_rc.right - clip_rc.left).max(0);
                let clip_h = (clip_rc.bottom - clip_rc.top).max(0);
                let tight = clip_w > 0 && clip_h > 0 && clip_w <= 64 && clip_h <= 64;
                let in_clip = ci.pt_screen_pos.x >= clip_rc.left.saturating_sub(2)
                    && ci.pt_screen_pos.x <= clip_rc.right.saturating_add(2)
                    && ci.pt_screen_pos.y >= clip_rc.top.saturating_sub(2)
                    && ci.pt_screen_pos.y <= clip_rc.bottom.saturating_add(2);

                const MONITOR_DEFAULTTONEAREST: u32 = 0x0000_0002;
                let hmon = MonitorFromPoint(ci.pt_screen_pos, MONITOR_DEFAULTTONEAREST);
                let mut mi: MONITORINFOEXW = zeroed();
                mi.cb_size = size_of::<MONITORINFOEXW>() as u32;
                let (mon_w, mon_h, work_w, work_h) =
                    if !hmon.is_null() && GetMonitorInfoW(hmon, &mut mi) != 0 {
                        (
                            (mi.rc_monitor.right - mi.rc_monitor.left).max(0),
                            (mi.rc_monitor.bottom - mi.rc_monitor.top).max(0),
                            (mi.rc_work.right - mi.rc_work.left).max(0),
                            (mi.rc_work.bottom - mi.rc_work.top).max(0),
                        )
                    } else {
                        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(0);
                        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(0);
                        (vw, vh, vw, vh)
                    };
                let smaller_than_mon = (clip_w + 16 < mon_w) || (clip_h + 96 < mon_h);
                let smaller_than_work = work_w <= 0
                    || work_h <= 0
                    || (clip_w + 16 < work_w)
                    || (clip_h + 16 < work_h);
                let sub_mon = clip_w > 0
                    && clip_h > 0
                    && mon_w > 0
                    && mon_h > 0
                    && smaller_than_mon
                    && smaller_than_work;
                (tight, sub_mon, in_clip)
            } else {
                (false, false, false)
            };

        let sample = super::WinSmartRelativeCursorSample {
            now_ms: win_monotonic_ms(),
            mouse_present,
            cursor_suppressed,
            cursor_showing,
            has_hcursor,
            is_tight_clip,
            is_sub_monitor_clip: is_sub_monitor_clip && !is_vm_guest_foreground,
            cursor_in_clip_rect,
            is_shell_foreground,
            cursor_pos: (ci.pt_screen_pos.x, ci.pt_screen_pos.y),
            remote_move_dist_px: WIN_REMOTE_MOUSE_DIST_PX.load(Ordering::Relaxed),
            last_remote_move_ms: WIN_LAST_REMOTE_MOUSE_MOVE_MS.load(Ordering::Relaxed),
            last_remote_key_ms: WIN_LAST_REMOTE_KEY_MS.load(Ordering::Relaxed),
        };
        let detector = WIN_SMART_RELATIVE_DETECTOR
            .get_or_init(|| std::sync::Mutex::new(super::WinSmartRelativeCursorDetector::default()));
        detector
            .lock()
            .map(|mut guard| guard.update(sample))
            .unwrap_or(false)
    }
}

pub fn current_cursor_shape() -> CursorShapeSync {
    current_cursor_shape_for_target("")
}

pub fn current_cursor_shape_for_target(target_id: &str) -> CursorShapeSync {
    let target_monitor_rect = {
        let tid = target_id.trim();
        if tid.is_empty() || tid == "all" || tid == super::ALL_MONITORS_TARGET_ID {
            None
        } else {
            list_monitors()
                .into_iter()
                .find(|m| m.id == tid)
                .map(|m| RECT {
                    left: m.origin_x,
                    top: m.origin_y,
                    right: m.origin_x.saturating_add(m.width as i32),
                    bottom: m.origin_y.saturating_add(m.height as i32),
                })
        }
    };
    let want_video_cursor = super::is_cursor_capture_enabled();
    if !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) && is_secure_desktop_active_cached() {
        return if want_video_cursor {
            CursorShapeSync {
                shape: CursorShapeKind::EmbeddedInVideo,
                visible: true,
                hot_x: 0,
                hot_y: 0,
            }
        } else {
            CursorShapeSync::default()
        };
    }
    enter_per_monitor_dpi_v2_thread();
    let host_cloaked = WIN_CURSOR_CLOAKED_FLAG.load(Ordering::Acquire);
    let capture_embedded = LAST_CAPTURE_EMBEDDED_CURSOR.load(Ordering::Acquire);
    unsafe {
        let finalize_shape = |mut sync: CursorShapeSync| -> CursorShapeSync {
            let lmb_down = (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0;
            if sync.shape == CursorShapeKind::Grab && lmb_down {
                sync.shape = CursorShapeKind::Grabbing;
            } else if sync.shape == CursorShapeKind::Default && lmb_down {
                let mut gti: GUITHREADINFO = zeroed();
                gti.cb_size = size_of::<GUITHREADINFO>() as u32;
                if GetGUIThreadInfo(0, &mut gti) != 0
                    && (gti.flags & 0x0002 /* GUI_INMOVESIZE */) != 0
                    && let Some(latched) = decode_latched_resize_shape(
                        LAST_NON_DEFAULT_RESIZE_SHAPE.load(Ordering::Relaxed),
                    )
                {
                    sync.shape = if latched == CursorShapeKind::Grab {
                        CursorShapeKind::Grabbing
                    } else {
                        latched
                    };
                    sync.visible = true;
                }
            }
            let code = encode_latched_resize_shape(sync.shape);
            if code != 0 {
                LAST_NON_DEFAULT_RESIZE_SHAPE.store(code, Ordering::Relaxed);
            } else if !lmb_down {
                LAST_NON_DEFAULT_RESIZE_SHAPE.store(0, Ordering::Relaxed);
            }
            let now_ms = win_monotonic_ms();
            let busy_store = WIN_BUSY_CURSOR_STATE
                .get_or_init(|| std::sync::Mutex::new((0, CursorShapeKind::Default)));
            if let Ok(mut guard) = busy_store.lock() {
                let (ref mut busy_since_ms, ref mut last_non_busy) = *guard;
                sync.shape = super::stabilize_win_busy_cursor_shape(
                    sync.shape,
                    now_ms,
                    busy_since_ms,
                    last_non_busy,
                    150,
                );
                if !matches!(sync.shape, CursorShapeKind::Hidden | CursorShapeKind::EmbeddedInVideo) {
                    sync.visible = true;
                }
            }
            sync
        };

        let mut ci = CURSORINFO {
            cb_size: size_of::<CURSORINFO>() as u32,
            flags: 0,
            h_cursor: ptr::null_mut(),
            pt_screen_pos: POINT { x: 0, y: 0 },
        };
        if GetCursorInfo(&mut ci) == 0 {
            if IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
                let _ = sync_calling_thread_to_input_desktop();
            }
            if GetCursorInfo(&mut ci) == 0 {
                if want_video_cursor || (capture_embedded && !host_cloaked) {
                    return CursorShapeSync {
                        shape: CursorShapeKind::EmbeddedInVideo,
                        visible: true,
                        hot_x: 0,
                        hot_y: 0,
                    };
                }
                return CursorShapeSync::default();
            }
        }
        let relative_hint = detect_win_smart_relative_cursor(&ci, target_monitor_rect);
        if want_video_cursor {
            return CursorShapeSync {
                shape: CursorShapeKind::EmbeddedInVideo,
                visible: true,
                hot_x: 0,
                hot_y: 0,
            }
            .with_relative_mode_hint(relative_hint);
        }
        match super::resolve_win_cursor_poll_action(
            ci.flags,
            !ci.h_cursor.is_null(),
            want_video_cursor,
            capture_embedded,
            host_cloaked,
        ) {
            super::WinCursorPollAction::EmbeddedInVideo => {
                return CursorShapeSync {
                    shape: CursorShapeKind::EmbeddedInVideo,
                    visible: true,
                    hot_x: 0,
                    hot_y: 0,
                }
                .with_relative_mode_hint(relative_hint);
            }
            super::WinCursorPollAction::Hidden => {
                // Distinguish headless no-mouse (`SM_MOUSEPRESENT == 0`) or touch/VDD suppression
                // (`CURSOR_SUPPRESSED == 0x2`) from an app intentionally hiding its cursor via
                // `SetCursor(NULL)` while a physical mouse is present.
                if GetSystemMetrics(SM_MOUSEPRESENT) == 0 || (ci.flags & 0x0000_0002) != 0 {
                    if WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Relaxed) {
                        ensure_headless_virtual_mouse_present(true);
                    }
                    let shape = infer_cursor_shape_from_point_win32(ci.pt_screen_pos)
                        .unwrap_or(CursorShapeKind::Default);
                    return finalize_shape(CursorShapeSync {
                        shape,
                        visible: true,
                        hot_x: 0,
                        hot_y: 0,
                    })
                    .with_relative_mode_hint(relative_hint);
                }
                return finalize_shape(CursorShapeSync {
                    shape: CursorShapeKind::Hidden,
                    visible: false,
                    hot_x: 0,
                    hot_y: 0,
                })
                .with_relative_mode_hint(relative_hint);
            }
            super::WinCursorPollAction::ClassifyHandle => {}
        }

        let mut base_sync = classify_win_cursor_handle_cached(ci.h_cursor, host_cloaked);
        if host_cloaked && base_sync.shape == CursorShapeKind::Hidden {
            base_sync.shape =
                infer_cursor_shape_from_point_win32(ci.pt_screen_pos).unwrap_or(CursorShapeKind::Default);
            base_sync.visible = true;
        }
        if (ci.flags & 0x0000_0001) == 0 && base_sync.shape == CursorShapeKind::Default {
            if WIN_HAS_REMOTE_CONTROLLER.load(Ordering::Relaxed)
                && GetSystemMetrics(SM_MOUSEPRESENT) == 0
            {
                ensure_headless_virtual_mouse_present(true);
            }
            if let Some(inferred) = infer_cursor_shape_from_point_win32(ci.pt_screen_pos)
                && inferred != CursorShapeKind::Default
            {
                base_sync.shape = inferred;
                base_sync.visible = inferred != CursorShapeKind::Hidden;
            }
        }
        finalize_shape(base_sync).with_relative_mode_hint(relative_hint)
    }
}

fn validate_windows_power_caps(
    caps: &SystemPowerCapabilitiesRaw,
    hibernate: bool,
) -> Result<(), String> {
    if hibernate {
        if caps.system_s4 == 0 || caps.hiber_file_present == 0 {
            return Err(
                "CAPABILITY_UNSUPPORTED: system hibernation (S4) is not enabled on this Windows host (run 'powercfg /h on')"
                    .into(),
            );
        }
    } else if caps.system_s1 == 0
        && caps.system_s2 == 0
        && caps.system_s3 == 0
        && caps.ao_ac == 0
    {
        return Err(
            "CAPABILITY_UNSUPPORTED: system sleep (S1-S3 / Modern Standby S0ix) is not supported on this Windows host"
                .into(),
        );
    }
    Ok(())
}

fn enable_windows_shutdown_privilege() {
    const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
    const TOKEN_QUERY: u32 = 0x0008;
    const SE_PRIVILEGE_ENABLED: u32 = 0x0000_0002;

    unsafe {
        let mut h_tok: *mut c_void = ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut h_tok,
        ) == 0
            || h_tok.is_null()
        {
            return;
        }
        type LookupPrivilegeValueWFn =
            unsafe extern "system" fn(*const u16, *const u16, *mut WinLuid) -> i32;
        type AdjustTokenPrivilegesFn = unsafe extern "system" fn(
            *mut c_void,
            i32,
            *const WinTokenPrivileges,
            u32,
            *mut c_void,
            *mut u32,
        ) -> i32;

        static ADVAPI_SHUTDOWN_FNS: std::sync::OnceLock<
            Option<(LookupPrivilegeValueWFn, AdjustTokenPrivilegesFn)>,
        > = std::sync::OnceLock::new();

        if let Some((lookup_fn, adjust_fn)) = *ADVAPI_SHUTDOWN_FNS.get_or_init(|| {
            let dll = wide_z("advapi32.dll");
            let mut adv = GetModuleHandleW(dll.as_ptr());
            if adv.is_null() {
                adv = LoadLibraryW(dll.as_ptr());
            }
            if adv.is_null() {
                return None;
            }
            let p_lookup = GetProcAddress(adv, c"LookupPrivilegeValueW".as_ptr());
            let p_adjust = GetProcAddress(adv, c"AdjustTokenPrivileges".as_ptr());
            if p_lookup.is_null() || p_adjust.is_null() {
                None
            } else {
                Some((
                    std::mem::transmute::<*const c_void, LookupPrivilegeValueWFn>(p_lookup),
                    std::mem::transmute::<*const c_void, AdjustTokenPrivilegesFn>(p_adjust),
                ))
            }
        }) {
            let priv_name = wide_z("SeShutdownPrivilege");
            let mut luid = WinLuid::default();
            if lookup_fn(ptr::null(), priv_name.as_ptr(), &mut luid) != 0 {
                let tp = WinTokenPrivileges {
                    privilege_count: 1,
                    luid,
                    attributes: SE_PRIVILEGE_ENABLED,
                };
                let _ = adjust_fn(
                    h_tok,
                    0,
                    &tp,
                    size_of::<WinTokenPrivileges>() as u32,
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
            }
        }
        let _ = CloseHandle(h_tok);
    }
}

fn schedule_windows_power_suspend(hibernate: bool) -> Result<String, String> {
    type GetPwrCapabilitiesFn =
        unsafe extern "system" fn(*mut SystemPowerCapabilitiesRaw) -> u8;
    type SetSuspendStateFn = unsafe extern "system" fn(u8, u8, u8) -> u8;

    static POWRPROF_FNS: std::sync::OnceLock<
        Option<(GetPwrCapabilitiesFn, SetSuspendStateFn)>,
    > = std::sync::OnceLock::new();

    let (get_pwr_caps, set_suspend_state) = (*POWRPROF_FNS.get_or_init(|| unsafe {
        let dll = wide_z("PowrProf.dll");
        let hmod = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return None;
        }
        let p_caps = GetProcAddress(hmod, c"GetPwrCapabilities".as_ptr());
        let p_susp = GetProcAddress(hmod, c"SetSuspendState".as_ptr());
        if p_caps.is_null() || p_susp.is_null() {
            None
        } else {
            Some((
                std::mem::transmute::<*const c_void, GetPwrCapabilitiesFn>(p_caps),
                std::mem::transmute::<*const c_void, SetSuspendStateFn>(p_susp),
            ))
        }
    }))
    .ok_or_else(|| "CAPABILITY_UNSUPPORTED: PowrProf.dll power APIs are unavailable".to_owned())?;

    let mut caps: SystemPowerCapabilitiesRaw = unsafe { zeroed() };
    if unsafe { get_pwr_caps(&mut caps) } != 0 {
        validate_windows_power_caps(&caps, hibernate)?;
    }

    if cfg!(test) {
        return Ok(format!(
            "validated Windows {} preflight",
            if hibernate { "hibernate" } else { "sleep" }
        ));
    }

    enable_windows_shutdown_privilege();
    sync_host_power_keepawake(false, 0);

    let is_hib = u8::from(hibernate);
    let _ = std::thread::Builder::new()
        .name("kuku-win-suspend".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(800));
            on_win_host_power_suspending();
            unsafe {
                let _ = SetThreadExecutionState(0x8000_0000); // ES_CONTINUOUS
                let _ = set_suspend_state(is_hib, 0, 0);
            }
            on_win_host_power_resumed(true);
        });

    Ok(format!(
        "scheduled Windows {} (800ms flush delay)",
        if hibernate { "hibernate" } else { "sleep" }
    ))
}

pub fn dispatch_key_combo_on_bound_desktop(combo: &str) -> Result<String, String> {
    let _ = sync_calling_thread_to_input_desktop();
    let _guard = BoundDesktopInputThreadGuard::enter();
    send_key_combo(combo)
}

pub fn send_key_combo(combo: &str) -> Result<String, String> {
    use kuku_proto::ParsedKeyAction;

    let parsed = kuku_proto::parse_key_chord(combo, &[])
        .map_err(|e| format!("INVALID_ARGUMENT: {e}"))?;

    let (_, own_uia) = own_process_uipi_profile();
    if !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
        && !matches!(parsed, ParsedKeyAction::SystemMacro("sleep" | "hibernate"))
        && (matches!(
            parsed,
            ParsedKeyAction::SystemMacro("ctrl_alt_del" | "mission_control" | "app_expose")
        ) || is_secure_desktop_active()
            || foreground_window_exceeds_own_uipi_cached()
            || super::is_windows_uiaccess_task_switch_combo(own_uia, combo))
        && let Some(res) = crate::win_service::uac_bridge_send_key_combo(combo)
    {
        return res;
    }

    let mut send_blocked = false;
    let res = match parsed {
        ParsedKeyAction::SystemMacro(macro_name) => match macro_name {
            "lock_screen" => {
                if !cfg!(test) {
                    unsafe {
                        LockWorkStation();
                    }
                }
                Ok("locked Windows workstation".into())
            }
            "mission_control" | "app_expose" => {
                if !send_vk_chord(&[0x5B, 0x09]) {
                    send_blocked = true;
                }
                Ok("sent Win+Tab".into())
            }
            "launchpad" => {
                if !send_vk_tap(0x5B) {
                    send_blocked = true;
                }
                Ok("sent Windows Start".into())
            }
            "space_left" => {
                if !send_vk_chord(&[0x11, 0x5B, 0x25]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+Win+Left".into())
            }
            "space_right" => {
                if !send_vk_chord(&[0x11, 0x5B, 0x27]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+Win+Right".into())
            }
            "input_source_switch" => {
                if !send_vk_chord(&[0x5B, 0x20]) {
                    send_blocked = true;
                }
                Ok("sent Win+Space".into())
            }
            "emoji_picker" => {
                if !send_vk_chord(&[0x5B, 0xBE]) {
                    send_blocked = true;
                }
                Ok("sent Win+.".into())
            }
            "lookup_quicklook" => {
                if !send_vk_tap(0x20) {
                    send_blocked = true;
                }
                Ok("sent Space".into())
            }
            "show_desktop" => {
                if !send_vk_chord(&[0x5B, 0x44]) {
                    send_blocked = true;
                }
                Ok("sent Win+D".into())
            }
            "ctrl_alt_del" => {
                if cfg!(test) {
                    return Ok("sent Ctrl+Alt+Del (test)".into());
                }
                type SendSasFn = unsafe extern "system" fn(i32);
                static SEND_SAS_FN: std::sync::OnceLock<Option<SendSasFn>> =
                    std::sync::OnceLock::new();
                let send_sas_opt = *SEND_SAS_FN.get_or_init(|| unsafe {
                    let sas_dll = wide_z("sas.dll");
                    let hmod = LoadLibraryW(sas_dll.as_ptr());
                    if hmod.is_null() {
                        return None;
                    }
                    let proc = GetProcAddress(hmod, c"SendSAS".as_ptr());
                    if proc.is_null() {
                        None
                    } else {
                        Some(std::mem::transmute::<*const c_void, SendSasFn>(proc))
                    }
                });
                if let Some(send_sas) = send_sas_opt {
                    unsafe {
                        send_sas(0);
                    }
                    return Ok("sent Windows Secure Attention Sequence (Ctrl+Alt+Del)".into());
                }
                if !send_vk_chord(&[0x11, 0x10, 0x1B]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+Shift+Esc fallback".into())
            }
            "task_manager" => {
                if !send_vk_chord(&[0x11, 0x10, 0x1B]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+Shift+Esc (Task Manager)".into())
            }
            "start_menu" => {
                if !send_vk_tap(0x5B) {
                    send_blocked = true;
                }
                Ok("sent Windows Start".into())
            }
            "copy" => {
                if !send_vk_chord(&[0x11, 0x43]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+C".into())
            }
            "cut" => {
                if !send_vk_chord(&[0x11, 0x58]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+X".into())
            }
            "paste" => {
                if !send_vk_chord(&[0x11, 0x56]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+V".into())
            }
            "select_all" => {
                if !send_vk_chord(&[0x11, 0x41]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+A".into())
            }
            "undo" => {
                if !send_vk_chord(&[0x11, 0x5A]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+Z".into())
            }
            "redo" => {
                if !send_vk_chord(&[0x11, 0x59]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+Y".into())
            }
            "save" => {
                if !send_vk_chord(&[0x11, 0x53]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+S".into())
            }
            "find" => {
                if !send_vk_chord(&[0x11, 0x46]) {
                    send_blocked = true;
                }
                Ok("sent Ctrl+F".into())
            }
            "close_window" => {
                if !send_vk_chord(&[0x12, 0x73]) {
                    send_blocked = true;
                }
                Ok("sent Alt+F4".into())
            }
            "minimize_window" => {
                if !send_vk_chord(&[0x5B, 0x28]) {
                    send_blocked = true;
                }
                Ok("sent Win+Down".into())
            }
            "screenshot" => {
                if !send_vk_chord(&[0x5B, 0x10, 0x53]) {
                    send_blocked = true;
                }
                Ok("sent Win+Shift+S".into())
            }
            "notifications" => {
                if !send_vk_chord(&[0x5B, 0x4E]) {
                    send_blocked = true;
                }
                Ok("sent Win+N (Notification Center)".into())
            }
            "host_mute_on" => {
                if !cfg!(test) && !set_windows_endpoint_mute(true) && !send_vk_tap(0xAD) {
                    send_blocked = true;
                }
                Ok("muted Windows host output".into())
            }
            "host_mute_off" => {
                if !cfg!(test) && !set_windows_endpoint_mute(false) && !send_vk_tap(0xAD) {
                    send_blocked = true;
                }
                Ok("unmuted Windows host output".into())
            }
            "wake_screen" => {
                if !send_vk_tap(0x10) {
                    send_blocked = true;
                }
                Ok("woke Windows display".into())
            }
            "release_all_modifiers" => {
                release_all_modifiers();
                Ok("released all Windows modifiers".into())
            }
            "sleep" => schedule_windows_power_suspend(false),
            "hibernate" => schedule_windows_power_suspend(true),
            other => Err(format!(
                "CAPABILITY_UNSUPPORTED: system macro '{other}' is unavailable on Windows"
            )),
        },
        ParsedKeyAction::HidChord {
            modifiers,
            usb_hid_usage,
            canonical,
        } => {
            let Some(vk) = super::hid_usage_to_windows_vk(usb_hid_usage) else {
                return Err(format!(
                    "INVALID_ARGUMENT: key '{canonical}' (HID 0x{usb_hid_usage:02X}) has no Win32 virtual-key mapping"
                ));
            };
            const MOD_TABLE: [(u8, u16, u16); 8] = [
                (kuku_proto::HID_MOD_LCTRL, 0xA2, 0xE0),
                (kuku_proto::HID_MOD_LSHIFT, 0xA0, 0xE1),
                (kuku_proto::HID_MOD_LALT, 0xA4, 0xE2),
                (kuku_proto::HID_MOD_LMETA, 0x5B, 0xE3),
                (kuku_proto::HID_MOD_RCTRL, 0xA3, 0xE4),
                (kuku_proto::HID_MOD_RSHIFT, 0xA1, 0xE5),
                (kuku_proto::HID_MOD_RALT, 0xA5, 0xE6),
                (kuku_proto::HID_MOD_RMETA, 0x5C, 0xE7),
            ];
            let mut active_mods: Vec<(u16, u16)> = Vec::with_capacity(4);
            for &(bit, mod_vk, mod_hid) in &MOD_TABLE {
                if (modifiers & bit) != 0 && mod_hid != usb_hid_usage {
                    active_mods.push((mod_vk, mod_hid));
                }
            }
            let mut batch = Vec::with_capacity(active_mods.len() * 2 + 2);
            for &(mod_vk, mod_hid) in &active_mods {
                batch.push(make_vk_input(mod_vk, mod_hid, true));
            }
            batch.push(make_vk_input(vk, usb_hid_usage, true));
            batch.push(make_vk_input(vk, usb_hid_usage, false));
            for &(mod_vk, mod_hid) in active_mods.iter().rev() {
                batch.push(make_vk_input(mod_vk, mod_hid, false));
            }
            if !cfg!(test) && !send_inputs(&batch) {
                send_blocked = true;
            }
            Ok(format!("sent {canonical}"))
        }
    };
    if send_blocked && !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed) {
        WIN_SECURE_DESK_CACHE_MS.store(0, Ordering::Relaxed);
        if let Some(uac_res) = crate::win_service::uac_bridge_send_key_combo(combo) {
            return uac_res;
        }
        crate::win_service::nudge_ensure_uac_service_async();
    }
    res
}

static WIN_CLIPBOARD_MUTEX: std::sync::OnceLock<std::sync::Mutex<()>> =
    std::sync::OnceLock::new();

struct WinClipboardGuard<'a> {
    _lock: std::sync::MutexGuard<'a, ()>,
    opened: bool,
}

impl<'a> WinClipboardGuard<'a> {
    fn lock_only() -> Self {
        let mutex = WIN_CLIPBOARD_MUTEX.get_or_init(|| std::sync::Mutex::new(()));
        let _lock = match mutex.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        Self {
            _lock,
            opened: false,
        }
    }

    fn open(&mut self) -> Result<(), String> {
        if self.opened {
            return Ok(());
        }
        if !open_clipboard_with_retry() {
            return Err(format!(
                "OpenClipboard failed after 200ms retry (win32 err={})",
                unsafe { GetLastError() }
            ));
        }
        self.opened = true;
        Ok(())
    }

    fn close_clipboard(&mut self) {
        if self.opened {
            unsafe {
                CloseClipboard();
            }
            self.opened = false;
        }
    }
}

impl Drop for WinClipboardGuard<'_> {
    fn drop(&mut self) {
        self.close_clipboard();
    }
}

fn clear_win_clipboard_bundle_cache() {
    if let Some(cache) = WIN_CLIPBOARD_BUNDLE_CACHE.get()
        && let Ok(mut guard) = cache.lock()
    {
        *guard = None;
    }
}

fn open_clipboard_with_retry() -> bool {
    for attempt in 0..25 {
        if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
            return true;
        }
        if attempt < 24 {
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    }
    false
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn get_clipboard() -> Result<String, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_get();
    }
    let mut clip_guard = WinClipboardGuard::lock_only();
    clip_guard.open()?;
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            clip_guard.close_clipboard();
            return Ok(String::new());
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        if h.is_null() {
            let err = GetLastError();
            clip_guard.close_clipboard();
            return Err(format!("GetClipboardData(CF_UNICODETEXT) failed (win32 err={err})"));
        }
        let ptr_u16 = GlobalLock(h) as *const u16;
        if ptr_u16.is_null() {
            let err = GetLastError();
            clip_guard.close_clipboard();
            return Err(format!("GlobalLock on clipboard handle failed (win32 err={err})"));
        }
        let max_u16 = (GlobalSize(h) / std::mem::size_of::<u16>()).min(1_048_576);
        let mut len = 0usize;
        while len < max_u16 && *ptr_u16.add(len) != 0 {
            len += 1;
        }
        let out = if len == 0 {
            String::new()
        } else {
            let slice = std::slice::from_raw_parts(ptr_u16, len);
            String::from_utf16_lossy(slice)
        };
        GlobalUnlock(h);
        clip_guard.close_clipboard();
        if super::looks_like_binary_png_text(&out) {
            return Ok(String::new());
        }
        Ok(out)
    }
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct WNDCLASSEXW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: extern "system" fn(*mut c_void, u32, usize, isize) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(clippy::upper_case_acronyms)]
pub struct WINMSG {
    pub hwnd: *mut c_void,
    pub message: u32,
    pub w_param: usize,
    pub l_param: isize,
    pub time: u32,
    pub pt: POINT,
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn set_clipboard(text: &str) -> Result<(), String> {
    #[cfg(test)]
    {
        return super::test_clipboard_set(text);
    }
    if super::looks_like_binary_png_text(text) {
        return Err("INVALID_CLIPBOARD_TEXT_BINARY".to_owned());
    }
    let mut utf16: Vec<u16> = text.encode_utf16().collect();
    utf16.push(0);
    let bytes = utf16.len() * 2;
    let mut clip_guard = WinClipboardGuard::lock_only();
    clip_guard.open()?;
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if h.is_null() {
            let err = GetLastError();
            clip_guard.close_clipboard();
            return Err(format!("GlobalAlloc({bytes}) failed (win32 err={err})"));
        }
        let dst = GlobalLock(h) as *mut u16;
        if dst.is_null() {
            let err = GetLastError();
            GlobalFree(h);
            clip_guard.close_clipboard();
            return Err(format!("GlobalLock failed (win32 err={err})"));
        }
        ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
        GlobalUnlock(h);

        let seq_before = GetClipboardSequenceNumber();
        if EmptyClipboard() == 0 {
            let err = GetLastError();
            GlobalFree(h);
            clip_guard.close_clipboard();
            return Err(format!("EmptyClipboard failed (win32 err={err})"));
        }
        if SetClipboardData(CF_UNICODETEXT, h).is_null() {
            let err = GetLastError();
            GlobalFree(h);
            clip_guard.close_clipboard();
            return Err(format!("SetClipboardData failed (win32 err={err})"));
        }
        // Attach CF_LOCALE matching the user/system LCID so ANSI/MBCS consumers requesting
        // CF_TEXT convert UTF-16 using the real Windows locale instead of a worker thread default.
        let mut lcid = GetUserDefaultLCID();
        if lcid == 0 {
            lcid = GetSystemDefaultLCID();
        }
        if lcid != 0 {
            let h_loc = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of::<u32>());
            if !h_loc.is_null() {
                let p_loc = GlobalLock(h_loc) as *mut u32;
                if !p_loc.is_null() {
                    *p_loc = lcid;
                    GlobalUnlock(h_loc);
                    if SetClipboardData(CF_LOCALE, h_loc).is_null() {
                        GlobalFree(h_loc);
                    }
                } else {
                    GlobalFree(h_loc);
                }
            }
        }
        clip_guard.close_clipboard();
        let seq_after = GetClipboardSequenceNumber();
        if seq_before != 0 && seq_after == seq_before {
            clear_win_clipboard_bundle_cache();
            return Err(
                "Windows clipboard sequence number did not advance after SetClipboardData"
                    .into(),
            );
        }
        super::stamp_clipboard_write_seq(u64::from(seq_after), super::now_clipboard_epoch_ms());
        clear_win_clipboard_bundle_cache();
    }
    Ok(())
}

pub fn poll_clipboard_seq_probe() -> u64 {
    if cfg!(test) {
        return 0;
    }
    unsafe { u64::from(GetClipboardSequenceNumber()) }
}

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct WIN_DROPFILES {
    p_files: u32,
    pt: POINT,
    f_nc: i32,
    f_wide: i32,
}

static WIN_CLIPBOARD_BUNDLE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(u64, bool, super::LocalClipboardBundle)>>,
> = std::sync::OnceLock::new();

unsafe fn read_win_clipboard_global_bytes(format: u32, max_bytes: usize) -> Option<Vec<u8>> {
    if format == 0 || unsafe { IsClipboardFormatAvailable(format) } == 0 {
        return None;
    }
    let h = unsafe { GetClipboardData(format) };
    if h.is_null() {
        return None;
    }
    let ptr_bytes = unsafe { GlobalLock(h) } as *const u8;
    if ptr_bytes.is_null() {
        return None;
    }
    let size = unsafe { GlobalSize(h) };
    if size == 0 || size > max_bytes {
        unsafe {
            GlobalUnlock(h);
        }
        return None;
    }
    let mut out = vec![0u8; size];
    unsafe {
        ptr::copy_nonoverlapping(ptr_bytes, out.as_mut_ptr(), size);
        GlobalUnlock(h);
    }
    Some(out)
}

unsafe fn alloc_win_clipboard_hglobal(bytes: &[u8]) -> Result<*mut c_void, String> {
    let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
    if h.is_null() {
        return Err(format!(
            "GlobalAlloc({}) failed (win32 err={})",
            bytes.len(),
            unsafe { GetLastError() }
        ));
    }
    let p = unsafe { GlobalLock(h) } as *mut u8;
    if p.is_null() {
        let err = unsafe { GetLastError() };
        unsafe { GlobalFree(h) };
        return Err(format!("GlobalLock failed (win32 err={err})"));
    }
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        GlobalUnlock(h);
    }
    Ok(h)
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
const MAX_WIN_CLIPBOARD_RAW_PNG_BYTES: usize = 32 * 1024 * 1024;

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WinClipboardFormatDecision {
    OpaqueFiles,
    Files,
    Image,
    Text,
    Empty,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, Default)]
struct WinClipboardFormatProbe {
    include_files: bool,
    has_copy_files: bool,
    has_resolved_file_paths: bool,
    has_image_data: bool,
    has_text: bool,
    text_is_multiline: bool,
    text_char_len: usize,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn should_prefer_win_clipboard_image_over_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    !trimmed.contains('\n') && !trimmed.contains('\r') && trimmed.chars().count() <= 1024
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn decide_win_clipboard_format(p: WinClipboardFormatProbe) -> WinClipboardFormatDecision {
    if p.has_copy_files {
        if p.include_files && p.has_resolved_file_paths {
            return WinClipboardFormatDecision::Files;
        }
        // SnowAir / Snipaste / WeChat ("保存并复制图片") place both CF_HDROP and explicit
        // bitmap formats (PNG / image/png / CF_DIBV5 / CF_DIB) on the clipboard.
        if !p.include_files && p.has_image_data {
            return WinClipboardFormatDecision::Image;
        }
        if !p.include_files {
            return WinClipboardFormatDecision::OpaqueFiles;
        }
    }
    let prefer_image_over_text = !p.has_text || (!p.text_is_multiline && p.text_char_len <= 1024);
    if p.has_image_data && prefer_image_over_text {
        return WinClipboardFormatDecision::Image;
    }
    if p.has_text {
        return WinClipboardFormatDecision::Text;
    }
    if p.has_image_data {
        return WinClipboardFormatDecision::Image;
    }
    WinClipboardFormatDecision::Empty
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
static LAST_WIN_CLIPBOARD_IMAGE_WARN_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
fn maybe_warn_win_clipboard_image_failure(
    seq: u64,
    png_avail: bool,
    image_png_avail: bool,
    dibv5_avail: bool,
    dib_avail: bool,
    raw_png_len: usize,
    raw_image_png_len: usize,
    raw_dibv5_len: usize,
    raw_dib_len: usize,
) {
    let now_ms = super::now_clipboard_epoch_ms();
    let prev = LAST_WIN_CLIPBOARD_IMAGE_WARN_MS.load(std::sync::atomic::Ordering::Relaxed);
    if now_ms.saturating_sub(prev) >= 8_000
        && LAST_WIN_CLIPBOARD_IMAGE_WARN_MS
            .compare_exchange(
                prev,
                now_ms,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_ok()
    {
        tracing::warn!(
            seq,
            png_avail,
            image_png_avail,
            dibv5_avail,
            dib_avail,
            raw_png_len,
            raw_image_png_len,
            raw_dibv5_len,
            raw_dib_len,
            "[clipboard.win] image clipboard format present but decode/fit failed"
        );
    }
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn read_local_clipboard_bundle_ex(
    include_files: bool,
) -> Result<super::LocalClipboardBundle, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_get_bundle_ex(include_files);
    }
    let mut clip_guard = WinClipboardGuard::lock_only();
    unsafe {
        let seq = u64::from(GetClipboardSequenceNumber());
        let updated_at_ms = super::observe_clipboard_seq(seq);
        let age_ms = super::clipboard_age_ms(updated_at_ms);
        let cache = WIN_CLIPBOARD_BUNDLE_CACHE.get_or_init(|| std::sync::Mutex::new(None));
        if seq != 0
            && let Ok(guard) = cache.lock()
            && let Some((cached_seq, cached_include_files, ref cached_bundle)) = *guard
            && cached_seq == seq
            && cached_include_files == include_files
        {
            let mut out = cached_bundle.clone();
            out.updated_at_ms = updated_at_ms;
            out.age_ms = age_ms;
            return Ok(out);
        }
        clip_guard.open()?;

        let mut raw_paths: Vec<String> = Vec::new();
        let mut has_copy_files = false;
        if IsClipboardFormatAvailable(CF_HDROP) != 0 {
            let mut is_move_only = false;
            let drop_eff_name = wide_z("Preferred DropEffect");
            let cf_drop_eff = RegisterClipboardFormatW(drop_eff_name.as_ptr());
            if cf_drop_eff != 0 && IsClipboardFormatAvailable(cf_drop_eff) != 0 {
                let h_eff = GetClipboardData(cf_drop_eff);
                if !h_eff.is_null() {
                    let p_eff = GlobalLock(h_eff) as *const u32;
                    if !p_eff.is_null() {
                        if GlobalSize(h_eff) >= 4 {
                            let eff = *p_eff;
                            // DROPEFFECT_COPY = 1, DROPEFFECT_MOVE = 2: ignore pure move/cut
                            if (eff & 0x0002) != 0 && (eff & 0x0001) == 0 {
                                is_move_only = true;
                            }
                        }
                        GlobalUnlock(h_eff);
                    }
                }
            }

            if !is_move_only {
                has_copy_files = true;
                if include_files {
                    let h_drop = GetClipboardData(CF_HDROP);
                    if !h_drop.is_null() {
                        let count = DragQueryFileW(h_drop, 0xFFFF_FFFF, ptr::null_mut(), 0);
                        let capped = count.min(64);
                        for i in 0..capped {
                            let req_len = DragQueryFileW(h_drop, i, ptr::null_mut(), 0);
                            if req_len == 0 || req_len > 32_768 {
                                continue;
                            }
                            let mut buf = vec![0u16; (req_len as usize) + 1];
                            let copied = DragQueryFileW(h_drop, i, buf.as_mut_ptr(), req_len + 1);
                            if copied > 0 {
                                raw_paths.push(String::from_utf16_lossy(&buf[..copied as usize]));
                            }
                        }
                    }
                }
            }
        }

        let mut skip_cache = false;
        let bundle = if include_files && !raw_paths.is_empty() {
            clip_guard.close_clipboard();
            let files = super::build_clipboard_file_entries(&raw_paths, 64);
            if !files.is_empty() {
                super::LocalClipboardBundle {
                    kind: "files".into(),
                    text: String::new(),
                    files,
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64: None,
                    image_sha256: None,
                }
            } else {
                super::LocalClipboardBundle {
                    kind: "empty".into(),
                    text: String::new(),
                    files: Vec::new(),
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64: None,
                    image_sha256: None,
                }
            }
        } else {
            let mut text = String::new();
            if (include_files || !has_copy_files) && IsClipboardFormatAvailable(CF_UNICODETEXT) != 0
            {
                let h = GetClipboardData(CF_UNICODETEXT);
                if !h.is_null() {
                    let ptr_u16 = GlobalLock(h) as *const u16;
                    if !ptr_u16.is_null() {
                        let max_u16 = (GlobalSize(h) / std::mem::size_of::<u16>()).min(1_048_576);
                        let mut len = 0usize;
                        while len < max_u16 && *ptr_u16.add(len) != 0 {
                            len += 1;
                        }
                        if len > 0 {
                            let slice = std::slice::from_raw_parts(ptr_u16, len);
                            text = String::from_utf16_lossy(slice);
                        }
                        GlobalUnlock(h);
                    }
                }
            }

            let mut text_was_binary_png = false;
            if !text.is_empty() && super::looks_like_binary_png_text(&text) {
                text_was_binary_png = true;
                let text_len = text.len();
                text.clear();
                static LAST_BIN_PNG_WARN_MS: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let now_ms = super::now_clipboard_epoch_ms();
                let prev = LAST_BIN_PNG_WARN_MS.load(std::sync::atomic::Ordering::Relaxed);
                if now_ms.saturating_sub(prev) >= 8_000
                    && LAST_BIN_PNG_WARN_MS
                        .compare_exchange(
                            prev,
                            now_ms,
                            std::sync::atomic::Ordering::Relaxed,
                            std::sync::atomic::Ordering::Relaxed,
                        )
                        .is_ok()
                {
                    tracing::warn!(
                        seq,
                        text_len,
                        "[WARN] [clipboard] CF_UNICODETEXT matched binary PNG header; cleared text and forcing image probe"
                    );
                }
            }

            let png_fmt_name = wide_z("PNG");
            let cf_png = RegisterClipboardFormatW(png_fmt_name.as_ptr());
            let image_png_fmt_name = wide_z("image/png");
            let cf_image_png = RegisterClipboardFormatW(image_png_fmt_name.as_ptr());

            let png_avail = cf_png != 0 && IsClipboardFormatAvailable(cf_png) != 0;
            let image_png_avail = cf_image_png != 0 && IsClipboardFormatAvailable(cf_image_png) != 0;
            let dibv5_avail = IsClipboardFormatAvailable(CF_DIBV5) != 0;
            let dib_avail = IsClipboardFormatAvailable(CF_DIB) != 0;
            let image_format_present = png_avail || image_png_avail || dibv5_avail || dib_avail;

            let probe_image = image_format_present
                && (text_was_binary_png
                    || (!include_files && has_copy_files)
                    || should_prefer_win_clipboard_image_over_text(&text));

            let mut raw_png: Option<Vec<u8>> = None;
            let mut raw_image_png: Option<Vec<u8>> = None;
            let mut raw_dib_v5: Option<Vec<u8>> = None;
            let mut raw_dib_legacy: Option<Vec<u8>> = None;
            if probe_image {
                if png_avail {
                    raw_png =
                        read_win_clipboard_global_bytes(cf_png, MAX_WIN_CLIPBOARD_RAW_PNG_BYTES);
                }
                if image_png_avail {
                    raw_image_png = read_win_clipboard_global_bytes(
                        cf_image_png,
                        MAX_WIN_CLIPBOARD_RAW_PNG_BYTES,
                    );
                }
                if dibv5_avail {
                    raw_dib_v5 = read_win_clipboard_global_bytes(CF_DIBV5, 64 * 1024 * 1024);
                }
                if dib_avail {
                    raw_dib_legacy = read_win_clipboard_global_bytes(CF_DIB, 64 * 1024 * 1024);
                }
            }
            clip_guard.close_clipboard();

            let raw_png_len = raw_png.as_ref().map_or(0, Vec::len);
            let raw_image_png_len = raw_image_png.as_ref().map_or(0, Vec::len);
            let raw_dibv5_len = raw_dib_v5.as_ref().map_or(0, Vec::len);
            let raw_dib_len = raw_dib_legacy.as_ref().map_or(0, Vec::len);

            let decoded_png = if probe_image {
                raw_png
                    .and_then(super::fit_clipboard_png_bytes)
                    .or_else(|| raw_image_png.and_then(super::fit_clipboard_png_bytes))
                    .or_else(|| raw_dib_v5.as_deref().and_then(super::dib_to_png_bytes))
                    .or_else(|| raw_dib_legacy.as_deref().and_then(super::dib_to_png_bytes))
            } else {
                None
            };

            if probe_image && decoded_png.is_none() {
                maybe_warn_win_clipboard_image_failure(
                    seq,
                    png_avail,
                    image_png_avail,
                    dibv5_avail,
                    dib_avail,
                    raw_png_len,
                    raw_image_png_len,
                    raw_dibv5_len,
                    raw_dib_len,
                );
            }

            let trimmed_text = text.trim();
            let decision = decide_win_clipboard_format(WinClipboardFormatProbe {
                include_files,
                has_copy_files,
                has_resolved_file_paths: false,
                has_image_data: decoded_png.is_some(),
                has_text: !trimmed_text.is_empty(),
                text_is_multiline: trimmed_text.contains('\n') || trimmed_text.contains('\r'),
                text_char_len: trimmed_text.chars().count(),
            });

            match decision {
                WinClipboardFormatDecision::OpaqueFiles => {
                    if probe_image && decoded_png.is_none() {
                        skip_cache = true;
                    }
                    super::LocalClipboardBundle {
                        kind: "files".into(),
                        text: String::new(),
                        files: Vec::new(),
                        seq,
                        updated_at_ms,
                        age_ms,
                        image_png_base64: None,
                        image_sha256: None,
                    }
                }
                WinClipboardFormatDecision::Image => {
                    let png_bytes = decoded_png.unwrap_or_default();
                    super::LocalClipboardBundle {
                        kind: "image".into(),
                        text: String::new(),
                        files: Vec::new(),
                        seq,
                        updated_at_ms,
                        age_ms,
                        image_png_base64: Some(kuku_remote::base64_encode(&png_bytes)),
                        image_sha256: Some(super::sha256_hex_bytes(&png_bytes)),
                    }
                }
                WinClipboardFormatDecision::Text => super::LocalClipboardBundle {
                    kind: "text".into(),
                    text,
                    files: Vec::new(),
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64: None,
                    image_sha256: None,
                },
                WinClipboardFormatDecision::Files | WinClipboardFormatDecision::Empty => {
                    if probe_image && decoded_png.is_none() {
                        skip_cache = true;
                    }
                    super::LocalClipboardBundle {
                        kind: "empty".into(),
                        text: String::new(),
                        files: Vec::new(),
                        seq,
                        updated_at_ms,
                        age_ms,
                        image_png_base64: None,
                        image_sha256: None,
                    }
                }
            }
        };
        if seq != 0
            && !skip_cache
            && let Ok(mut guard) = cache.lock()
        {
            *guard = Some((seq, include_files, bundle.clone()));
        }
        Ok(bundle)
    }
}

pub fn read_local_clipboard_bundle() -> Result<super::LocalClipboardBundle, String> {
    read_local_clipboard_bundle_ex(crate::is_clipboard_file_sync_enabled())
}

pub fn open_files_and_folders_privacy_settings() -> Result<bool, String> {
    Ok(false)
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
    let mut utf16: Vec<u16> = Vec::new();
    for entry in &entries {
        utf16.extend(entry.local_path.encode_utf16());
        utf16.push(0);
    }
    utf16.push(0);

    let drop_hdr_size = size_of::<WIN_DROPFILES>();
    let total_bytes = drop_hdr_size + utf16.len() * std::mem::size_of::<u16>();

    let mut clip_guard = WinClipboardGuard::lock_only();
    clip_guard.open()?;
    unsafe {
        let h_drop = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes);
        if h_drop.is_null() {
            let err = GetLastError();
            clip_guard.close_clipboard();
            return Err(format!("GlobalAlloc({total_bytes}) failed (win32 err={err})"));
        }
        let p_drop = GlobalLock(h_drop) as *mut u8;
        if p_drop.is_null() {
            let err = GetLastError();
            GlobalFree(h_drop);
            clip_guard.close_clipboard();
            return Err(format!("GlobalLock(CF_HDROP) failed (win32 err={err})"));
        }
        let header = WIN_DROPFILES {
            p_files: drop_hdr_size as u32,
            pt: POINT { x: 0, y: 0 },
            f_nc: 0,
            f_wide: 1,
        };
        ptr::write_unaligned(p_drop.cast::<WIN_DROPFILES>(), header);
        ptr::copy_nonoverlapping(
            utf16.as_ptr().cast::<u8>(),
            p_drop.add(drop_hdr_size),
            utf16.len() * std::mem::size_of::<u16>(),
        );
        GlobalUnlock(h_drop);

        let drop_eff_name = wide_z("Preferred DropEffect");
        let cf_drop_eff = RegisterClipboardFormatW(drop_eff_name.as_ptr());
        let h_eff = if cf_drop_eff != 0 {
            let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4);
            if !h.is_null() {
                let p = GlobalLock(h) as *mut u32;
                if !p.is_null() {
                    *p = 1; // DROPEFFECT_COPY
                    GlobalUnlock(h);
                    h
                } else {
                    GlobalFree(h);
                    ptr::null_mut()
                }
            } else {
                ptr::null_mut()
            }
        } else {
            ptr::null_mut()
        };

        if EmptyClipboard() == 0 {
            let err = GetLastError();
            GlobalFree(h_drop);
            if !h_eff.is_null() {
                GlobalFree(h_eff);
            }
            clip_guard.close_clipboard();
            return Err(format!("EmptyClipboard failed (win32 err={err})"));
        }
        if SetClipboardData(CF_HDROP, h_drop).is_null() {
            let err = GetLastError();
            GlobalFree(h_drop);
            if !h_eff.is_null() {
                GlobalFree(h_eff);
            }
            clip_guard.close_clipboard();
            return Err(format!("SetClipboardData(CF_HDROP) failed (win32 err={err})"));
        }
        if !h_eff.is_null() && SetClipboardData(cf_drop_eff, h_eff).is_null() {
            GlobalFree(h_eff);
        }
        clip_guard.close_clipboard();
        let next_seq = u64::from(GetClipboardSequenceNumber());
        super::stamp_clipboard_write_seq(next_seq, super::now_clipboard_epoch_ms());
        clear_win_clipboard_bundle_cache();
        Ok(next_seq)
    }
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn write_local_clipboard_image(png_bytes: &[u8]) -> Result<u64, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_set_image(png_bytes);
    }
    let dib_bytes = super::png_to_dib_bytes(png_bytes)?;
    let mut clip_guard = WinClipboardGuard::lock_only();
    clip_guard.open()?;
    unsafe {
        let h_dib = match alloc_win_clipboard_hglobal(&dib_bytes) {
            Ok(h) => h,
            Err(e) => {
                clip_guard.close_clipboard();
                return Err(e);
            }
        };
        let png_fmt_name = wide_z("PNG");
        let cf_png = RegisterClipboardFormatW(png_fmt_name.as_ptr());
        let h_png = if cf_png != 0 {
            alloc_win_clipboard_hglobal(png_bytes).ok()
        } else {
            None
        };
        if EmptyClipboard() == 0 {
            let err = GetLastError();
            GlobalFree(h_dib);
            if let Some(hp) = h_png {
                GlobalFree(hp);
            }
            clip_guard.close_clipboard();
            return Err(format!("EmptyClipboard failed (win32 err={err})"));
        }
        if SetClipboardData(CF_DIB, h_dib).is_null() {
            let err = GetLastError();
            GlobalFree(h_dib);
            if let Some(hp) = h_png {
                GlobalFree(hp);
            }
            clip_guard.close_clipboard();
            return Err(format!("SetClipboardData(CF_DIB) failed (win32 err={err})"));
        }
        if let Some(hp) = h_png
            && SetClipboardData(cf_png, hp).is_null()
        {
            GlobalFree(hp);
        }
        clip_guard.close_clipboard();
        let next_seq = u64::from(GetClipboardSequenceNumber());
        super::stamp_clipboard_write_seq(next_seq, super::now_clipboard_epoch_ms());
        clear_win_clipboard_bundle_cache();
        Ok(next_seq)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinComVariant {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    l_val: i64,
    pad: i64,
}

impl WinComVariant {
    const fn empty() -> Self {
        Self {
            vt: 0, // VT_EMPTY
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            l_val: 0,
            pad: 0,
        }
    }

    const fn i4(v: i32) -> Self {
        Self {
            vt: 3, // VT_I4
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            l_val: v as i64,
            pad: 0,
        }
    }
}

#[repr(C)]
struct WinFormatEtc {
    cf_format: u16,
    ptd: *mut c_void,
    dw_aspect: u32,
    lindex: i32,
    tymed: u32,
}

#[repr(C)]
struct WinStgMedium {
    tymed: u32,
    u: *mut c_void,
    p_unk_for_release: *mut c_void,
}

const CLSID_SHELL_WINDOWS: windows::core::GUID =
    windows::core::GUID::from_u128(0x9BA05972_F6A8_11CF_A442_00A0C90A8F39);
const IID_ISHELL_WINDOWS: windows::core::GUID =
    windows::core::GUID::from_u128(0x85CB6900_4D95_11CF_960C_0080C7F4EE85);
const IID_ISERVICE_PROVIDER: windows::core::GUID =
    windows::core::GUID::from_u128(0x6D5140C1_7436_11CE_8034_00AA006009FA);
const SID_STOP_LEVEL_BROWSER: windows::core::GUID =
    windows::core::GUID::from_u128(0x4C96BE40_915C_11CF_99D3_00AA004AE837);
const IID_ISHELL_BROWSER: windows::core::GUID =
    windows::core::GUID::from_u128(0x000214E2_0000_0000_C000_000000000046);
const IID_IFOLDER_VIEW: windows::core::GUID =
    windows::core::GUID::from_u128(0xCDE725B0_CCC9_4519_917E_325D72FAB4CE);
const IID_IPERSIST_FOLDER2: windows::core::GUID =
    windows::core::GUID::from_u128(0x1AC3D9F0_175C_11D1_95BE_00609797EA4F);
const IID_IDATA_OBJECT: windows::core::GUID =
    windows::core::GUID::from_u128(0x0000010E_0000_0000_C000_000000000046);
const FOLDERID_DESKTOP_GUID: windows::core::GUID =
    windows::core::GUID::from_u128(0xB4BFCC3A_DB2C_424C_B029_7FE99A87C641);

unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        unsafe {
            let vtbl = *(ptr as *const *const usize);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vtbl.add(2));
            let _ = release(ptr);
        }
    }
}

unsafe fn com_query_interface(
    ptr: *mut c_void,
    riid: &windows::core::GUID,
) -> Option<*mut c_void> {
    if ptr.is_null() {
        return None;
    }
    unsafe {
        let vtbl = *(ptr as *const *const usize);
        let qi: unsafe extern "system" fn(
            *mut c_void,
            *const windows::core::GUID,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(*vtbl);
        let mut out: *mut c_void = ptr::null_mut();
        if qi(ptr, riid, &mut out) >= 0 && !out.is_null() {
            Some(out)
        } else {
            None
        }
    }
}

fn win_hwnd_class_name(hwnd: *mut c_void) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn win_hwnd_exe_basename(hwnd: *mut c_void) -> String {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    if hwnd.is_null() {
        return String::new();
    }
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return String::new();
        }
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hproc.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len);
        let _ = CloseHandle(hproc);
        if ok == 0 || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/']).next().unwrap_or("").to_owned()
    }
}

fn resolve_windows_desktop_dir() -> Option<String> {
    unsafe {
        let mut psz: *mut u16 = ptr::null_mut();
        if SHGetKnownFolderPath(&FOLDERID_DESKTOP_GUID, 0, ptr::null_mut(), &mut psz) >= 0
            && !psz.is_null()
        {
            let mut len = 0usize;
            while len < 4096 && *psz.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(psz, len));
            windows::Win32::System::Com::CoTaskMemFree(Some(psz.cast()));
            if !s.is_empty() && std::path::Path::new(&s).is_dir() {
                return Some(s);
            }
        }
    }
    std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .map(|p| p.join("Desktop"))
        .filter(|p| p.is_dir())
        .map(|p| p.to_string_lossy().into_owned())
}

unsafe fn shell_browser_from_dispatch(p_disp: *mut c_void) -> Option<*mut c_void> {
    unsafe {
        let p_sp = com_query_interface(p_disp, &IID_ISERVICE_PROVIDER)?;
        let vtbl = *(p_sp as *const *const usize);
        let query_service: unsafe extern "system" fn(
            *mut c_void,
            *const windows::core::GUID,
            *const windows::core::GUID,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(*vtbl.add(3));
        let mut p_sb: *mut c_void = ptr::null_mut();
        let hr = query_service(p_sp, &SID_STOP_LEVEL_BROWSER, &IID_ISHELL_BROWSER, &mut p_sb);
        com_release(p_sp);
        if hr >= 0 && !p_sb.is_null() {
            Some(p_sb)
        } else {
            None
        }
    }
}

unsafe fn active_shell_view_for_explorer_root(
    p_sw: *mut c_void,
    target_root_hwnd: usize,
) -> Option<*mut c_void> {
    const GA_ROOT: u32 = 2;
    unsafe {
        let sw_vtbl = *(p_sw as *const *const usize);
        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
            std::mem::transmute(*sw_vtbl.add(7));
        let item_fn: unsafe extern "system" fn(
            *mut c_void,
            WinComVariant,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(*sw_vtbl.add(8));

        let mut count: i32 = 0;
        if get_count(p_sw, &mut count) < 0 || count <= 0 {
            return None;
        }
        let mut fallback_sb: *mut c_void = ptr::null_mut();
        let mut active_sb: *mut c_void = ptr::null_mut();
        for idx in 0..count.min(64) {
            let mut p_disp: *mut c_void = ptr::null_mut();
            if item_fn(p_sw, WinComVariant::i4(idx), &mut p_disp) < 0 || p_disp.is_null() {
                continue;
            }
            let Some(p_sb) = shell_browser_from_dispatch(p_disp) else {
                com_release(p_disp);
                continue;
            };
            com_release(p_disp);

            let sb_vtbl = *(p_sb as *const *const usize);
            let get_window: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(*sb_vtbl.add(3));
            let mut tab_hwnd: *mut c_void = ptr::null_mut();
            if get_window(p_sb, &mut tab_hwnd) < 0 || tab_hwnd.is_null() {
                com_release(p_sb);
                continue;
            }
            let root = GetAncestor(tab_hwnd, GA_ROOT);
            let matches_root = (root as usize == target_root_hwnd)
                || (tab_hwnd as usize == target_root_hwnd);
            if !matches_root {
                com_release(p_sb);
                continue;
            }
            if IsWindowVisible(tab_hwnd) != 0 {
                if !fallback_sb.is_null() {
                    com_release(fallback_sb);
                }
                active_sb = p_sb;
                break;
            }
            if fallback_sb.is_null() {
                fallback_sb = p_sb;
            } else {
                com_release(p_sb);
            }
        }

        let chosen_sb = if !active_sb.is_null() {
            active_sb
        } else {
            fallback_sb
        };
        if chosen_sb.is_null() {
            return None;
        }
        let sb_vtbl = *(chosen_sb as *const *const usize);
        let query_active_view: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*sb_vtbl.add(15));
        let mut p_sv: *mut c_void = ptr::null_mut();
        let hr = query_active_view(chosen_sb, &mut p_sv);
        com_release(chosen_sb);
        if hr >= 0 && !p_sv.is_null() {
            Some(p_sv)
        } else {
            None
        }
    }
}

unsafe fn desktop_shell_view(p_sw: *mut c_void) -> Option<*mut c_void> {
    const SWC_DESKTOP: i32 = 8;
    const SWFO_NEEDDISPATCH: i32 = 1;
    unsafe {
        let sw_vtbl = *(p_sw as *const *const usize);
        let find_window_sw: unsafe extern "system" fn(
            *mut c_void,
            *const WinComVariant,
            *const WinComVariant,
            i32,
            *mut i32,
            i32,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(*sw_vtbl.add(15));
        let empty = WinComVariant::empty();
        let mut desk_hwnd: i32 = 0;
        let mut p_disp: *mut c_void = ptr::null_mut();
        if find_window_sw(
            p_sw,
            &empty,
            &empty,
            SWC_DESKTOP,
            &mut desk_hwnd,
            SWFO_NEEDDISPATCH,
            &mut p_disp,
        ) < 0
            || p_disp.is_null()
        {
            return None;
        }
        let p_sb = shell_browser_from_dispatch(p_disp);
        com_release(p_disp);
        let p_sb = p_sb?;
        let sb_vtbl = *(p_sb as *const *const usize);
        let query_active_view: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*sb_vtbl.add(15));
        let mut p_sv: *mut c_void = ptr::null_mut();
        let hr = query_active_view(p_sb, &mut p_sv);
        com_release(p_sb);
        if hr >= 0 && !p_sv.is_null() {
            Some(p_sv)
        } else {
            None
        }
    }
}

unsafe fn extract_folder_path_from_shell_view(p_sv: *mut c_void) -> Option<String> {
    unsafe {
        let p_fv = com_query_interface(p_sv, &IID_IFOLDER_VIEW)?;
        let fv_vtbl = *(p_fv as *const *const usize);
        let get_folder: unsafe extern "system" fn(
            *mut c_void,
            *const windows::core::GUID,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(*fv_vtbl.add(5));
        let mut p_pf2: *mut c_void = ptr::null_mut();
        let hr_pf = get_folder(p_fv, &IID_IPERSIST_FOLDER2, &mut p_pf2);
        com_release(p_fv);
        if hr_pf < 0 || p_pf2.is_null() {
            return None;
        }
        let pf_vtbl = *(p_pf2 as *const *const usize);
        let get_cur_folder: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*pf_vtbl.add(5));
        let mut pidl: *mut c_void = ptr::null_mut();
        let hr_pidl = get_cur_folder(p_pf2, &mut pidl);
        com_release(p_pf2);
        if hr_pidl < 0 || pidl.is_null() {
            return None;
        }
        let mut path_buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr());
        windows::Win32::System::Com::CoTaskMemFree(Some(pidl));
        if ok == 0 {
            return None;
        }
        let len = path_buf.iter().position(|&c| c == 0).unwrap_or(0);
        if len == 0 {
            return None;
        }
        let dir = String::from_utf16_lossy(&path_buf[..len]);
        if std::path::Path::new(&dir).is_dir() {
            Some(dir)
        } else {
            None
        }
    }
}

unsafe fn extract_selected_paths_from_shell_view(p_sv: *mut c_void) -> Vec<String> {
    const SVGIO_SELECTION: u32 = 0x0000_0001;
    const DVASPECT_CONTENT: u32 = 1;
    const TYMED_HGLOBAL: u32 = 1;
    let mut out = Vec::new();
    unsafe {
        let sv_vtbl = *(p_sv as *const *const usize);
        let get_item_obj: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const windows::core::GUID,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(*sv_vtbl.add(15));
        let mut p_do: *mut c_void = ptr::null_mut();
        if get_item_obj(p_sv, SVGIO_SELECTION, &IID_IDATA_OBJECT, &mut p_do) < 0 || p_do.is_null() {
            return out;
        }
        let do_vtbl = *(p_do as *const *const usize);
        let get_data: unsafe extern "system" fn(
            *mut c_void,
            *const WinFormatEtc,
            *mut WinStgMedium,
        ) -> i32 = std::mem::transmute(*do_vtbl.add(3));
        let fmt = WinFormatEtc {
            cf_format: CF_HDROP as u16,
            ptd: ptr::null_mut(),
            dw_aspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL,
        };
        let mut stg = WinStgMedium {
            tymed: 0,
            u: ptr::null_mut(),
            p_unk_for_release: ptr::null_mut(),
        };
        if get_data(p_do, &fmt, &mut stg) >= 0 {
            if stg.tymed == TYMED_HGLOBAL && !stg.u.is_null() {
                let count = DragQueryFileW(stg.u, 0xFFFF_FFFF, ptr::null_mut(), 0).min(64);
                for i in 0..count {
                    let req_len = DragQueryFileW(stg.u, i, ptr::null_mut(), 0);
                    if req_len > 0 && req_len <= 32_768 {
                        let mut buf = vec![0u16; (req_len as usize) + 1];
                        let copied = DragQueryFileW(stg.u, i, buf.as_mut_ptr(), req_len + 1);
                        if copied > 0 {
                            out.push(String::from_utf16_lossy(&buf[..copied as usize]));
                        }
                    }
                }
            }
            ReleaseStgMedium(&mut stg);
        }
        com_release(p_do);
    }
    out
}

fn run_on_sta_shell_windows<T, F>(f: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce(*mut c_void) -> Option<T> + Send + 'static,
{
    const CLSCTX_ALL_SHELL: u32 = 0x1 | 0x4; // CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("kuku-win-shell-sta".into())
        .spawn(move || unsafe {
            let hr = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            let should_uninit = hr.is_ok();
            let mut p_sw: *mut c_void = ptr::null_mut();
            let res = if CoCreateInstance(
                &CLSID_SHELL_WINDOWS,
                ptr::null_mut(),
                CLSCTX_ALL_SHELL,
                &IID_ISHELL_WINDOWS,
                &mut p_sw,
            ) >= 0
                && !p_sw.is_null()
            {
                let r = f(p_sw);
                com_release(p_sw);
                r
            } else {
                None
            };
            if should_uninit {
                CoUninitialize();
            }
            let _ = tx.send(res);
        });
    rx.recv_timeout(std::time::Duration::from_millis(320))
        .ok()
        .flatten()
}

pub fn resolve_drop_target_at(
    monitor: &DesktopMonitorInfo,
    norm_x: u16,
    norm_y: u16,
) -> super::LocalDropTargetHint {
    if cfg!(test) {
        return super::LocalDropTargetHint {
            target_kind: "desktop".into(),
            target_dir: Some("@desktop".into()),
            display_label: "Desktop".into(),
            prefer_clipboard_paste: false,
        };
    }
    const GA_ROOT: u32 = 2;
    let (mx, my) = super::map_pointer_to_monitor(monitor, i32::from(norm_x), i32::from(norm_y));
    let pt = POINT {
        x: mx.round() as i32,
        y: my.round() as i32,
    };
    let hwnd = unsafe { WindowFromPoint(pt) };
    if hwnd.is_null() {
        if let Some(desk) = resolve_windows_desktop_dir() {
            return super::LocalDropTargetHint {
                target_kind: "desktop".into(),
                target_dir: Some(desk),
                display_label: "Desktop".into(),
                prefer_clipboard_paste: false,
            };
        }
        return super::LocalDropTargetHint {
            target_kind: "fallback".into(),
            target_dir: None,
            display_label: String::new(),
            prefer_clipboard_paste: false,
        };
    }
    let child_cls = win_hwnd_class_name(hwnd);
    let root_hwnd = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let eff_root = if root_hwnd.is_null() { hwnd } else { root_hwnd };
    let root_cls = win_hwnd_class_name(eff_root);

    if (matches!(root_cls.as_str(), "Progman" | "WorkerW")
        || matches!(child_cls.as_str(), "Progman" | "WorkerW"))
        && let Some(desk) = resolve_windows_desktop_dir()
    {
        return super::LocalDropTargetHint {
            target_kind: "desktop".into(),
            target_dir: Some(desk),
            display_label: "Desktop".into(),
            prefer_clipboard_paste: false,
        };
    }

    if matches!(root_cls.as_str(), "CabinetWClass" | "ExploreWClass") {
        let root_addr = eff_root as usize;
        if let Some(folder_dir) = run_on_sta_shell_windows(move |p_sw| unsafe {
            let p_sv = active_shell_view_for_explorer_root(p_sw, root_addr)?;
            let dir = extract_folder_path_from_shell_view(p_sv);
            com_release(p_sv);
            dir
        }) {
            let label = std::path::Path::new(&folder_dir)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&folder_dir)
                .to_owned();
            return super::LocalDropTargetHint {
                target_kind: "explorer".into(),
                target_dir: Some(folder_dir),
                display_label: label,
                prefer_clipboard_paste: false,
            };
        }
        return super::LocalDropTargetHint {
            target_kind: "explorer".into(),
            target_dir: None,
            display_label: "Explorer".into(),
            prefer_clipboard_paste: true,
        };
    }

    super::LocalDropTargetHint {
        target_kind: "app_window".into(),
        target_dir: None,
        display_label: root_cls,
        prefer_clipboard_paste: true,
    }
}

pub fn inspect_active_file_drag() -> super::LocalClipboardBundle {
    let empty_drag = || super::LocalClipboardBundle {
        kind: "empty".into(),
        ..Default::default()
    };
    if cfg!(test) {
        return empty_drag();
    }
    const VK_LBUTTON: i32 = 0x01;
    const GA_ROOT: u32 = 2;
    const GUI_INMOVESIZE: u32 = 0x0000_0002;
    const WM_NCHITTEST: u32 = 0x0084;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;
    const HTCAPTION: usize = 2;

    let remote_held = WIN_DRAG_LEFT_HELD.load(Ordering::Relaxed);
    let hw_held = (unsafe { GetAsyncKeyState(VK_LBUTTON) } as u16 & 0x8000) != 0;
    if !remote_held && !hw_held {
        return empty_drag();
    }

    let mut cur_pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut cur_pt) } == 0 {
        return empty_drag();
    }
    let down_x = WIN_DRAG_DOWN_X.load(Ordering::Relaxed);
    let down_y = WIN_DRAG_DOWN_Y.load(Ordering::Relaxed);
    if remote_held {
        let dx = (cur_pt.x - down_x) as f64;
        let dy = (cur_pt.y - down_y) as f64;
        if dx.hypot(dy) < 12.0 {
            return empty_drag();
        }
    }

    let origin_pt = if remote_held {
        POINT {
            x: down_x,
            y: down_y,
        }
    } else {
        cur_pt
    };
    let down_hwnd = unsafe { WindowFromPoint(origin_pt) };
    if down_hwnd.is_null() {
        return empty_drag();
    }

    let tid = unsafe { GetWindowThreadProcessId(down_hwnd, ptr::null_mut()) };
    if tid != 0 {
        let mut gti: GUITHREADINFO = unsafe { zeroed() };
        gti.cb_size = size_of::<GUITHREADINFO>() as u32;
        if unsafe { GetGUIThreadInfo(tid, &mut gti) } != 0 && (gti.flags & GUI_INMOVESIZE) != 0 {
            return empty_drag();
        }
    }

    let child_cls = win_hwnd_class_name(down_hwnd);
    let root_hwnd = unsafe { GetAncestor(down_hwnd, GA_ROOT) };
    let eff_root = if root_hwnd.is_null() {
        down_hwnd
    } else {
        root_hwnd
    };
    let root_cls = win_hwnd_class_name(eff_root);

    let is_desktop = matches!(root_cls.as_str(), "Progman" | "WorkerW")
        || matches!(child_cls.as_str(), "Progman" | "WorkerW");
    let is_explorer_file_canvas = matches!(root_cls.as_str(), "CabinetWClass" | "ExploreWClass")
        && matches!(
            child_cls.as_str(),
            "DirectUIHWND" | "SysListView32" | "SHELLDLL_DefView"
        );

    if !is_desktop && !is_explorer_file_canvas {
        return empty_drag();
    }

    if !is_desktop {
        let mut hit: usize = 0;
        let lparam = ((origin_pt.y as i16 as u16 as usize) << 16)
            | (origin_pt.x as i16 as u16 as usize);
        if unsafe {
            SendMessageTimeoutW(
                eff_root,
                WM_NCHITTEST,
                0,
                lparam as isize,
                SMTO_ABORTIFHUNG,
                50,
                &mut hit,
            )
        } != 0
            && (hit == HTCAPTION || (10..=17).contains(&hit))
        {
            return empty_drag();
        }
    }

    let root_addr = eff_root as usize;
    let raw_paths = run_on_sta_shell_windows(move |p_sw| unsafe {
        let p_sv = if is_desktop {
            desktop_shell_view(p_sw)?
        } else {
            active_shell_view_for_explorer_root(p_sw, root_addr)?
        };
        let paths = extract_selected_paths_from_shell_view(p_sv);
        com_release(p_sv);
        Some(paths)
    })
    .unwrap_or_default();

    let files = super::build_clipboard_file_entries(&raw_paths, 64);
    if files.is_empty() {
        return empty_drag();
    }
    let fp = files
        .iter()
        .map(|f| f.local_path.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let seq = super::fast_hash_frame_u64(fp.as_bytes()).max(1);
    super::LocalClipboardBundle {
        kind: "files".into(),
        files,
        seq,
        ..Default::default()
    }
}

pub fn start_native_outbound_file_drag(
    hwnd_raw: usize,
    paths: &[String],
) -> Result<bool, String> {
    if cfg!(test) {
        return Ok(false);
    }
    const DROPEFFECT_COPY: u32 = 1;
    let entries = super::build_clipboard_file_entries(paths, 64);
    if entries.is_empty() {
        return Err("NO_VALID_DRAG_FILES: no existing local files to drag".into());
    }
    unsafe {
        let mut pidls: Vec<*mut c_void> = Vec::with_capacity(entries.len());
        for entry in &entries {
            let wide = wide_z(&entry.local_path);
            let mut pidl: *mut c_void = ptr::null_mut();
            if SHParseDisplayName(wide.as_ptr(), ptr::null_mut(), &mut pidl, 0, ptr::null_mut())
                >= 0
                && !pidl.is_null()
            {
                pidls.push(pidl);
            }
        }
        if pidls.is_empty() {
            return Err("WIN_OUTBOUND_DRAG_PIDL_FAILED: could not parse file PIDLs".into());
        }
        let const_pidls: Vec<*const c_void> = pidls.iter().map(|&p| p as *const c_void).collect();
        let mut p_do: *mut c_void = ptr::null_mut();
        let hr_do = SHCreateDataObject(
            ptr::null(),
            const_pidls.len() as u32,
            const_pidls.as_ptr(),
            ptr::null_mut(),
            &IID_IDATA_OBJECT,
            &mut p_do,
        );
        for pidl in pidls {
            ILFree(pidl);
        }
        if hr_do < 0 || p_do.is_null() {
            return Err(format!("SHCreateDataObject failed (hr=0x{hr_do:08x})"));
        }
        let mut effect: u32 = 0;
        let hr_drag = SHDoDragDrop(
            hwnd_raw as *mut c_void,
            p_do,
            ptr::null_mut(),
            DROPEFFECT_COPY,
            &mut effect,
        );
        com_release(p_do);
        Ok(hr_drag >= 0)
    }
}

static WIN_BLACKOUT_WANTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_BLACKOUT_THREAD_RUNNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_BLACKOUT_HWND: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);
static WIN_BLACKOUT_TEARDOWN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_BLACKOUT_DELEGATED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_BLACKOUT_LOCAL_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static WIN_BLACKOUT_MANAGE_CURSOR: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);
type BlackoutSyncNotify = (
    std::sync::Mutex<Option<Result<(), String>>>,
    std::sync::Condvar,
);
static WIN_BLACKOUT_SYNC_NOTIFY: std::sync::OnceLock<BlackoutSyncNotify> =
    std::sync::OnceLock::new();

const BLACKOUT_SWP_FLAGS: u32 = 0x0010 | 0x0040 | 0x0400; // SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOSENDCHANGING
const BLACK_BRUSH: i32 = 4;

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
struct WINDOWPOS {
    hwnd: *mut c_void,
    hwnd_insert_after: *mut c_void,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
}

fn is_process_uiaccess_win32() -> bool {
    static UIACCESS_CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *UIACCESS_CACHE.get_or_init(|| {
        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_UIACCESS_CLASS: u32 = 26;
        unsafe {
            let mut token: *mut c_void = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0
                || token.is_null()
            {
                return false;
            }
            let mut ui_access: u32 = 0;
            let mut ret_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TOKEN_UIACCESS_CLASS,
                (&mut ui_access as *mut u32) as *mut c_void,
                size_of::<u32>() as u32,
                &mut ret_len,
            );
            let _ = CloseHandle(token);
            ok != 0 && ui_access != 0
        }
    })
}

const WIN_BLACKOUT_WM_DWMCOMPOSITIONCHANGED: u32 = 0x031E;
const WM_DWMCOMPOSITIONCHANGED: u32 = WIN_BLACKOUT_WM_DWMCOMPOSITIONCHANGED;

type DwmSetWindowAttributeFn =
    unsafe extern "system" fn(*mut c_void, u32, *const c_void, u32) -> i32;

fn load_dwm_set_window_attribute() -> Option<DwmSetWindowAttributeFn> {
    static DWM_SET_WINDOW_ATTRIBUTE_FN: std::sync::OnceLock<Option<DwmSetWindowAttributeFn>> =
        std::sync::OnceLock::new();
    *DWM_SET_WINDOW_ATTRIBUTE_FN.get_or_init(|| unsafe {
        let dwmapi = wide_z("dwmapi.dll");
        // Hold our own module reference so the cached function pointer stays valid for process lifetime.
        let hmod = LoadLibraryW(dwmapi.as_ptr());
        if hmod.is_null() {
            return None;
        }
        let proc = GetProcAddress(hmod, c"DwmSetWindowAttribute".as_ptr());
        if proc.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*const c_void, DwmSetWindowAttributeFn>(
                proc,
            ))
        }
    })
}

/// Applies native Windows 11 rounded corners (`DWMWA_WINDOW_CORNER_PREFERENCE = 33`,
/// `DWMWCP_ROUND = 2`) to a frameless top-level window such as `host-guard-banner`.
/// Safe no-op returning `false` on Windows 10 (`build < 22000`) or invalid HWNDs.
pub fn set_win_window_rounded_corners(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 || windows_build_number() < 22000 {
        return false;
    }
    let hwnd = hwnd_raw as *mut c_void;
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
    }
    let Some(set_attr) = load_dwm_set_window_attribute() else {
        return false;
    };
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;
    let pref: u32 = DWMWCP_ROUND;
    let hr = unsafe {
        set_attr(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&pref as *const u32) as *const c_void,
            size_of::<u32>() as u32,
        )
    };
    hr == 0
}

fn apply_privacy_curtain_dwm_peek_protection(hwnd: *mut c_void) -> (i32, i32, i32) {
    if hwnd.is_null() {
        return (-1, -1, -1);
    }
    const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
    const DWMWA_DISALLOW_PEEK: u32 = 11;
    const DWMWA_EXCLUDED_FROM_PEEK: u32 = 12;
    let Some(set_attr) = load_dwm_set_window_attribute() else {
        return (-1, -1, -1);
    };
    let enabled: i32 = 1;
    let val_ptr = (&enabled as *const i32) as *const c_void;
    let val_size = size_of::<i32>() as u32;
    unsafe {
        let hr_excl = set_attr(hwnd, DWMWA_EXCLUDED_FROM_PEEK, val_ptr, val_size);
        let hr_disallow = set_attr(hwnd, DWMWA_DISALLOW_PEEK, val_ptr, val_size);
        let hr_trans = set_attr(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, val_ptr, val_size);
        (hr_excl, hr_disallow, hr_trans)
    }
}

fn notify_blackout_sync_result(res: Result<(), String>) {
    let pair = WIN_BLACKOUT_SYNC_NOTIFY
        .get_or_init(|| (std::sync::Mutex::new(None), std::sync::Condvar::new()));
    if let Ok(mut g) = pair.0.lock() {
        *g = Some(res);
        pair.1.notify_all();
    }
}

unsafe fn create_privacy_curtain_window(
    ex_style: u32,
    class_name: *const u16,
    title: *const u16,
    style: u32,
    bounds: (i32, i32, i32, i32),
    h_inst: *mut c_void,
) -> (*mut c_void, bool) {
    let (x, y, w, h) = bounds;
    const ZBID_UIACCESS: u32 = 2;
    type CreateWindowInBandFn = unsafe extern "system" fn(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: *mut c_void,
        h_menu: *mut c_void,
        h_instance: *mut c_void,
        lp_param: *mut c_void,
        dw_band: u32,
    ) -> *mut c_void;

    static CREATE_WINDOW_IN_BAND_FN: std::sync::OnceLock<Option<CreateWindowInBandFn>> =
        std::sync::OnceLock::new();

    if is_process_uiaccess_win32() {
        let create_in_band_opt = *CREATE_WINDOW_IN_BAND_FN.get_or_init(|| unsafe {
            let user32 = wide_z("user32.dll");
            let hmod = GetModuleHandleW(user32.as_ptr());
            if hmod.is_null() {
                return None;
            }
            let proc = GetProcAddress(hmod, c"CreateWindowInBand".as_ptr());
            if proc.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*const c_void, CreateWindowInBandFn>(
                    proc,
                ))
            }
        });
        if let Some(create_in_band) = create_in_band_opt {
            let hwnd = unsafe {
                create_in_band(
                    ex_style,
                    class_name,
                    title,
                    style,
                    x,
                    y,
                    w,
                    h,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    h_inst,
                    ptr::null_mut(),
                    ZBID_UIACCESS,
                )
            };
            if !hwnd.is_null() {
                return (hwnd, true);
            }
            let err = unsafe { GetLastError() };
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "video.privacy",
                &format!("CreateWindowInBand(ZBID_UIACCESS) returned NULL (err={err}); falling back to CreateWindowExW"),
            );
        }
    }

    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
            title,
            style,
            x,
            y,
            w,
            h,
            ptr::null_mut(),
            ptr::null_mut(),
            h_inst,
            ptr::null_mut(),
        )
    };
    (hwnd, false)
}

unsafe extern "system" fn blackout_win_event_proc(
    _h_win_event_hook: *mut c_void,
    event: u32,
    hwnd: *mut c_void,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
    const EVENT_SYSTEM_MENUPOPUPSTART: u32 = 0x0006;
    const EVENT_OBJECT_SHOW: u32 = 0x8002;
    const EVENT_OBJECT_REORDER: u32 = 0x8004;
    const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
    const OBJID_WINDOW: i32 = 0;
    const CHILDID_SELF: i32 = 0;
    const GW_HWNDPREV: u32 = 3;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const SWP_REASSERT_FLAGS: u32 = 0x0001 | 0x0002 | 0x0010 | 0x0400; // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOSENDCHANGING
    const SWP_TASKLIST_REASSERT_FLAGS: u32 =
        0x0001 | 0x0002 | 0x0010 | 0x0040 | 0x0400; // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOSENDCHANGING
    static LAST_TASKLIST_PEEK_REAPPLY_MS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);

    if !WIN_BLACKOUT_WANTED.load(Ordering::Relaxed)
        || WIN_BLACKOUT_TEARDOWN.load(Ordering::Relaxed)
    {
        return;
    }
    if id_object != OBJID_WINDOW || id_child != CHILDID_SELF {
        return;
    }
    if !matches!(
        event,
        EVENT_SYSTEM_FOREGROUND
            | EVENT_SYSTEM_MENUPOPUPSTART
            | EVENT_OBJECT_SHOW
            | EVENT_OBJECT_REORDER
            | EVENT_OBJECT_LOCATIONCHANGE
    ) {
        return;
    }
    let curtain_raw = WIN_BLACKOUT_HWND.load(Ordering::Acquire);
    if curtain_raw == 0 {
        return;
    }
    let curtain_hwnd = curtain_raw as *mut c_void;
    if hwnd.is_null() || hwnd == curtain_hwnd {
        return;
    }
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return;
        }
        if matches!(
            event,
            EVENT_OBJECT_SHOW | EVENT_OBJECT_LOCATIONCHANGE | EVENT_SYSTEM_MENUPOPUPSTART
        ) {
            let mut cls_buf = [0u16; 64];
            let cls_len = GetClassNameW(hwnd, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
            if cls_len > 0
                && cls_buf[..cls_len as usize]
                    .iter()
                    .copied()
                    .eq("TaskListThumbnailWnd".encode_utf16())
            {
                let is_location_change = event == EVENT_OBJECT_LOCATIONCHANGE;
                let now_ms = kuku_remote::now_epoch_ms();
                let should_reapply = if !is_location_change {
                    LAST_TASKLIST_PEEK_REAPPLY_MS.store(now_ms, Ordering::Relaxed);
                    true
                } else {
                    let prev_ms = LAST_TASKLIST_PEEK_REAPPLY_MS.load(Ordering::Relaxed);
                    now_ms.saturating_sub(prev_ms) >= 150
                        && LAST_TASKLIST_PEEK_REAPPLY_MS
                            .compare_exchange(prev_ms, now_ms, Ordering::SeqCst, Ordering::Relaxed)
                            .is_ok()
                };
                if should_reapply {
                    let _ = apply_privacy_curtain_dwm_peek_protection(curtain_hwnd);
                    if !is_location_change || !GetWindow(curtain_hwnd, GW_HWNDPREV).is_null() {
                        let hwnd_topmost = (-1isize) as *mut c_void;
                        let _ = SetWindowPos(
                            curtain_hwnd,
                            hwnd_topmost,
                            0,
                            0,
                            0,
                            0,
                            SWP_TASKLIST_REASSERT_FLAGS,
                        );
                    }
                }
                return;
            }
        }
        if matches!(event, EVENT_OBJECT_REORDER | EVENT_OBJECT_LOCATIONCHANGE)
            && (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST) == 0
        {
            return;
        }
        if !GetWindow(curtain_hwnd, GW_HWNDPREV).is_null() {
            let hwnd_topmost = (-1isize) as *mut c_void;
            let _ = SetWindowPos(curtain_hwnd, hwnd_topmost, 0, 0, 0, 0, SWP_REASSERT_FLAGS);
        }
    }
}

unsafe fn sync_blackout_curtain_to_virtual_screen(hwnd: *mut c_void) -> (i32, i32, i32, i32) {
    let hwnd_topmost = (-1isize) as *mut c_void;
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480);
        let _ = SetWindowPos(hwnd, hwnd_topmost, vx, vy, vw, vh, BLACKOUT_SWP_FLAGS);
        let _ = InvalidateRect(hwnd, ptr::null(), 1);
        let _ = UpdateWindow(hwnd);
        (vx, vy, vw, vh)
    }
}

extern "system" fn blackout_wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    const WM_PAINT: u32 = 0x000F;
    const WM_ERASEBKGND: u32 = 0x0014;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const WM_WINDOWPOSCHANGING: u32 = 0x0046;
    const WM_DISPLAYCHANGE: u32 = 0x007E;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_DPICHANGED: u32 = 0x02E0;
    const SWP_NOZORDER: u32 = 0x0004;
    const HTTRANSPARENT: isize = -1;
    const MA_NOACTIVATE: isize = 3;

    match msg {
        // Belt-and-suspenders click-through guarantee alongside `WS_EX_LAYERED | WS_EX_TRANSPARENT`.
        WM_NCHITTEST => return HTTRANSPARENT,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE,
        WM_WINDOWPOSCHANGING => unsafe {
            if lparam != 0
                && WIN_BLACKOUT_WANTED.load(Ordering::Acquire)
                && !WIN_BLACKOUT_TEARDOWN.load(Ordering::Acquire)
            {
                let wp = &mut *(lparam as *mut WINDOWPOS);
                wp.hwnd_insert_after = (-1isize) as *mut c_void;
                wp.flags &= !SWP_NOZORDER;
            }
            return 0;
        },
        WM_ERASEBKGND => unsafe {
            let hdc = wparam as *mut c_void;
            let mut rc: RECT = zeroed();
            if !hdc.is_null() && GetClientRect(hwnd, &mut rc) != 0 {
                let black_brush = GetStockObject(BLACK_BRUSH);
                if !black_brush.is_null() {
                    let _ = FillRect(hdc, &rc, black_brush);
                }
            }
            return 1;
        },
        WM_PAINT => unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_null() {
                let mut rc = ps.rc_paint;
                if rc.right <= rc.left || rc.bottom <= rc.top {
                    let _ = GetClientRect(hwnd, &mut rc);
                }
                let black_brush = GetStockObject(BLACK_BRUSH);
                if !black_brush.is_null() {
                    let _ = FillRect(hdc, &rc, black_brush);
                }
            }
            let _ = EndPaint(hwnd, &ps);
            return 0;
        },
        // Reposition synchronously (<1ms) across the full multi-monitor virtual desktop
        // (including negative secondary-monitor coordinates) on resolution / DPI / hotplug changes!
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => unsafe {
            let _ = sync_blackout_curtain_to_virtual_screen(hwnd);
        },
        WM_DWMCOMPOSITIONCHANGED => unsafe {
            let _ = apply_privacy_curtain_dwm_peek_protection(hwnd);
            if WIN_BLACKOUT_WANTED.load(Ordering::Acquire)
                && !WIN_BLACKOUT_TEARDOWN.load(Ordering::Acquire)
            {
                const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
                let mut cur_aff: u32 = 0;
                let aff_ok = (GetWindowDisplayAffinity(hwnd, &mut cur_aff) != 0
                    && cur_aff == WDA_EXCLUDEFROMCAPTURE)
                    || (SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0
                        && GetWindowDisplayAffinity(hwnd, &mut cur_aff) != 0
                        && cur_aff == WDA_EXCLUDEFROMCAPTURE);
                if aff_ok {
                    const SWP_TOPMOST_REASSERT: u32 = 0x0001 | 0x0002 | 0x0010 | 0x0040 | 0x0400; // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOSENDCHANGING
                    let hwnd_topmost = (-1isize) as *mut c_void;
                    let _ = SetWindowPos(hwnd, hwnd_topmost, 0, 0, 0, 0, SWP_TOPMOST_REASSERT);
                } else {
                    const SWP_HIDE_CURTAIN: u32 = 0x0001 | 0x0002 | 0x0004 | 0x0010 | 0x0080 | 0x0400; // SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW | SWP_NOSENDCHANGING
                    let _ = SetWindowPos(hwnd, ptr::null_mut(), 0, 0, 0, 0, SWP_HIDE_CURTAIN);
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "video.privacy",
                        "WDA_EXCLUDEFROMCAPTURE verification failed after WM_DWMCOMPOSITIONCHANGED; hiding privacy curtain to avoid blinding remote capture",
                    );
                }
            }
        },
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn spawn_blackout_worker_thread_if_needed(allow_uac_delegation: bool) {
    if WIN_BLACKOUT_THREAD_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kuku-win-blackout".into())
        .spawn(move || {
            enter_per_monitor_dpi_v2_thread();
            loop {
                if !WIN_BLACKOUT_WANTED.load(Ordering::SeqCst) {
                    WIN_BLACKOUT_THREAD_RUNNING.store(false, Ordering::SeqCst);
                    if !WIN_BLACKOUT_WANTED.load(Ordering::SeqCst)
                        || WIN_BLACKOUT_THREAD_RUNNING
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
                            .is_err()
                    {
                        break;
                    }
                }

                if allow_uac_delegation
                    && !is_process_uiaccess_win32()
                    && !IS_SYSTEM_DESKTOP_WORKER.load(Ordering::Relaxed)
                {
                    match crate::win_service::try_set_privacy_blackout_via_uac_helper(true) {
                        Some(Ok(true)) => {
                            WIN_BLACKOUT_DELEGATED.store(true, Ordering::SeqCst);
                            if WIN_BLACKOUT_MANAGE_CURSOR.load(Ordering::Relaxed) {
                                super::set_blackout_cursor_cloak(true);
                            }
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Info,
                                "video.privacy",
                                "privacy blackout delegated to UIAccess KuKuRemoteService helper (ZBID_UIACCESS)",
                            );
                            let mut del_tick: u32 = 0;
                            let mut fallback_to_local = false;
                            while WIN_BLACKOUT_WANTED.load(Ordering::SeqCst) {
                                unsafe {
                                    let ctrl = (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0;
                                    let alt = (GetAsyncKeyState(0x12) as u16 & 0x8000) != 0;
                                    let shift = (GetAsyncKeyState(0x10) as u16 & 0x8000) != 0;
                                    let key_b = (GetAsyncKeyState(0x42) as u16 & 0x8000) != 0;
                                    if ctrl && alt && shift && key_b {
                                        WIN_BLACKOUT_WANTED.store(false, Ordering::SeqCst);
                                        super::force_clear_all_cursor_cloak();
                                        break;
                                    }
                                }
                                del_tick = del_tick.wrapping_add(1);
                                if del_tick.is_multiple_of(5) {
                                    match crate::win_service::is_uac_privacy_blackout_active() {
                                        Some(true) => {}
                                        Some(false) => {
                                            WIN_BLACKOUT_WANTED.store(false, Ordering::SeqCst);
                                            super::force_clear_all_cursor_cloak();
                                            break;
                                        }
                                        None => {
                                            fallback_to_local = true;
                                            break;
                                        }
                                    }
                                }
                                std::thread::sleep(std::time::Duration::from_millis(50));
                            }
                            if !WIN_BLACKOUT_WANTED.load(Ordering::SeqCst) {
                                let _ = crate::win_service::try_set_privacy_blackout_via_uac_helper(
                                    false,
                                );
                                WIN_BLACKOUT_DELEGATED.store(false, Ordering::SeqCst);
                                if WIN_BLACKOUT_MANAGE_CURSOR.load(Ordering::Relaxed) {
                                    super::set_blackout_cursor_cloak(false);
                                }
                            } else if fallback_to_local {
                                WIN_BLACKOUT_DELEGATED.store(false, Ordering::SeqCst);
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "video.privacy",
                                    "UIAccess privacy helper disconnected; falling back to local curtain",
                                );
                            }
                            if !fallback_to_local {
                                WIN_BLACKOUT_THREAD_RUNNING.store(false, Ordering::SeqCst);
                                if !WIN_BLACKOUT_WANTED.load(Ordering::SeqCst)
                                    || WIN_BLACKOUT_THREAD_RUNNING
                                        .compare_exchange(
                                            false,
                                            true,
                                            Ordering::SeqCst,
                                            Ordering::Relaxed,
                                        )
                                        .is_err()
                                {
                                    break;
                                }
                                continue;
                            }
                        }
                        Some(Err(reason)) => {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "video.privacy",
                                &format!("UIAccess privacy blackout unavailable on host: {reason}"),
                            );
                            if WIN_BLACKOUT_MANAGE_CURSOR.load(Ordering::Relaxed) {
                                super::set_blackout_cursor_cloak(false);
                            }
                            WIN_BLACKOUT_WANTED.store(false, Ordering::SeqCst);
                            WIN_BLACKOUT_THREAD_RUNNING.store(false, Ordering::SeqCst);
                            break;
                        }
                        Some(Ok(false)) | None => {}
                    }
                }

                unsafe {
                    const SM_REMOTESESSION: i32 = 0x1000;
                    // Inside a Windows RDP session there is no local physical monitor to shield,
                    // and RDP mirror GDI drivers may ignore `WDA_EXCLUDEFROMCAPTURE` and black out
                    // the remote stream itself. Fail safe without creating a curtain.
                    if GetSystemMetrics(SM_REMOTESESSION) != 0 {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "video.privacy",
                            "privacy blackout skipped inside RDP remote session",
                        );
                        if WIN_BLACKOUT_MANAGE_CURSOR.load(Ordering::Relaxed) {
                            super::set_blackout_cursor_cloak(false);
                        }
                        WIN_BLACKOUT_WANTED.store(false, Ordering::SeqCst);
                        WIN_BLACKOUT_THREAD_RUNNING.store(false, Ordering::SeqCst);
                        notify_blackout_sync_result(Err(
                            "privacy blackout skipped inside RDP remote session".to_owned(),
                        ));
                        break;
                    }

                    const CS_VREDRAW: u32 = 0x0001;
                    const CS_HREDRAW: u32 = 0x0002;
                    let h_inst = GetModuleHandleW(ptr::null());
                    let class_name: Vec<u16> = "KuKuPrivacyCurtainWnd\0".encode_utf16().collect();
                    let title: Vec<u16> = "KuKuPrivacyCurtain\0".encode_utf16().collect();
                    // System stock BLACK_BRUSH is process-permanent and never deleted; using a
                    // CreateSolidBrush handle in RegisterClassExW would become a dangling HBRUSH
                    // once deleted on toggle-off because the window class persists across toggles.
                    let black_brush = GetStockObject(BLACK_BRUSH);
                    let wc = WNDCLASSEXW {
                        cb_size: size_of::<WNDCLASSEXW>() as u32,
                        style: CS_HREDRAW | CS_VREDRAW,
                        lpfn_wnd_proc: blackout_wnd_proc,
                        cb_cls_extra: 0,
                        cb_wnd_extra: 0,
                        h_instance: h_inst,
                        h_icon: ptr::null_mut(),
                        h_cursor: ptr::null_mut(),
                        hbr_background: black_brush,
                        lpsz_menu_name: ptr::null(),
                        lpsz_class_name: class_name.as_ptr(),
                        h_icon_sm: ptr::null_mut(),
                    };
                    let _ = RegisterClassExW(&wc);

                    let mut vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                    let mut vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                    let mut vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640);
                    let mut vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480);

                    const WS_POPUP: u32 = 0x8000_0000;
                    const WS_EX_TOPMOST: u32 = 0x0000_0008;
                    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
                    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
                    const WS_EX_LAYERED: u32 = 0x0008_0000;
                    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
                    const LWA_ALPHA: u32 = 0x0000_0002;
                    const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
                    const PM_REMOVE: u32 = 0x0001;
                    const WINEVENT_FLAGS: u32 = 0x0002; // WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS
                    const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
                    const EVENT_SYSTEM_MENUPOPUPSTART: u32 = 0x0006;
                    const EVENT_OBJECT_SHOW: u32 = 0x8002;
                    const EVENT_OBJECT_REORDER: u32 = 0x8004;
                    const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
                    let hwnd_topmost = (-1isize) as *mut c_void;

                    WIN_BLACKOUT_TEARDOWN.store(false, Ordering::Release);

                    // Create initially HIDDEN (`WS_POPUP` without `WS_VISIBLE`) so we verify
                    // both `SetLayeredWindowAttributes` (click-through) and `WDA_EXCLUDEFROMCAPTURE`
                    // BEFORE DWM ever composites a single frame onto the captured stream!
                    let (hwnd, used_uiaccess_band) = create_privacy_curtain_window(
                        WS_EX_TOPMOST
                            | WS_EX_LAYERED
                            | WS_EX_TRANSPARENT
                            | WS_EX_TOOLWINDOW
                            | WS_EX_NOACTIVATE,
                        class_name.as_ptr(),
                        title.as_ptr(),
                        WS_POPUP,
                        (vx, vy, vw, vh),
                        h_inst,
                    );
                    if hwnd.is_null() {
                        if WIN_BLACKOUT_MANAGE_CURSOR.load(Ordering::Relaxed) {
                            super::set_blackout_cursor_cloak(false);
                        }
                        WIN_BLACKOUT_WANTED.store(false, Ordering::SeqCst);
                        WIN_BLACKOUT_THREAD_RUNNING.store(false, Ordering::SeqCst);
                        notify_blackout_sync_result(Err(
                            "privacy blackout curtain creation failed".to_owned(),
                        ));
                        break;
                    }

                    let build_num = windows_build_number();
                    let layered_ok = SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) != 0;
                    let affinity_set = build_num >= 19041
                        && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0;
                    let mut verified_affinity: u32 = 0;
                    let affinity_verified = affinity_set
                        && GetWindowDisplayAffinity(hwnd, &mut verified_affinity) != 0
                        && verified_affinity == WDA_EXCLUDEFROMCAPTURE;

                    if !layered_ok || !affinity_verified {
                        // Older pre-2004 build (<19041) or unsupported display driver cannot exclude
                        // the curtain from capture or guarantee layered click-through; destroy the
                        // still-hidden HWND immediately so the remote stream is NEVER blinded.
                        WIN_BLACKOUT_TEARDOWN.store(true, Ordering::Release);
                        let _ = DestroyWindow(hwnd);
                        let reason = format!(
                            "privacy blackout unsupported on host (build={build_num} layered_ok={layered_ok} affinity_verified={affinity_verified})"
                        );
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "video.privacy",
                            &reason,
                        );
                        WIN_BLACKOUT_WANTED.store(false, Ordering::SeqCst);
                        WIN_BLACKOUT_THREAD_RUNNING.store(false, Ordering::SeqCst);
                        if WIN_BLACKOUT_MANAGE_CURSOR.load(Ordering::Relaxed) {
                            super::set_blackout_cursor_cloak(false);
                        }
                        notify_blackout_sync_result(Err(reason));
                        break;
                    }

                    let (dwm_excl_hr, dwm_disallow_hr, dwm_trans_hr) =
                        apply_privacy_curtain_dwm_peek_protection(hwnd);

                    WIN_BLACKOUT_HWND.store(hwnd as isize, Ordering::Release);
                    WIN_BLACKOUT_LOCAL_ACTIVE.store(true, Ordering::Release);

                    let win_event_hooks = [
                        SetWinEventHook(
                            EVENT_SYSTEM_FOREGROUND,
                            EVENT_SYSTEM_FOREGROUND,
                            ptr::null_mut(),
                            blackout_win_event_proc,
                            0,
                            0,
                            WINEVENT_FLAGS,
                        ),
                        SetWinEventHook(
                            EVENT_SYSTEM_MENUPOPUPSTART,
                            EVENT_SYSTEM_MENUPOPUPSTART,
                            ptr::null_mut(),
                            blackout_win_event_proc,
                            0,
                            0,
                            WINEVENT_FLAGS,
                        ),
                        SetWinEventHook(
                            EVENT_OBJECT_SHOW,
                            EVENT_OBJECT_REORDER,
                            ptr::null_mut(),
                            blackout_win_event_proc,
                            0,
                            0,
                            WINEVENT_FLAGS,
                        ),
                        SetWinEventHook(
                            EVENT_OBJECT_LOCATIONCHANGE,
                            EVENT_OBJECT_LOCATIONCHANGE,
                            ptr::null_mut(),
                            blackout_win_event_proc,
                            0,
                            0,
                            WINEVENT_FLAGS,
                        ),
                    ];

                    (vx, vy, vw, vh) = sync_blackout_curtain_to_virtual_screen(hwnd);
                    if WIN_BLACKOUT_MANAGE_CURSOR.load(Ordering::Relaxed) {
                        super::set_blackout_cursor_cloak(true);
                    }
                    notify_blackout_sync_result(Ok(()));
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.privacy",
                        &format!(
                            "privacy blackout curtain active bounds=({vx},{vy},{vw}x{vh}) uiaccess_band={used_uiaccess_band} dwm_peek_hrs=(0x{dwm_excl_hr:08x},0x{dwm_disallow_hr:08x},0x{dwm_trans_hr:08x})"
                        ),
                    );

                    let mut msg: WINMSG = zeroed();
                    let mut tick: u32 = 0;
                    while WIN_BLACKOUT_WANTED.load(Ordering::SeqCst) {
                        while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        }
                        // Local physical emergency failsafe: Ctrl + Alt + Shift + B
                        let ctrl = (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0;
                        let alt = (GetAsyncKeyState(0x12) as u16 & 0x8000) != 0;
                        let shift = (GetAsyncKeyState(0x10) as u16 & 0x8000) != 0;
                        let key_b = (GetAsyncKeyState(0x42) as u16 & 0x8000) != 0;
                        if ctrl && alt && shift && key_b {
                            WIN_BLACKOUT_WANTED.store(false, Ordering::SeqCst);
                            super::force_clear_all_cursor_cloak();
                            break;
                        }
                        tick = tick.wrapping_add(1);
                        // 50ms fallback Z-order / affinity / virtual-screen integrity check
                        // (2 * 25ms) complementing immediate `SetWinEventHook` re-assertion.
                        if tick.is_multiple_of(2) {
                            let mut cur_aff: u32 = 0;
                            if (GetWindowDisplayAffinity(hwnd, &mut cur_aff) == 0
                                || cur_aff != WDA_EXCLUDEFROMCAPTURE)
                                && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0
                            {
                                // GPU TDR / session change dropped capture exclusion: abort
                                // blackout immediately rather than blinding the remote viewer!
                                WIN_BLACKOUT_WANTED.store(false, Ordering::SeqCst);
                                break;
                            }
                            let nx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                            let ny = GetSystemMetrics(SM_YVIRTUALSCREEN);
                            let nw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640);
                            let nh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480);
                            if nx != vx || ny != vy || nw != vw || nh != vh {
                                (vx, vy, vw, vh) = sync_blackout_curtain_to_virtual_screen(hwnd);
                            } else {
                                const SWP_NOSIZE_NOMOVE_FLAGS: u32 =
                                    0x0001 | 0x0002 | 0x0010 | 0x0400; // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOSENDCHANGING
                                let _ = SetWindowPos(
                                    hwnd,
                                    hwnd_topmost,
                                    0,
                                    0,
                                    0,
                                    0,
                                    SWP_NOSIZE_NOMOVE_FLAGS,
                                );
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }

                    WIN_BLACKOUT_TEARDOWN.store(true, Ordering::Release);
                    for hook in win_event_hooks {
                        if !hook.is_null() {
                            let _ = UnhookWinEvent(hook);
                        }
                    }
                    WIN_BLACKOUT_HWND.store(0, Ordering::Release);
                    WIN_BLACKOUT_LOCAL_ACTIVE.store(false, Ordering::Release);
                    let _ = DestroyWindow(hwnd);
                    if WIN_BLACKOUT_MANAGE_CURSOR.load(Ordering::Relaxed) {
                        super::set_blackout_cursor_cloak(false);
                    }
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.privacy",
                        "privacy blackout curtain destroyed",
                    );
                }
                WIN_BLACKOUT_THREAD_RUNNING.store(false, Ordering::SeqCst);
                if !WIN_BLACKOUT_WANTED.load(Ordering::SeqCst)
                    || WIN_BLACKOUT_THREAD_RUNNING
                        .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
                        .is_err()
                {
                    break;
                }
            }
        });
}

/// Synchronously starts or stops the in-process privacy blackout curtain (used by `--uac-helper`
/// running with `TokenUIAccess = 1` on `winsta0\Default`, where `CreateWindowInBand(...,
/// ZBID_UIACCESS)` promotes the curtain above IMEs & popups).
pub fn set_privacy_blackout_local_sync(enabled: bool) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    WIN_BLACKOUT_MANAGE_CURSOR.store(false, Ordering::SeqCst);
    WIN_BLACKOUT_WANTED.store(enabled, Ordering::SeqCst);
    if !enabled {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
        while WIN_BLACKOUT_LOCAL_ACTIVE.load(Ordering::Acquire)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        return Ok(());
    }
    if WIN_BLACKOUT_LOCAL_ACTIVE.load(Ordering::Acquire) {
        return Ok(());
    }
    let pair = WIN_BLACKOUT_SYNC_NOTIFY
        .get_or_init(|| (std::sync::Mutex::new(None), std::sync::Condvar::new()));
    if let Ok(mut g) = pair.0.lock() {
        *g = None;
    }
    spawn_blackout_worker_thread_if_needed(false);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(750);
    let mut g = pair.0.lock().unwrap_or_else(|e| e.into_inner());
    while g.is_none() {
        let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return Err("privacy blackout worker initialization timed out".to_owned());
        };
        if rem.is_zero() {
            return Err("privacy blackout worker initialization timed out".to_owned());
        }
        let (ng, res) = pair
            .1
            .wait_timeout(g, rem)
            .unwrap_or_else(|e| e.into_inner());
        g = ng;
        if res.timed_out() && g.is_none() {
            return Err("privacy blackout worker initialization timed out".to_owned());
        }
    }
    g.take()
        .unwrap_or_else(|| Err("privacy blackout worker aborted".to_owned()))
}

pub fn is_privacy_blackout_local_active() -> bool {
    WIN_BLACKOUT_LOCAL_ACTIVE.load(Ordering::Acquire)
}

/// Windows 10 (2004+) / Windows 11 Privacy Screen Blackout:
/// Spawns a topmost click-through (`WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT |
/// WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`) solid `#000000` curtain across the entire virtual
/// desktop (`SM_XVIRTUALSCREEN..SM_CYVIRTUALSCREEN`) with `WDA_EXCLUDEFROMCAPTURE (0x11)` so
/// physical monitors turn pitch-black while DXGI/WGC/BitBlt screen capture and `SendInput`
/// continue operating on the real desktop windows underneath!
///
/// When `KuKuRemoteService` (`--uac-helper` with `TokenUIAccess = 1`) is active, delegates the
/// curtain to the UIAccess helper (`CreateWindowInBand(..., ZBID_UIACCESS)`) so even UIAccess
/// IMEs (such as Doubao IME) stay strictly beneath the curtain, falling back seamlessly to the
/// in-process `SetWinEventHook` + `WM_WINDOWPOSCHANGING`-hardened curtain when unavailable.
pub fn set_privacy_blackout(enabled: bool) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    WIN_BLACKOUT_MANAGE_CURSOR.store(true, Ordering::SeqCst);
    WIN_BLACKOUT_WANTED.store(enabled, Ordering::SeqCst);
    if !enabled {
        if WIN_BLACKOUT_DELEGATED.swap(false, Ordering::SeqCst) {
            let _ = crate::win_service::try_set_privacy_blackout_via_uac_helper(false);
        }
        return Ok(());
    }
    spawn_blackout_worker_thread_if_needed(true);
    Ok(())
}

type WinUipiFilesDroppedCb = std::sync::Arc<dyn Fn(Vec<String>, i32, i32) + Send + Sync>;

struct WinUipiDropHookEntry {
    on_drop: WinUipiFilesDroppedCb,
}

static WIN_UIPI_DROP_HOOKS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<isize, WinUipiDropHookEntry>>,
> = std::sync::OnceLock::new();

const WM_DROPFILES_MSG: u32 = 0x0233;
const WM_COPYDATA_MSG: u32 = 0x004A;
const WM_COPYGLOBALDATA_MSG: u32 = 0x0049;
const WM_NCDESTROY_MSG: u32 = 0x0082;
const MSGFLT_ALLOW_ACTION: u32 = 1;
const KUKU_UIPI_DROP_SUBCLASS_ID: usize = 0x4B55_4B55_4452_5031;

type WinSubclassProcFn = unsafe extern "system" fn(
    hwnd: *mut c_void,
    u_msg: u32,
    w_param: usize,
    l_param: isize,
    u_id_subclass: usize,
    dw_ref_data: usize,
) -> isize;

type SetWindowSubclassFn = unsafe extern "system" fn(
    hwnd: *mut c_void,
    pfn_subclass: WinSubclassProcFn,
    u_id_subclass: usize,
    dw_ref_data: usize,
) -> i32;

type DefSubclassProcFn = unsafe extern "system" fn(
    hwnd: *mut c_void,
    u_msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize;

type RemoveWindowSubclassFn = unsafe extern "system" fn(
    hwnd: *mut c_void,
    pfn_subclass: WinSubclassProcFn,
    u_id_subclass: usize,
) -> i32;

#[derive(Clone, Copy)]
struct ComctlSubclassFns {
    set_subclass: SetWindowSubclassFn,
    def_subclass: DefSubclassProcFn,
    remove_subclass: RemoveWindowSubclassFn,
}

fn comctl_subclass_fns() -> Option<ComctlSubclassFns> {
    static FNS: std::sync::OnceLock<Option<ComctlSubclassFns>> = std::sync::OnceLock::new();
    *FNS.get_or_init(|| unsafe {
        let dll = wide_z("comctl32.dll");
        let mut hmod = GetModuleHandleW(dll.as_ptr());
        if hmod.is_null() {
            hmod = LoadLibraryW(dll.as_ptr());
        }
        if hmod.is_null() {
            return None;
        }
        let p_set = GetProcAddress(hmod, c"SetWindowSubclass".as_ptr());
        let p_def = GetProcAddress(hmod, c"DefSubclassProc".as_ptr());
        let p_rem = GetProcAddress(hmod, c"RemoveWindowSubclass".as_ptr());
        if p_set.is_null() || p_def.is_null() || p_rem.is_null() {
            return None;
        }
        Some(ComctlSubclassFns {
            set_subclass: std::mem::transmute::<*const c_void, SetWindowSubclassFn>(p_set),
            def_subclass: std::mem::transmute::<*const c_void, DefSubclassProcFn>(p_def),
            remove_subclass: std::mem::transmute::<*const c_void, RemoveWindowSubclassFn>(p_rem),
        })
    })
}

fn win_uipi_hooks_map()
-> &'static std::sync::Mutex<std::collections::HashMap<isize, WinUipiDropHookEntry>> {
    WIN_UIPI_DROP_HOOKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

unsafe fn allow_uipi_drop_messages_on_hwnd(hwnd: *mut c_void) {
    unsafe {
        let _ =
            ChangeWindowMessageFilterEx(hwnd, WM_DROPFILES_MSG, MSGFLT_ALLOW_ACTION, ptr::null_mut());
        let _ =
            ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA_MSG, MSGFLT_ALLOW_ACTION, ptr::null_mut());
        let _ = ChangeWindowMessageFilterEx(
            hwnd,
            WM_COPYGLOBALDATA_MSG,
            MSGFLT_ALLOW_ACTION,
            ptr::null_mut(),
        );
        DragAcceptFiles(hwnd, 1);
    }
}

fn dispatch_uipi_wm_dropfiles(hwnd_key: isize, hdrop: *mut c_void) {
    if hdrop.is_null() {
        return;
    }
    let mut paths = Vec::new();
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, ptr::null_mut(), 0).min(512);
        paths.reserve(count as usize);
        for i in 0..count {
            let cch = DragQueryFileW(hdrop, i, ptr::null_mut(), 0);
            if cch == 0 {
                continue;
            }
            let mut buf = vec![0u16; (cch as usize) + 1];
            let copied = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), cch + 1);
            if copied > 0 {
                let s = String::from_utf16_lossy(&buf[..copied as usize]);
                if !s.trim().is_empty() {
                    paths.push(s);
                }
            }
        }
        let _ = DragQueryPoint(hdrop, &mut pt);
        DragFinish(hdrop);
    }

    if paths.is_empty() {
        return;
    }
    let cb_opt = win_uipi_hooks_map()
        .lock()
        .ok()
        .and_then(|g| g.get(&hwnd_key).map(|e| std::sync::Arc::clone(&e.on_drop)));
    if let Some(cb) = cb_opt {
        cb(paths, pt.x, pt.y);
    }
}

unsafe extern "system" fn win_uipi_drop_subclass_proc(
    hwnd: *mut c_void,
    u_msg: u32,
    w_param: usize,
    l_param: isize,
    u_id_subclass: usize,
    _dw_ref_data: usize,
) -> isize {
    let hwnd_key = hwnd as isize;
    if u_msg == WM_DROPFILES_MSG {
        dispatch_uipi_wm_dropfiles(hwnd_key, w_param as *mut c_void);
        return 0;
    }
    if u_msg == WM_NCDESTROY_MSG {
        if let Ok(mut g) = win_uipi_hooks_map().lock() {
            g.remove(&hwnd_key);
        }
        if let Some(fns) = comctl_subclass_fns() {
            unsafe {
                // Remove our `comctl32` subclass BEFORE forwarding `WM_NCDESTROY` via
                // `DefSubclassProc` so `comctl32` never tears down or walks a freed/stale entry.
                let _ = (fns.remove_subclass)(hwnd, win_uipi_drop_subclass_proc, u_id_subclass);
                return (fns.def_subclass)(hwnd, u_msg, w_param, l_param);
            }
        }
        return unsafe { DefWindowProcW(hwnd, u_msg, w_param, l_param) };
    }
    if let Some(fns) = comctl_subclass_fns() {
        unsafe { (fns.def_subclass)(hwnd, u_msg, w_param, l_param) }
    } else {
        unsafe { DefWindowProcW(hwnd, u_msg, w_param, l_param) }
    }
}

pub(super) fn enable_window_uipi_file_drop_impl(
    hwnd_isize: isize,
    on_files_dropped: WinUipiFilesDroppedCb,
) {
    if cfg!(test) || hwnd_isize == 0 {
        return;
    }
    let hwnd = hwnd_isize as *mut c_void;
    if unsafe { IsWindow(hwnd) == 0 } {
        return;
    }
    unsafe {
        allow_uipi_drop_messages_on_hwnd(hwnd);
    }

    {
        let mut map = win_uipi_hooks_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get_mut(&hwnd_isize) {
            existing.on_drop = on_files_dropped;
            return;
        }
    }

    let wnd_tid = unsafe { GetWindowThreadProcessId(hwnd, ptr::null_mut()) };
    let cur_tid = unsafe { GetCurrentThreadId() };
    if wnd_tid == 0 || wnd_tid != cur_tid {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "win.uipi_drop",
            &format!(
                "skipping UIPI drop subclass off-thread (hwnd={hwnd_isize:#x} wnd_tid={wnd_tid} cur_tid={cur_tid})"
            ),
        );
        return;
    }

    let Some(fns) = comctl_subclass_fns() else {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "win.uipi_drop",
            "comctl32 SetWindowSubclass unavailable; skipping UIPI drop hook",
        );
        return;
    };

    {
        let mut map = win_uipi_hooks_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.insert(
            hwnd_isize,
            WinUipiDropHookEntry {
                on_drop: on_files_dropped,
            },
        );
    }

    let installed = unsafe {
        (fns.set_subclass)(
            hwnd,
            win_uipi_drop_subclass_proc,
            KUKU_UIPI_DROP_SUBCLASS_ID,
            0,
        ) != 0
    };
    if !installed {
        if let Ok(mut map) = win_uipi_hooks_map().lock() {
            map.remove(&hwnd_isize);
        }
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "win.uipi_drop",
            &format!("SetWindowSubclass failed for hwnd={hwnd_isize:#x}"),
        );
    }
}

#[cfg(test)]
mod win_unit_tests {
    use super::*;

    #[test]
    fn preview_expires_even_under_global_wakes_and_can_restart() {
        let polls = CapturePolls::default();
        assert!(polls.active(0).is_none());
        polls.touch(100, CaptureUse::Preview);
        assert!(!polls.stream_active(200));
        assert!(polls.active(100 + CapturePolls::PREVIEW_MS).is_some());
        assert!(polls.active(101 + CapturePolls::PREVIEW_MS).is_none());
        assert!(!polls.stream_active(2000));
        polls.touch(3000, CaptureUse::Preview);
        assert!(polls.active(3100) == Some(CaptureUse::Preview));
    }

    #[test]
    fn preview_and_stream_are_independent_in_either_order() {
        for (first, second) in [
            (CaptureUse::Stream, CaptureUse::Preview),
            (CaptureUse::Preview, CaptureUse::Stream),
        ] {
            let polls = CapturePolls::default();
            polls.touch(100, first);
            polls.touch(200, second);
            assert!(polls.stream_active(1400));
            assert!(polls.active(1401) == Some(CaptureUse::Stream));
            polls.clear();
            assert!(polls.active(1402).is_none());
        }
    }

    #[test]
    fn global_wakes_do_not_keep_an_abandoned_stream_alive() {
        let polls = CapturePolls::default();
        polls.touch(1, CaptureUse::Stream);
        let end = 1 + win_capture_idle_timeout_ms();
        assert!(polls.stream_active(end));
        assert!(polls.active(end + 1).is_none());
    }

    #[test]
    fn desktop_preview_does_not_extend_a_child_stream() {
        let parent = CapturePolls::default();
        let child = CapturePolls::default();
        child.touch(1, CaptureUse::Stream);
        let end = 1 + win_capture_idle_timeout_ms();
        parent.touch(end - 10, CaptureUse::Preview);
        child.touch(end, parent.active(end).unwrap());
        assert!(child.active(end + 1) == Some(CaptureUse::Preview));
        assert!(!child.stream_active(end + 1));
        assert!(child.active(end + 1 + CapturePolls::PREVIEW_MS).is_none());
        parent.touch(end + 2000, CaptureUse::Stream);
        child.touch(end + 2100, parent.active(end + 2100).unwrap());
        assert!(child.active(end + 4000) == Some(CaptureUse::Stream));
    }

    #[test]
    fn dxgi_keeps_zero_copy_candidates_on_the_shared_device() {
        // DXGI_MODE_ROTATION_UNSPECIFIED and IDENTITY.
        for rotation in [0, 1] {
            assert!(dxgi_can_handoff_texture(false, rotation));
            assert!(!dxgi_can_handoff_texture(true, rotation));
        }
        for rotation in [2, 3, 4] {
            assert!(!dxgi_can_handoff_texture(false, rotation));
            assert!(!dxgi_can_handoff_texture(true, rotation));
        }
    }

    #[test]
    fn scaled_cursor_draw_handles_negative_origin_monitors_and_4k_downscale_hotspot() {
        let neg_4k_mon = DesktopMonitorInfo {
            id: "display-1".into(),
            name: "Display 2".into(),
            width: 3840,
            height: 2160,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: -3840,
            origin_y: -1080,
            refresh_rate: 120,
            is_primary: false,
            is_virtual: false,
            native_id: 2,
        };
        // Centered 64x64 cursor (hotspot 32,32) at exact center of negative-origin 4K monitor
        // `(-1920, 0)` downscaled 2x to `1920x1080` -> output tip `(960, 540)`, scaled icon `32x32`
        // with scaled hotspot `(16, 16)` -> top-left draw origin `(944, 524)`.
        let (dx, dy, dw, dh) = compute_scaled_cursor_draw_params(
            -1920,
            0,
            &neg_4k_mon,
            1920,
            1080,
            (32, 32, 64, 64),
            128,
        )
        .expect("cursor at center of negative-origin monitor must be visible");
        assert_eq!((dx, dy, dw, dh), (944, 524, 32, 32));

        // Unscaled 1:1 capture preserves native `0x0` DrawIconEx size and exact hotspot
        let (ux, uy, uw, uh) = compute_scaled_cursor_draw_params(
            -3840 + 10,
            -1080 + 5,
            &neg_4k_mon,
            3840,
            2160,
            (16, 16, 32, 32),
            128,
        )
        .expect("partially overlapping top-left cursor must still draw");
        assert_eq!((ux, uy, uw, uh), (-6, -11, 0, 0));

        // Cursor on primary monitor `(1000, 500)` far outside `display-1` is rejected early
        assert!(
            compute_scaled_cursor_draw_params(
                1000,
                500,
                &neg_4k_mon,
                1920,
                1080,
                (0, 0, 32, 32),
                128,
            )
            .is_none()
        );
    }

    #[test]
    fn windows_wheel_text_commit_surrogates_and_power_preflight_behave_deterministically() {
        // 1. Wheel scaling (`line_units = false` is 1:1, `dx` is negated for `MOUSEEVENTF_HWHEEL`)
        assert_eq!(
            compute_windows_wheel_deltas(false, 0.0, -120.0),
            (Some(-120), None)
        );
        assert_eq!(
            compute_windows_wheel_deltas(true, 0.0, -1.0),
            (Some(-120), None)
        );
        assert_eq!(
            compute_windows_wheel_deltas(false, -120.0, 0.0),
            (None, Some(120))
        );
        assert_eq!(
            compute_windows_wheel_deltas(false, 120.0, 0.0),
            (None, Some(-120))
        );

        // 1b. Android emulator / VM guest 120-WHEEL_DELTA quantization end-to-end:
        // legacy -115 & DPI-scaled -80 promote to -120; mobile -26 accumulates 5 ticks -> -120.
        let mut q = super::WinWheelDetentQuantizer::default();
        let (rv_legacy, rh_legacy) = compute_windows_wheel_deltas(false, 0.0, -115.0);
        assert_eq!(
            super::quantize_windows_wheel_detents(
                &mut q, rv_legacy, rh_legacy, 0, false, true, 100
            ),
            (Some(-120), None)
        );
        let (rv_dpi150, rh_dpi150) = compute_windows_wheel_deltas(false, 0.0, -80.0);
        assert_eq!(
            super::quantize_windows_wheel_detents(
                &mut q, rv_dpi150, rh_dpi150, 0, false, true, 150
            ),
            (Some(-120), None)
        );

        // 2. Surrogate pair `[hi_down, lo_down, lo_up, hi_up]` + 16-UTF16-unit chunking
        let (units, has_ctrl, chunks) = build_win_text_commit_chunks("😀\n");
        assert_eq!(units, 3);
        assert!(has_ctrl);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 4);
        unsafe {
            assert_eq!(chunks[0][0].u.ki.dw_flags, KEYEVENTF_UNICODE);
            assert_eq!(chunks[0][1].u.ki.dw_flags, KEYEVENTF_UNICODE);
            assert_eq!(
                chunks[0][2].u.ki.dw_flags,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            );
            assert_eq!(
                chunks[0][3].u.ki.dw_flags,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            );
            assert_eq!(chunks[0][0].u.ki.w_scan, chunks[0][3].u.ki.w_scan);
            assert_eq!(chunks[0][1].u.ki.w_scan, chunks[0][2].u.ki.w_scan);
            assert_eq!(chunks[1][0].u.ki.w_vk, 0x0D);
        }

        let (long_units, _, long_chunks) =
            build_win_text_commit_chunks("0123456789abcdef0123456789");
        assert_eq!(long_units, 26);
        assert_eq!(long_chunks.len(), 2);
        assert!(long_chunks.iter().all(|c| c.len() <= 32));

        // 3. Hibernate preflight rejects when S4 or hiberfil.sys is missing
        let mut caps: SystemPowerCapabilitiesRaw = unsafe { zeroed() };
        caps.system_s3 = 1;
        assert!(validate_windows_power_caps(&caps, false).is_ok());
        assert!(
            validate_windows_power_caps(&caps, true)
                .unwrap_err()
                .starts_with("CAPABILITY_UNSUPPORTED:")
        );
        caps.system_s4 = 1;
        caps.hiber_file_present = 1;
        assert!(validate_windows_power_caps(&caps, true).is_ok());

        // 4. Universal `send_key_combo`
        assert_eq!(send_key_combo("ctrl_m").unwrap(), "sent ctrl+m");
        assert_eq!(send_key_combo("F24").unwrap(), "sent f24");
        assert_eq!(send_key_combo("redo").unwrap(), "sent Ctrl+Y");
        assert!(
            send_key_combo("invalid_bogus_key")
                .unwrap_err()
                .starts_with("INVALID_ARGUMENT:")
        );
    }

    #[test]
    fn windows_firewall_rule_matcher_and_black_frame_detector_behave_accurately() {
        let exe = r"c:\program files\kuku remote\kuku-remote-app.exe";
        let good_tcp = "v2.31|Action=Allow|Active=TRUE|Dir=In|Protocol=6|App=C:\\Program Files\\KuKu Remote\\kuku-remote-app.exe|Name=KuKuRemote-In-TCP|\0";
        let wrong_dir = r"v2.31|Action=Allow|Active=TRUE|Dir=Out|Protocol=6|App=C:\Program Files\KuKu Remote\kuku-remote-app.exe|Name=KuKuRemote-In-TCP|";
        let bak_name = r"v2.31|Action=Allow|Active=TRUE|Dir=In|Protocol=6|App=C:\Program Files\KuKu Remote\kuku-remote-app.exe|Name=KuKuRemote-In-TCP.bak|";
        let wrong_proto = r"v2.31|Action=Allow|Active=TRUE|Dir=In|Protocol=6|App=C:\Program Files\KuKu Remote\kuku-remote-app.exe|Name=KuKuRemote-In-UDP|";
        let stale_udp = r"v2.31|Action=Allow|Active=TRUE|Dir=In|Protocol=17|App=C:\Users\me\AppData\Local\KuKu Remote\kuku-remote-app.exe|Name=KuKuRemote-In-UDP|";
        assert!(firewall_rule_matches_exe(
            good_tcp,
            "Name=KuKuRemote-In-TCP",
            Some(exe)
        ));
        assert!(!firewall_rule_matches_exe(
            wrong_dir,
            "Name=KuKuRemote-In-TCP",
            Some(exe)
        ));
        assert!(!firewall_rule_matches_exe(
            bak_name,
            "Name=KuKuRemote-In-TCP",
            Some(exe)
        ));
        assert!(!firewall_rule_matches_exe(
            wrong_proto,
            "Name=KuKuRemote-In-UDP",
            Some(exe)
        ));
        assert!(!firewall_rule_matches_exe(
            stale_udp,
            "Name=KuKuRemote-In-UDP",
            Some(exe)
        ));

        let black = vec![0u8; 64 * 64 * 4];
        assert!(is_sampled_rgba_all_black(&black));
        let mut lit = black;
        lit[0] = 12;
        assert!(!is_sampled_rgba_all_black(&lit));
    }

    #[test]
    fn d3d11_half_scale_matches_bilinear_with_padded_and_unaligned_rows() {
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        };

        // 162 output pixels exercise the final two-pixel store. A one-pixel
        // change in either input dimension must still use the general filter.
        let mut scaler = kuku_remote::h264_vt::RgbaBilinearRowScaler::new();
        for (w, h, pitch, offset) in [
            (324, 320, 1312, 0),
            (324, 320, 1312, 1),
            (324, 320, 1300, 0),
            (325, 320, 1312, 0),
            (324, 319, 1312, 0),
        ] {
            let mut storage = vec![0u8; pitch * h + 16];
            let start = storage.as_ptr().align_offset(16) + offset;
            let src = &mut storage[start..start + pitch * h];
            let mut seed = 17u32;
            for byte in src.iter_mut() {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *byte = (seed >> 24) as u8;
            }
            for (format, bgra) in [
                (DXGI_FORMAT_B8G8R8A8_UNORM, true),
                (DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, true),
                (DXGI_FORMAT_R8G8B8A8_UNORM, false),
                (DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, false),
            ] {
                let dims = (w as u32, h as u32);
                let (dw, dh, actual) = unsafe {
                    read_d3d11_mapped_to_rgba(
                        src.as_ptr(),
                        pitch,
                        dims.0,
                        dims.1,
                        format,
                        160,
                        WinHdrTonemapParams::sdr_default(),
                    )
                }
                .unwrap();
                assert_eq!((dw, dh), (162, 160));
                let mut expected = vec![0; actual.len()];
                scaler.scale_rows_into(dims, (dw, dh), &mut expected, |y, row| {
                    row.copy_from_slice(&src[y * pitch..y * pitch + w * 4]);
                    if bgra {
                        for px in row.as_chunks_mut::<4>().0 {
                            px.swap(0, 2);
                        }
                    }
                });
                assert!(
                    actual == expected,
                    "mismatch at {w}x{h}, pitch={pitch}, offset={offset}, {format:?}"
                );
            }
        }
    }

    #[test]
    fn d3d11_mapped_bilinear_downscale_preserves_1px_strokes_at_1080p_and_2k() {
        const SRC_W: usize = 3840;
        const SRC_H: usize = 2160;
        let mut bgra_4k = vec![0u8; SRC_W * SRC_H * 4];
        let vx = 1921usize;
        let hy = 1081usize;
        for y in 0..SRC_H {
            let row_start = y * SRC_W * 4;
            if y == hy {
                bgra_4k[row_start..row_start + SRC_W * 4].fill(255);
            } else {
                let p = row_start + vx * 4;
                bgra_4k[p..p + 4].fill(255);
            }
        }

        for &(max_h, exp_w, exp_h) in &[(1080u32, 1920u32, 1080u32), (1440u32, 2560u32, 1440u32)] {
            let (out_w, out_h, rgba) = unsafe {
                read_d3d11_mapped_to_rgba(
                    bgra_4k.as_ptr(),
                    SRC_W * 4,
                    SRC_W as u32,
                    SRC_H as u32,
                    windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                    max_h,
                    WinHdrTonemapParams::sdr_default(),
                )
            }
            .expect("read_d3d11_mapped_to_rgba must succeed");
            assert_eq!((out_w, out_h), (exp_w, exp_h));
            for row in rgba.chunks_exact((out_w as usize) * 4) {
                let row_max = row.as_chunks::<4>().0.iter().map(|px| px[0]).max().unwrap_or(0);
                assert!(row_max >= 64, "1px vertical stroke dropped out at max_h={max_h}");
            }
            let best_h = rgba
                .chunks_exact((out_w as usize) * 4)
                .map(|row| row.as_chunks::<4>().0.iter().map(|px| px[0]).min().unwrap_or(0))
                .max()
                .unwrap_or(0);
            assert!(best_h >= 64, "1px horizontal stroke dropped out at max_h={max_h}");
        }
    }

    #[test]
    fn headless_mousekeys_hittest_res_ids_and_visual_input_filter_behave_deterministically() {
        // 1. Win32 `MOUSEKEYS` struct ABI layout & silent virtual-mouse flags
        assert_eq!(size_of::<WinMouseKeys>(), 28);
        assert_eq!(parse_headless_mousekeys_lock("1234:98"), Some((1234, 98)));
        assert_eq!(parse_headless_mousekeys_lock("0:98"), None);
        assert_eq!(parse_headless_mousekeys_lock("malformed"), None);
        let active_flags = compute_headless_mousekeys_active_flags(
            MKF_INDICATOR | MKF_HOTKEYSOUND | MKF_REPLACENUMBERS | 0x20,
        );
        assert_eq!(active_flags, MKF_MOUSEKEYSON | MKF_AVAILABLE | 0x20);

        // 2. `GetIconInfoExW` standard cursor resource ID & `user32.dll` module matcher
        assert_eq!(map_win32_std_cursor_res_id(32512), Some(CursorShapeKind::Default));
        assert_eq!(map_win32_std_cursor_res_id(32513), Some(CursorShapeKind::Text));
        assert_eq!(map_win32_std_cursor_res_id(32514), Some(CursorShapeKind::Wait));
        assert_eq!(map_win32_std_cursor_res_id(32650), Some(CursorShapeKind::Progress));
        assert_eq!(map_win32_std_cursor_res_id(32642), Some(CursorShapeKind::NwseResize));
        assert_eq!(map_win32_std_cursor_res_id(32643), Some(CursorShapeKind::NeswResize));
        assert_eq!(map_win32_std_cursor_res_id(32644), Some(CursorShapeKind::EwResize));
        assert_eq!(map_win32_std_cursor_res_id(32645), Some(CursorShapeKind::NsResize));
        assert_eq!(map_win32_std_cursor_res_id(32649), Some(CursorShapeKind::Pointer));
        assert_eq!(map_win32_std_cursor_res_id(32663), Some(CursorShapeKind::Grabbing));
        assert_eq!(map_win32_std_cursor_res_id(999), None);
        assert!(is_win32_user32_cursor_module(&[0]));
        assert!(is_win32_user32_cursor_module(&wide_z(r"C:\Windows\System32\USER32.dll")));
        assert!(is_win32_user32_cursor_module(&wide_z("user32.dll")));
        assert!(!is_win32_user32_cursor_module(&wide_z(r"C:\App\chrome.dll")));

        // 3. Win32 `WM_NCHITTEST`, UIPI window-border fallback, Edit classes, and drag latch
        assert_eq!(map_wm_nchittest_to_cursor_shape(10), Some(CursorShapeKind::EwResize));
        assert_eq!(map_wm_nchittest_to_cursor_shape(15), Some(CursorShapeKind::NsResize));
        assert_eq!(map_wm_nchittest_to_cursor_shape(13), Some(CursorShapeKind::NwseResize));
        assert_eq!(map_wm_nchittest_to_cursor_shape(16), Some(CursorShapeKind::NeswResize));
        assert_eq!(map_wm_nchittest_to_cursor_shape(21), Some(CursorShapeKind::Pointer));
        assert_eq!(map_wm_nchittest_to_cursor_shape(1), None);

        let rc = RECT {
            left: 100,
            top: 200,
            right: 500,
            bottom: 600,
        };
        assert_eq!(
            infer_uipi_window_border_resize_shape(102, 203, rc, 8),
            Some(CursorShapeKind::NwseResize)
        );
        assert_eq!(
            infer_uipi_window_border_resize_shape(496, 203, rc, 8),
            Some(CursorShapeKind::NeswResize)
        );
        assert_eq!(
            infer_uipi_window_border_resize_shape(103, 400, rc, 8),
            Some(CursorShapeKind::EwResize)
        );
        assert_eq!(
            infer_uipi_window_border_resize_shape(300, 596, rc, 8),
            Some(CursorShapeKind::NsResize)
        );
        assert_eq!(infer_uipi_window_border_resize_shape(250, 350, rc, 8), None);

        assert!(is_text_input_window_class_name("Edit"));
        assert!(is_text_input_window_class_name("RICHEDIT50W"));
        assert!(is_text_input_window_class_name("Scintilla"));
        assert!(!is_text_input_window_class_name("Chrome_RenderWidgetHostHWND"));

        for shape in [
            CursorShapeKind::EwResize,
            CursorShapeKind::NsResize,
            CursorShapeKind::NwseResize,
            CursorShapeKind::NeswResize,
            CursorShapeKind::Grab,
            CursorShapeKind::Grabbing,
        ] {
            assert_eq!(decode_latched_resize_shape(encode_latched_resize_shape(shape)), Some(shape));
        }

        // 4. Visual-input filter excludes passive mouse hovering (`buttons == 0 && prev == 0`)
        let hover = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0,
            x_or_dx: 10_000,
            y_or_dy: 20_000,
        };
        let down = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 1,
            x_or_dx: 10_000,
            y_or_dy: 20_000,
        };
        assert!(!is_visual_mutating_input_packet(&hover, 0));
        assert!(is_visual_mutating_input_packet(&down, 0));
        assert!(is_visual_mutating_input_packet(&down, 1));
        assert!(is_visual_mutating_input_packet(&hover, 1));
        assert!(!is_visual_mutating_input_packet(
            &KrpInputPacket::WheelScroll {
                line_units: false,
                dx: 0.0,
                dy: 0.0,
                phase_flags: 0,
            },
            0
        ));
        assert!(is_visual_mutating_input_packet(
            &KrpInputPacket::WheelScroll {
                line_units: false,
                dx: 0.0,
                dy: -120.0,
                phase_flags: 0,
            },
            0
        ));
    }

    #[test]
    fn auto_virtual_display_tears_down_on_disconnect_when_physical_monitor_existed() {
        // Truly headless host (no previous physical monitor): stays alive when headless mode is ON
        assert!(should_keep_auto_virtual_display_active(false, false, true, false));
        assert!(!should_keep_auto_virtual_display_active(false, false, false, false));

        // Host with a sleeping/DPMS-off physical monitor (`prev_primary_opt.is_some()`):
        // stays alive while a controller is connected, but MUST tear down once all controllers
        // disconnect even when `headless_enabled` defaults to `true`.
        assert!(should_keep_auto_virtual_display_active(false, true, true, true));
        assert!(!should_keep_auto_virtual_display_active(false, true, true, false));

        // Physical monitor came back online: always tear down temporary auto-VDD
        assert!(!should_keep_auto_virtual_display_active(true, true, true, true));
        assert!(!should_keep_auto_virtual_display_active(true, false, true, true));
    }

    #[test]
    fn win_ccd_physical_target_classifier_accepts_gpu_dp_and_rejects_virtual_outputs() {
        // Real PCI GPU DisplayPort / HDMI / embedded DP outputs
        assert!(is_win_ccd_target_physical_connected(
            10, // DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
            1,
            r"\\?\PCI#VEN_10DE&DEV_2684&SUBSYS_000010DE&REV_A1#4&1234&0&0008#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}"
        ));
        assert!(is_win_ccd_target_physical_connected(
            5, // HDMI
            1,
            r"\\?\PCI#VEN_8086&DEV_A780#3&11583659&0&10"
        ));
        assert!(is_win_ccd_target_physical_connected(
            11, // DISPLAYPORT_EMBEDDED
            1,
            r"\\?\PCI#VEN_1002&DEV_15BF#4&abcd&0&0041"
        ));
        // Unavailable target must be rejected
        assert!(!is_win_ccd_target_physical_connected(
            10,
            0,
            r"\\?\PCI#VEN_10DE&DEV_2684"
        ));
        // Virtual / Miracast / indirect / other technologies must be rejected
        for tech in [15u32, 16, 17, u32::MAX] {
            assert!(!is_win_ccd_target_physical_connected(
                tech,
                1,
                r"\\?\PCI#VEN_10DE&DEV_2684"
            ));
        }
        // Software / virtual / ROOT / SWD adapters must be rejected even with DP technology code
        for adapter in [
            r"\\?\ROOT#DISPLAY#0000",
            r"\\?\SWD#DRIVERENUM#MttVDD",
            r"\\?\PCI#FAKE_PARSEC_ADAPTER",
            r"Microsoft Basic Display Driver",
            r"\\?\ROOT#SUDOVDA#0000",
            r"\\?\ROOT#RDP_VDD#0000",
        ] {
            assert!(!is_win_ccd_target_physical_connected(10, 1, adapter));
        }
    }

    #[test]
    fn dxgi_transient_fail_backoff_scales_exponentially_and_caps() {
        assert_eq!(dxgi_transient_fail_backoff(0), std::time::Duration::from_secs(2));
        assert_eq!(dxgi_transient_fail_backoff(1), std::time::Duration::from_secs(2));
        assert_eq!(dxgi_transient_fail_backoff(2), std::time::Duration::from_secs(5));
        assert_eq!(dxgi_transient_fail_backoff(3), std::time::Duration::from_secs(15));
        assert_eq!(dxgi_transient_fail_backoff(4), std::time::Duration::from_secs(30));
        assert_eq!(dxgi_transient_fail_backoff(25), std::time::Duration::from_secs(30));
    }

    #[test]
    fn mtt_vdd_custom_mode_normalization_preserves_foldable_and_portrait_resolutions() {
        assert_eq!(normalize_mtt_vdd_custom_mode(2480, 2200, 60), (2480, 2200, 60));
        assert_eq!(normalize_mtt_vdd_custom_mode(2200, 2480, 120), (2200, 2480, 120));
        assert_eq!(normalize_mtt_vdd_custom_mode(2160, 3840, 30), (2160, 3840, 60));
        assert_eq!(normalize_mtt_vdd_custom_mode(2481, 2201, 240), (2480, 2200, 144));
        assert_eq!(normalize_mtt_vdd_custom_mode(640, 480, 0), (800, 600, 60));
        assert_eq!(normalize_mtt_vdd_custom_mode(9000, 5000, 90), (7680, 4320, 90));

        assert!(should_inject_mtt_vdd_custom_mode(0, true, true));
        assert!(!should_inject_mtt_vdd_custom_mode(60, true, true));
        assert!(!should_inject_mtt_vdd_custom_mode(0, false, true));
        assert!(!should_inject_mtt_vdd_custom_mode(0, true, false));
    }

    #[test]
    fn absolute_dpi_percent_survives_resolution_change_without_175_to_225_drift() {
        // 4K native (`min_rel = -2`, recommended 150%, max 250%) at 175% (`cur_rel = 1`)
        let (rel_4k, pct_4k) = compute_target_ccd_rel_and_expected_percent(-2, 5, 175);
        assert_eq!((rel_4k, pct_4k), (1, 175));

        // After switching to 1080p (`min_rel = 0`, recommended 100%, max 175%), 175% maps to `rel = 3`
        let (rel_1080p, pct_1080p) = compute_target_ccd_rel_and_expected_percent(0, 3, 175);
        assert_eq!((rel_1080p, pct_1080p), (3, 175));

        // Previously storing `rel_1080p = 3` and applying it back on 4K yielded step idx 2+3 = 225%!
        // Storing absolute `175u32` and resolving AFTER restoring 4K yields `rel = 1` (175%).
        let (restored_rel, restored_pct) = compute_target_ccd_rel_and_expected_percent(-2, 5, 175);
        assert_eq!((restored_rel, restored_pct), (1, 175));
    }

    #[test]
    fn ccd_hdr_struct_sizes_match_win32_abi() {
        assert_eq!(size_of::<WinCcdDeviceInfoHeader>(), 20);
        assert_eq!(size_of::<WinCcdAdvancedColorInfo>(), 32);
        assert_eq!(size_of::<WinCcdSdrWhiteLevel>(), 24);
        assert_eq!(
            WinHdrTonemapParams::sdr_default(),
            WinHdrTonemapParams {
                sdr_white_milli: 1000,
                max_luminance_nits: 0,
                is_hdr10_pq: false,
                is_hdr: false,
            }
        );
    }

    #[test]
    fn scrgb_fp16_hdr_sdr_white_level_reconstructs_exact_srgb() {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;

        let make_fp16_frame = |r: u16, g: u16, b: u16, a: u16| -> Vec<u8> {
            let mut px = [0u8; 8];
            px[0..2].copy_from_slice(&r.to_le_bytes());
            px[2..4].copy_from_slice(&g.to_le_bytes());
            px[4..6].copy_from_slice(&b.to_le_bytes());
            px[6..8].copy_from_slice(&a.to_le_bytes());
            let mut buf = Vec::with_capacity(16 * 16 * 8);
            for _ in 0..(16 * 16) {
                buf.extend_from_slice(&px);
            }
            buf
        };

        // `sdr_white_milli = 2000` (160 nits => sdr_scale = 2.0): scRGB (2.0, 1.0, 0.5) -> sRGB (255, 188, 137)
        let f_2000 = make_fp16_frame(0x4000, 0x3C00, 0x3800, 0x3C00);
        let hdr_2000 = WinHdrTonemapParams {
            sdr_white_milli: 2000,
            max_luminance_nits: 1000,
            is_hdr10_pq: false,
            is_hdr: true,
        };
        let (w, h, rgba) = unsafe {
            read_d3d11_mapped_to_rgba(
                f_2000.as_ptr(),
                16 * 8,
                16,
                16,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                16,
                hdr_2000,
            )
        }
        .expect("scRGB FP16 readback must succeed");
        assert_eq!((w, h), (16, 16));
        assert_eq!(&rgba[0..4], &[255, 188, 137, 255]);

        // Re-running on the same thread with `sdr_white_milli = 4000` (320 nits => sdr_scale = 4.0)
        // must rebuild the thread-local LUT in-place: scRGB (4.0, 2.0, 1.0) -> sRGB (255, 188, 137)
        let f_4000 = make_fp16_frame(0x4400, 0x4000, 0x3C00, 0x3C00);
        let hdr_4000 = WinHdrTonemapParams {
            sdr_white_milli: 4000,
            ..hdr_2000
        };
        let (_, _, rgba_4000) = unsafe {
            read_d3d11_mapped_to_rgba(
                f_4000.as_ptr(),
                16 * 8,
                16,
                16,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                16,
                hdr_4000,
            )
        }
        .expect("scRGB FP16 readback at 4000 must succeed");
        assert_eq!(&rgba_4000[0..4], &[255, 188, 137, 255]);

        // Negative scRGB values clamp cleanly to 0 under SDR default (1000).
        let f_neg = make_fp16_frame(0xBC00, 0x3800, 0x0000, 0x3C00);
        let (_, _, rgba_neg) = unsafe {
            read_d3d11_mapped_to_rgba(
                f_neg.as_ptr(),
                16 * 8,
                16,
                16,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                16,
                WinHdrTonemapParams::sdr_default(),
            )
        }
        .expect("scRGB FP16 negative clamp readback must succeed");
        assert_eq!(&rgba_neg[0..4], &[0, 188, 0, 255]);
    }

    #[test]
    fn rgb10_hdr10_pq_bt2020_vs_sdr_10bit_conversion() {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R10G10B10A2_UNORM;

        let make_rgb10_frame = |r10: u32, g10: u32, b10: u32| -> Vec<u8> {
            let px = (r10 & 0x3ff) | ((g10 & 0x3ff) << 10) | ((b10 & 0x3ff) << 20) | (3 << 30);
            let bytes = px.to_le_bytes();
            let mut buf = Vec::with_capacity(16 * 16 * 4);
            for _ in 0..(16 * 16) {
                buf.extend_from_slice(&bytes);
            }
            buf
        };

        // 1. SDR 10-bit (`is_hdr10_pq = false`) keeps fast `>> 2` path unchanged.
        let sdr_frame = make_rgb10_frame(800, 400, 200);
        let (_, _, sdr_rgba) = unsafe {
            read_d3d11_mapped_to_rgba(
                sdr_frame.as_ptr(),
                16 * 4,
                16,
                16,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                16,
                WinHdrTonemapParams::sdr_default(),
            )
        }
        .expect("SDR RGB10 readback must succeed");
        assert_eq!(&sdr_rgba[0..4], &[200, 100, 50, 255]);

        // 2. HDR10 PQ BT.2020 (`is_hdr10_pq = true`, `sdr_white_milli = 2000` => 160 nits SDR white):
        //    - 80 nits (PQ code 497) => 0.5 * SDR white => sRGB ~188 (vs SDR `>> 2` = 124).
        //    - 160 nits (PQ code 569) => 1.0 * SDR white => shoulder C1 maps 1.0 -> 0.925 => sRGB ~246.
        //    - 1000 nits (PQ code 769) => highlight shoulder compresses near 254..=255 without clipping SDR white.
        let hdr_pq = WinHdrTonemapParams {
            sdr_white_milli: 2000,
            max_luminance_nits: 1000,
            is_hdr10_pq: true,
            is_hdr: true,
        };
        let f_80 = make_rgb10_frame(497, 497, 497);
        let (_, _, rgba_80) = unsafe {
            read_d3d11_mapped_to_rgba(
                f_80.as_ptr(),
                16 * 4,
                16,
                16,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                16,
                hdr_pq,
            )
        }
        .expect("HDR10 PQ 80-nit readback must succeed");
        assert!((rgba_80[0] as i32 - 188).abs() <= 1, "got {}", rgba_80[0]);
        assert_eq!(rgba_80[0], rgba_80[1]);
        assert_eq!(rgba_80[1], rgba_80[2]);
        assert_eq!(rgba_80[3], 255);

        let f_160 = make_rgb10_frame(569, 569, 569);
        let (_, _, rgba_160) = unsafe {
            read_d3d11_mapped_to_rgba(
                f_160.as_ptr(),
                16 * 4,
                16,
                16,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                16,
                hdr_pq,
            )
        }
        .expect("HDR10 PQ 160-nit readback must succeed");
        assert!((rgba_160[0] as i32 - 246).abs() <= 1, "got {}", rgba_160[0]);

        let f_1000 = make_rgb10_frame(769, 769, 769);
        let (_, _, rgba_1000) = unsafe {
            read_d3d11_mapped_to_rgba(
                f_1000.as_ptr(),
                16 * 4,
                16,
                16,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                16,
                hdr_pq,
            )
        }
        .expect("HDR10 PQ 1000-nit readback must succeed");
        assert!(rgba_1000[0] > rgba_160[0] && rgba_1000[0] >= 254);

        // Pure BT.2020 red clamps negative BT.709 G/B matrix components to 0 without wraparound.
        let f_red = make_rgb10_frame(569, 0, 0);
        let (_, _, rgba_red) = unsafe {
            read_d3d11_mapped_to_rgba(
                f_red.as_ptr(),
                16 * 4,
                16,
                16,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                16,
                hdr_pq,
            )
        }
        .expect("HDR10 PQ pure red readback must succeed");
        assert!(rgba_red[0] >= 250 && rgba_red[1] == 0 && rgba_red[2] == 0 && rgba_red[3] == 255);
    }

    #[test]
    fn power_broadcast_ignores_monitor_power_on_and_away_mode_guids() {
        const GUID_MONITOR_POWER_ON: windows::core::GUID =
            windows::core::GUID::from_u128(0x02731015_4510_4526_99E6_E5A17EBD1AEA);
        const GUID_SYSTEM_AWAYMODE: windows::core::GUID =
            windows::core::GUID::from_u128(0x98A7F580_01F7_48AA_9C0F_44352C29E5C0);

        assert_ne!(GUID_CONSOLE_DISPLAY_STATE, GUID_MONITOR_POWER_ON);
        assert_ne!(GUID_CONSOLE_DISPLAY_STATE, GUID_SYSTEM_AWAYMODE);

        // Only `PBT_APMSUSPEND` / `PBT_APMRESUMESUSPEND` / `PBT_APMRESUMEAUTOMATIC` map to suspend/resume.
        assert_eq!(
            classify_win_power_broadcast(PBT_APMSUSPEND, None),
            WinPowerBroadcastAction::Suspend
        );
        assert_eq!(
            classify_win_power_broadcast(PBT_APMRESUMESUSPEND, None),
            WinPowerBroadcastAction::Resume
        );
        assert_eq!(
            classify_win_power_broadcast(PBT_APMRESUMEAUTOMATIC, None),
            WinPowerBroadcastAction::Resume
        );

        // `GUID_CONSOLE_DISPLAY_STATE` controls display-off state, never host suspend.
        assert_eq!(
            classify_win_power_broadcast(
                PBT_POWERSETTINGCHANGE,
                Some((GUID_CONSOLE_DISPLAY_STATE, 0)),
            ),
            WinPowerBroadcastAction::ConsoleDisplayState(0)
        );
        assert_eq!(
            classify_win_power_broadcast(
                PBT_POWERSETTINGCHANGE,
                Some((GUID_CONSOLE_DISPLAY_STATE, 1)),
            ),
            WinPowerBroadcastAction::ConsoleDisplayState(1)
        );

        // `GUID_MONITOR_POWER_ON` and `GUID_SYSTEM_AWAYMODE` must never map to `Suspend` or `Resume`.
        for guid in [GUID_MONITOR_POWER_ON, GUID_SYSTEM_AWAYMODE] {
            for state in [0_u32, 1_u32] {
                assert_eq!(
                    classify_win_power_broadcast(PBT_POWERSETTINGCHANGE, Some((guid, state))),
                    WinPowerBroadcastAction::Ignored
                );
            }
        }
    }

    #[test]
    fn persisted_display_override_roundtrip_and_legacy_fallback() {
        let mut saved_map = std::collections::HashMap::new();
        saved_map.insert(
            r"\\.\DISPLAY1".to_owned(),
            WinSavedDisplayMode {
                device_w: [0u16; 32],
                width: 2560,
                height: 1440,
                frequency: 144,
                orientation: 0,
            },
        );
        saved_map.insert(
            r"\\.\DISPLAY2".to_owned(),
            WinSavedDisplayMode {
                device_w: [0u16; 32],
                width: 1920,
                height: 1080,
                frequency: 60,
                orientation: 0,
            },
        );
        let mut dpi_map = std::collections::HashMap::new();
        dpi_map.insert(r"\\.\DISPLAY1".to_owned(), 150u32);

        let entries = build_persisted_display_overrides(&saved_map, Some(&dpi_map));
        assert_eq!(entries.len(), 2);
        let json = serde_json::to_string(&entries).expect("serialize PersistedDisplayOverride");
        let parsed =
            parse_persisted_display_overrides(&json).expect("deserialize PersistedDisplayOverride");
        assert_eq!(parsed, entries);
        assert_eq!(parsed[0].device, r"\\.\DISPLAY1");
        assert_eq!(parsed[0].width, 2560);
        assert_eq!(parsed[0].height, 1440);
        assert_eq!(parsed[0].frequency, 144);
        assert_eq!(parsed[0].dpi_scale_percent, Some(150));
        assert_eq!(parsed[1].dpi_scale_percent, None);

        // Legacy `Vec<String>` marker format must remain deserializable.
        let legacy_json = r#"["\\\\.\\DISPLAY1","  ","\\\\.\\DISPLAY2"]"#;
        let legacy_parsed =
            parse_persisted_display_overrides(legacy_json).expect("deserialize legacy Vec<String>");
        assert_eq!(
            legacy_parsed,
            vec![
                PersistedDisplayOverride {
                    device: r"\\.\DISPLAY1".to_owned(),
                    width: 0,
                    height: 0,
                    frequency: 0,
                    dpi_scale_percent: None,
                },
                PersistedDisplayOverride {
                    device: r"\\.\DISPLAY2".to_owned(),
                    width: 0,
                    height: 0,
                    frequency: 0,
                    dpi_scale_percent: None,
                },
            ]
        );
    }

    #[test]
    fn dxgi_cursor_visibility_tracks_dynamic_sw_cursor_transitions() {
        let mut saw_hw = false;
        let mut sw_obs = false;
        let mut sw_streak = 0u8;

        // 1. HW pointer seen -> visible HW cursor, not baked into texture.
        let (hw, baked) = update_dxgi_cursor_visibility(
            &mut saw_hw,
            &mut sw_obs,
            &mut sw_streak,
            100,
            true,
            true,
            false,
            true,
            false,
        );
        assert!(saw_hw && !sw_obs && sw_streak == 0 && hw && !baked);

        // 2. Single transitional `!pointer_visible` pulse during or after mode switch does NOT latch SW cursor.
        let (hw, baked) = update_dxgi_cursor_visibility(
            &mut saw_hw,
            &mut sw_obs,
            &mut sw_streak,
            150,
            false,
            true,
            false,
            true,
            true,
        );
        assert!(saw_hw && !sw_obs && sw_streak == 0 && hw && !baked);
        let (hw, baked) = update_dxgi_cursor_visibility(
            &mut saw_hw,
            &mut sw_obs,
            &mut sw_streak,
            180,
            false,
            true,
            false,
            true,
            false,
        );
        assert!(saw_hw && !sw_obs && sw_streak == 1 && hw && !baked);

        // 3. Second corroborated desktop-present frame with `!pointer_visible` latches SW cursor.
        let (hw, baked) = update_dxgi_cursor_visibility(
            &mut saw_hw,
            &mut sw_obs,
            &mut sw_streak,
            200,
            false,
            true,
            false,
            true,
            false,
        );
        assert!(!saw_hw && sw_obs && sw_streak == 2 && !hw && baked);

        // 4. Subsequent frame with LastMouseUpdateTime == 0 stays software-baked until HW pointer returns.
        let (hw, baked) = update_dxgi_cursor_visibility(
            &mut saw_hw,
            &mut sw_obs,
            &mut sw_streak,
            0,
            false,
            true,
            false,
            false,
            false,
        );
        assert!(!saw_hw && sw_obs && !hw && baked);

        // 5. Transition back to HW pointer restores HW pointer state.
        let (hw, baked) = update_dxgi_cursor_visibility(
            &mut saw_hw,
            &mut sw_obs,
            &mut sw_streak,
            300,
            true,
            true,
            false,
            true,
            false,
        );
        assert!(saw_hw && !sw_obs && sw_streak == 0 && hw && !baked);
    }

    #[test]
    fn dxgi_cursor_visibility_clears_false_sw_latch_on_idle_remote_move_and_mode_grace() {
        let mut saw_hw = false;
        let mut sw_obs = true;
        let mut sw_streak = 2u8;

        // Mode-switch grace immediately clears false SW cursor latch when `sw_cursor_likely == false`.
        let (hw, baked) = update_dxgi_cursor_visibility(
            &mut saw_hw,
            &mut sw_obs,
            &mut sw_streak,
            0,
            false,
            true,
            false,
            false,
            true,
        );
        assert!(!sw_obs && sw_streak == 0 && hw && !baked);

        // Idle remote mouse move with zero DWM desktop presents for >=220ms clears false SW latch.
        assert!(should_clear_false_dxgi_sw_cursor_on_idle_move(
            true, false, 1500, 1200, 1000
        ));
        assert!(!should_clear_false_dxgi_sw_cursor_on_idle_move(
            true, true, 1500, 1200, 1000
        ));
        assert!(!should_clear_false_dxgi_sw_cursor_on_idle_move(
            true, false, 1180, 1150, 1000
        ));
        assert!(!should_clear_false_dxgi_sw_cursor_on_idle_move(
            true, false, 3000, 1200, 1000
        ));
    }

    #[test]
    fn rdp_display_adapter_filter_excludes_rdp_and_preserves_mttvdd() {
        assert!(is_win_rdp_display_adapter_name("microsoft remote display adapter"));
        assert!(is_win_rdp_display_adapter_name("Microsoft Remote Display Adapter"));
        assert!(is_win_rdp_display_adapter_name("rdpudd chained dd"));
        assert!(is_win_rdp_display_adapter_name("rdpdd"));

        assert!(!is_win_rdp_display_adapter_name("mttvdd"));
        assert!(!is_win_rdp_display_adapter_name("Virtual Display Driver"));
        assert!(!is_win_rdp_display_adapter_name("parsec virtual display adapter"));
        assert!(!is_win_rdp_display_adapter_name("sudovda"));
        assert!(!is_win_rdp_display_adapter_name("nvidia geforce rtx 4090"));

        assert!(is_mtt_vdd_adapter_string("MttVDD"));
        assert!(is_mtt_vdd_adapter_string("Virtual Display Driver"));
        assert!(!is_mtt_vdd_adapter_string("Microsoft Remote Display Adapter"));
    }

    #[test]
    fn third_party_vdd_filtering_and_diag_summary_collapse_dead_slots() {
        assert!(is_competing_remote_app_vdd_adapter(
            "todesk virtual display adapter",
            "root\\display\\0001"
        ));
        assert!(is_third_party_remote_vdd_adapter(
            "todesk virtual display adapter",
            "root\\display\\0001"
        ));
        assert!(is_competing_remote_app_vdd_adapter(
            "generic virtual display driver",
            "root\\todeskvdd\\0000"
        ));
        assert!(is_competing_remote_app_vdd_adapter(
            "uu remote display",
            "root\\display\\0002"
        ));
        // Generic non-MttVDD IDDs are distinct from competing remote-app VDDs.
        for (desc, dev_id) in [
            ("parsec virtual display adapter", "root\\parsec\\vdd"),
            ("sudovda virtual display", "root\\sudovda\\0000"),
            ("usb mobile monitor virtual display", "root\\usbmmidd\\0000"),
        ] {
            assert!(is_generic_non_mtt_idd_adapter(desc, dev_id));
            assert!(!is_competing_remote_app_vdd_adapter(desc, dev_id));
            assert!(is_third_party_remote_vdd_adapter(desc, dev_id));
        }
        assert!(!is_third_party_remote_vdd_adapter(
            "virtual display driver",
            "root\\mttvdd\\0000"
        ));
        assert!(!is_competing_remote_app_vdd_adapter(
            "virtual display driver",
            "root\\mttvdd\\0000"
        ));
        assert!(!is_generic_non_mtt_idd_adapter(
            "virtual display driver",
            "root\\mttvdd\\0000"
        ));

        assert_eq!(
            candidate_refresh_rates_for_mode(60),
            vec![Some(60), None]
        );
        assert_eq!(
            candidate_refresh_rates_for_mode(120),
            vec![Some(120), Some(60), None]
        );

        let mut entries = vec![WinDiagAdapterEntry {
            dev_name: r"\\.\DISPLAY1".to_owned(),
            desc: "NVIDIA TITAN X (Pascal)".to_owned(),
            dev_id_low: r"pci\ven_10de&dev_1b00".to_owned(),
            attached: true,
            primary: true,
            is_virtual: false,
        }];
        for idx in 29..53 {
            entries.push(WinDiagAdapterEntry {
                dev_name: format!(r"\\.\DISPLAY{idx}"),
                desc: "Todesk Virtual Display Adapter".to_owned(),
                dev_id_low: format!(r"root\todeskvdd\{idx:04}"),
                attached: false,
                primary: false,
                is_virtual: true,
            });
        }
        entries.push(WinDiagAdapterEntry {
            dev_name: r"\\.\DISPLAY53".to_owned(),
            desc: "Virtual Display Driver".to_owned(),
            dev_id_low: r"root\mttvdd\0000".to_owned(),
            attached: false,
            primary: false,
            is_virtual: true,
        });
        let summary = format_win_display_adapters_diag_summary(&entries);
        let pos_nvidia = summary.find(r"\\.\DISPLAY1").expect("nvidia present");
        let pos_mtt = summary.find(r"\\.\DISPLAY53").expect("mttvdd present");
        let pos_todesk = summary
            .find("Todesk Virtual Display Adapter x24")
            .expect("collapsed todesk group");
        assert!(pos_nvidia < pos_mtt);
        assert!(pos_mtt < pos_todesk);
        assert!(summary.len() < 320, "summary too long: {summary}");
    }

    #[test]
    fn rotate_rgba_for_dxgi_mode_handles_90_180_270_and_max_h() {
        // 3x2 distinct RGBA pixels:
        // (0,0)=1  (1,0)=2  (2,0)=3
        // (0,1)=4  (1,1)=5  (2,1)=6
        let px = |id: u8| [id, id.saturating_mul(10), id.saturating_mul(20), 255];
        let src: Vec<u8> = [1u8, 2, 3, 4, 5, 6]
            .into_iter()
            .flat_map(px)
            .collect();

        // Identity (1): unchanged
        let (w1, h1, out1) = rotate_rgba_for_dxgi_mode(&src, 3, 2, 1);
        assert_eq!((w1, h1), (3, 2));
        assert_eq!(out1, src);

        // DXGI_MODE_ROTATION_ROTATE90 (2): 2x3 with 90° CW frame correction -> [4,1, 5,2, 6,3]
        let (w90, h90, out90) = rotate_rgba_for_dxgi_mode(&src, 3, 2, 2);
        assert_eq!((w90, h90), (2, 3));
        let exp90: Vec<u8> = [4u8, 1, 5, 2, 6, 3].into_iter().flat_map(px).collect();
        assert_eq!(out90, exp90);

        // DXGI_MODE_ROTATION_ROTATE180 (3): 3x2 -> [6,5,4, 3,2,1]
        let (w180, h180, out180) = rotate_rgba_for_dxgi_mode(&src, 3, 2, 3);
        assert_eq!((w180, h180), (3, 2));
        let exp180: Vec<u8> = [6u8, 5, 4, 3, 2, 1].into_iter().flat_map(px).collect();
        assert_eq!(out180, exp180);

        // DXGI_MODE_ROTATION_ROTATE270 (4): 2x3 with 90° CCW / 270° CW frame correction -> [3,6, 2,5, 1,4]
        let (w270, h270, out270) = rotate_rgba_for_dxgi_mode(&src, 3, 2, 4);
        assert_eq!((w270, h270), (2, 3));
        let exp270: Vec<u8> = [3u8, 6, 2, 5, 1, 4].into_iter().flat_map(px).collect();
        assert_eq!(out270, exp270);

        // Logical orientation check for compute_win_capture_max_h_for_rotation
        assert!(dxgi_rotation_swaps_axes(2));
        assert!(!dxgi_rotation_swaps_axes(3));
        assert!(dxgi_rotation_swaps_axes(4));
        assert_eq!(compute_win_capture_max_h_for_rotation(1920, 1080, 2, 1080), 1080);
        assert_eq!(compute_win_capture_max_h_for_rotation(1920, 1080, 1, 1080), 0);
        assert_eq!(compute_win_capture_max_h_for_rotation(3840, 2160, 4, 1440), 1440);
    }

    #[test]
    fn win_clipboard_format_priority_handles_snowair_save_and_copy() {
        // 1. SnowAir/Snipaste/WeChat: CF_HDROP + bitmap image with include_files=false -> Image
        assert_eq!(
            decide_win_clipboard_format(WinClipboardFormatProbe {
                include_files: false,
                has_copy_files: true,
                has_resolved_file_paths: false,
                has_image_data: true,
                has_text: false,
                text_is_multiline: false,
                text_char_len: 0,
            }),
            WinClipboardFormatDecision::Image
        );

        // 2. Normal file copy in Explorer: CF_HDROP without bitmap, include_files=false -> OpaqueFiles
        assert_eq!(
            decide_win_clipboard_format(WinClipboardFormatProbe {
                include_files: false,
                has_copy_files: true,
                has_resolved_file_paths: false,
                has_image_data: false,
                has_text: false,
                text_is_multiline: false,
                text_char_len: 0,
            }),
            WinClipboardFormatDecision::OpaqueFiles
        );

        // 3. File sync enabled with resolved paths -> Files
        assert_eq!(
            decide_win_clipboard_format(WinClipboardFormatProbe {
                include_files: true,
                has_copy_files: true,
                has_resolved_file_paths: true,
                has_image_data: true,
                has_text: false,
                text_is_multiline: false,
                text_char_len: 0,
            }),
            WinClipboardFormatDecision::Files
        );

        // 4. Image + single-line file path / URL metadata -> Image
        assert_eq!(
            decide_win_clipboard_format(WinClipboardFormatProbe {
                include_files: false,
                has_copy_files: false,
                has_resolved_file_paths: false,
                has_image_data: true,
                has_text: true,
                text_is_multiline: false,
                text_char_len: 42,
            }),
            WinClipboardFormatDecision::Image
        );
        assert!(should_prefer_win_clipboard_image_over_text(
            r"C:\Users\demo\Pictures\SnowAir_20261221.png"
        ));
        assert!(should_prefer_win_clipboard_image_over_text("   "));

        // 5. Image + multiline rich text/table -> Text
        assert_eq!(
            decide_win_clipboard_format(WinClipboardFormatProbe {
                include_files: false,
                has_copy_files: false,
                has_resolved_file_paths: false,
                has_image_data: true,
                has_text: true,
                text_is_multiline: true,
                text_char_len: 20,
            }),
            WinClipboardFormatDecision::Text
        );
        assert!(!should_prefer_win_clipboard_image_over_text("col1\tcol2\nrow1\trow2"));

        // 6. Image + huge single-line text (> 1024 chars) -> Text
        assert_eq!(
            decide_win_clipboard_format(WinClipboardFormatProbe {
                include_files: false,
                has_copy_files: false,
                has_resolved_file_paths: false,
                has_image_data: true,
                has_text: true,
                text_is_multiline: false,
                text_char_len: 2048,
            }),
            WinClipboardFormatDecision::Text
        );

        // 7. Plain text only -> Text; nothing -> Empty
        assert_eq!(
            decide_win_clipboard_format(WinClipboardFormatProbe {
                has_text: true,
                text_char_len: 5,
                ..Default::default()
            }),
            WinClipboardFormatDecision::Text
        );
        assert_eq!(
            decide_win_clipboard_format(WinClipboardFormatProbe::default()),
            WinClipboardFormatDecision::Empty
        );
    }

    #[test]
    fn map_logical_mouse_buttons_for_win32_respects_sm_swapbutton() {
        // Standard right-handed mouse (`SM_SWAPBUTTON == 0`): identity mapping.
        assert_eq!(
            map_logical_mouse_buttons_for_win32(false, false, false),
            (false, false)
        );
        assert_eq!(
            map_logical_mouse_buttons_for_win32(true, false, false),
            (true, false)
        );
        assert_eq!(
            map_logical_mouse_buttons_for_win32(false, true, false),
            (false, true)
        );
        assert_eq!(
            map_logical_mouse_buttons_for_win32(true, true, false),
            (true, true)
        );

        // Left-handed mouse (`SM_SWAPBUTTON != 0`): pre-swap logical primary/secondary
        // so `SendInput` + win32k's `SM_SWAPBUTTON` inversion yields the intended logical click.
        assert_eq!(
            map_logical_mouse_buttons_for_win32(false, false, true),
            (false, false)
        );
        assert_eq!(
            map_logical_mouse_buttons_for_win32(true, false, true),
            (false, true)
        );
        assert_eq!(
            map_logical_mouse_buttons_for_win32(false, true, true),
            (true, false)
        );
        assert_eq!(
            map_logical_mouse_buttons_for_win32(true, true, true),
            (true, true)
        );
    }

    #[test]
    fn excluded_password_change_label_allows_password_and_pin_rejects_change_fields() {
        for allowed in [
            "Password",
            "密码",
            "PIN",
            "PIN 码",
            "输入密码",
            "Enter password",
            "Enter PIN",
            "",
        ] {
            assert!(
                !is_excluded_password_change_label(allowed),
                "expected credential box label {allowed:?} to be allowed"
            );
        }
        for rejected in [
            "New password",
            "Confirm password",
            "新密码",
            "确认密码",
            "確認密碼",
            "Neues Kennwort",
            "Nouveau mot de passe",
            "Confirmar contraseña",
        ] {
            assert!(
                is_excluded_password_change_label(rejected),
                "expected password-change label {rejected:?} to be rejected"
            );
        }
    }
}
