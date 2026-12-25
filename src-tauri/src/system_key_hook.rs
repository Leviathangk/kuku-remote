//! Native Windows Low-Level Keyboard Hook (`SetWindowsHookExW(WH_KEYBOARD_LL, ...)`) for seamless
//! remote desktop system-shortcut passthrough (`Win`, `Win+D`, `Win+E`, `Win+R`, `Win+Tab`,
//! `Alt+Tab`, `Alt+Shift+Tab`, `Alt+Esc`, `Alt+F4`, `Alt+Space`, `Ctrl+Esc`, `Ctrl+Shift+Esc`,
//! `PrintScreen`).
//!
//! Safety & Zero-Overhead Invariants:
//! 1. **Zero idle OS hook**: `WH_KEYBOARD_LL` is installed ONLY while at least one remote desktop
//!    stage window has `captureSystemShortcuts` enabled, and is immediately removed via
//!    `UnhookWindowsHookEx` when leaving the stage, toggling capture off, or closing the window.
//! 2. **Zero lock inside `WH_KEYBOARD_LL`**: The Win32 hook callback executes exclusively on the
//!    dedicated `"kuku-win-kbd-hook"` message-pump thread, reads only lock-free atomics
//!    (`ARMED_COUNT` / `ARMED_TOP_HWNDS`), verifies foreground ownership (`GetForegroundWindow` +
//!    `GetAncestor(GA_ROOT/GA_ROOTOWNER)` + parent/owner walk + `!IsIconic`; Windows natively
//!    isolates `WH_KEYBOARD_LL` per desktop so secure desktops never invoke a Default-desktop hook),
//!    and forwards intercepted events over a non-blocking bounded `SyncSender::try_send` so Windows
//!    `LowLevelHooksTimeout` is never hit.
//! 3. **Loopback anti-feedback**: Any event with `LLKHF_INJECTED` (`0x10`) or
//!    `LLKHF_LOWER_IL_INJECTED` (`0x02`) from `SendInput` is passed straight to `CallNextHookEx`.
//! 4. **Strict 1-to-1 key-up pairing**: A 256-bit `swallowed_vks` bitmap guarantees that every key
//!    whose `keydown` was swallowed by `WH_KEYBOARD_LL` also has its matching `keyup` swallowed and
//!    routed through the exact same FIFO event channel — even if `Win` or `Alt` is released before
//!    the chord key or if window focus changes mid-keystroke.

#[cfg(any(target_os = "windows", test))]
pub(crate) const LLKHF_EXTENDED: u32 = 0x01;
#[cfg(any(target_os = "windows", test))]
pub(crate) const LLKHF_LOWER_IL_INJECTED: u32 = 0x02;
#[cfg(any(target_os = "windows", test))]
pub(crate) const LLKHF_INJECTED: u32 = 0x10;
#[cfg(any(target_os = "windows", test))]
pub(crate) const LLKHF_ALTDOWN: u32 = 0x20;
/// Tagged on KuKu's own Windows `SendInput` keyboard events so `WH_KEYBOARD_LL` skips only
/// self-loopback while preserving OEM/vendor keyboard filter/remapper `LLKHF_INJECTED` Win keys.
#[cfg(any(target_os = "windows", test))]
pub(crate) use kuku_remote_backend::desktop_host::KUKU_SYNTHETIC_WIN_EXTRA_INFO;

#[cfg(any(target_os = "windows", test))]
#[inline]
pub(crate) fn is_self_injected_kuku_key(flags: u32, extra_info: usize) -> bool {
    (flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED)) != 0
        && extra_info == KUKU_SYNTHETIC_WIN_EXTRA_INFO
}

#[cfg(any(target_os = "windows", test))]
pub(crate) const WM_SYSCOMMAND_MSG: u32 = 0x0112;
#[cfg(target_os = "windows")]
pub(crate) const WM_NCDESTROY_MSG: u32 = 0x0082;
#[cfg(any(target_os = "windows", test))]
pub(crate) const SC_KEYMENU_CMD: usize = 0xF100;

/// Returns `true` when an active Windows remote desktop stage window should swallow
/// `WM_SYSCOMMAND (SC_KEYMENU)` so `Alt+Space` / lone `Alt` never pops up the local
/// KuKu Remote window system menu or steals focus from remote launchers such as uTools.
#[cfg(any(target_os = "windows", test))]
#[inline]
pub(crate) fn should_suppress_win_syscommand(
    u_msg: u32,
    w_param: usize,
    stage_active: bool,
) -> bool {
    stage_active && u_msg == WM_SYSCOMMAND_MSG && (w_param & 0xFFF0) == SC_KEYMENU_CMD
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(crate) const MOD_LCTRL: u8 = 1 << 0;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(crate) const MOD_RCTRL: u8 = 1 << 1;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(crate) const MOD_LSHIFT: u8 = 1 << 2;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(crate) const MOD_RSHIFT: u8 = 1 << 3;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(crate) const MOD_LALT: u8 = 1 << 4;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(crate) const MOD_RALT: u8 = 1 << 5;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(crate) const MOD_LWIN: u8 = 1 << 6;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(crate) const MOD_RWIN: u8 = 1 << 7;

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSystemKeyPayload {
    pub window_label: String,
    pub code: &'static str,
    pub down: bool,
    pub repeat: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTrackpadGesturePayload {
    pub window_label: String,
    /// `0` = continuous scroll phase enrichment, `1..=10` = `TrackpadGestureKind`.
    pub kind: u8,
    /// Packed `WheelScroll.phase_flags` when `kind == 0`, else `TrackpadGesturePhase as u8`.
    pub phase: u8,
    pub value: f32,
    pub aux_value: f32,
    pub alt_key: bool,
    pub client_x: f64,
    pub client_y: f64,
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn modifier_bit_for_vk(vk_code: u32, scan_code: u32, flags: u32) -> u8 {
    let ext = (flags & LLKHF_EXTENDED) != 0;
    match vk_code {
        0xA2 => MOD_LCTRL,
        0xA3 => MOD_RCTRL,
        0x11 => {
            if ext {
                MOD_RCTRL
            } else {
                MOD_LCTRL
            }
        }
        0xA0 => MOD_LSHIFT,
        0xA1 => MOD_RSHIFT,
        0x10 => {
            if (scan_code & 0xFF) == 0x36 {
                MOD_RSHIFT
            } else {
                MOD_LSHIFT
            }
        }
        0xA4 => MOD_LALT,
        0xA5 => MOD_RALT,
        0x12 => {
            if ext {
                MOD_RALT
            } else {
                MOD_LALT
            }
        }
        0x5B => MOD_LWIN,
        0x5C => MOD_RWIN,
        _ => 0,
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn win32_vk_to_dom_code(
    vk_code: u32,
    scan_code: u32,
    flags: u32,
) -> Option<&'static str> {
    let ext = (flags & LLKHF_EXTENDED) != 0;
    let code = match vk_code {
        0x41 => "KeyA",
        0x42 => "KeyB",
        0x43 => "KeyC",
        0x44 => "KeyD",
        0x45 => "KeyE",
        0x46 => "KeyF",
        0x47 => "KeyG",
        0x48 => "KeyH",
        0x49 => "KeyI",
        0x4A => "KeyJ",
        0x4B => "KeyK",
        0x4C => "KeyL",
        0x4D => "KeyM",
        0x4E => "KeyN",
        0x4F => "KeyO",
        0x50 => "KeyP",
        0x51 => "KeyQ",
        0x52 => "KeyR",
        0x53 => "KeyS",
        0x54 => "KeyT",
        0x55 => "KeyU",
        0x56 => "KeyV",
        0x57 => "KeyW",
        0x58 => "KeyX",
        0x59 => "KeyY",
        0x5A => "KeyZ",
        0x30 => "Digit0",
        0x31 => "Digit1",
        0x32 => "Digit2",
        0x33 => "Digit3",
        0x34 => "Digit4",
        0x35 => "Digit5",
        0x36 => "Digit6",
        0x37 => "Digit7",
        0x38 => "Digit8",
        0x39 => "Digit9",
        0x0D => {
            if ext {
                "NumpadEnter"
            } else {
                "Enter"
            }
        }
        0x1B => "Escape",
        0x08 => "Backspace",
        0x09 => "Tab",
        0x20 => "Space",
        0xBD => "Minus",
        0xBB => "Equal",
        0xDB => "BracketLeft",
        0xDD => "BracketRight",
        0xDC => "Backslash",
        0xBA => "Semicolon",
        0xDE => "Quote",
        0xC0 => "Backquote",
        0xBC => "Comma",
        0xBE => "Period",
        0xBF => "Slash",
        0xE2 => "IntlBackslash",
        0x14 => "CapsLock",
        0x70 => "F1",
        0x71 => "F2",
        0x72 => "F3",
        0x73 => "F4",
        0x74 => "F5",
        0x75 => "F6",
        0x76 => "F7",
        0x77 => "F8",
        0x78 => "F9",
        0x79 => "F10",
        0x7A => "F11",
        0x7B => "F12",
        0x2C => "PrintScreen",
        0x91 => "ScrollLock",
        0x13 => "Pause",
        0x2D => "Insert",
        0x24 => "Home",
        0x21 => "PageUp",
        0x2E => "Delete",
        0x23 => "End",
        0x22 => "PageDown",
        0x27 => "ArrowRight",
        0x25 => "ArrowLeft",
        0x28 => "ArrowDown",
        0x26 => "ArrowUp",
        0x90 => "NumLock",
        0x6F => "NumpadDivide",
        0x6A => "NumpadMultiply",
        0x6D => "NumpadSubtract",
        0x6B => "NumpadAdd",
        0x60 => "Numpad0",
        0x61 => "Numpad1",
        0x62 => "Numpad2",
        0x63 => "Numpad3",
        0x64 => "Numpad4",
        0x65 => "Numpad5",
        0x66 => "Numpad6",
        0x67 => "Numpad7",
        0x68 => "Numpad8",
        0x69 => "Numpad9",
        0x6E => "NumpadDecimal",
        0x5D => "ContextMenu",
        0xA2 => "ControlLeft",
        0xA3 => "ControlRight",
        0x11 => {
            if ext {
                "ControlRight"
            } else {
                "ControlLeft"
            }
        }
        0xA0 => "ShiftLeft",
        0xA1 => "ShiftRight",
        0x10 => {
            if (scan_code & 0xFF) == 0x36 {
                "ShiftRight"
            } else {
                "ShiftLeft"
            }
        }
        0xA4 => "AltLeft",
        0xA5 => "AltRight",
        0x12 => {
            if ext {
                "AltRight"
            } else {
                "AltLeft"
            }
        }
        0x5B => "MetaLeft",
        0x5C => "MetaRight",
        _ => return None,
    };
    Some(code)
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn canonical_win_vk(vk_code: u32, scan_code: u32, flags: u32) -> u32 {
    let ext = (flags & LLKHF_EXTENDED) != 0;
    match vk_code {
        0x11 => {
            if ext {
                0xA3
            } else {
                0xA2
            }
        }
        0x10 => {
            if (scan_code & 0xFF) == 0x36 {
                0xA1
            } else {
                0xA0
            }
        }
        0x12 => {
            if ext {
                0xA5
            } else {
                0xA4
            }
        }
        other => other,
    }
}

#[cfg(any(target_os = "windows", test))]
#[derive(Default)]
pub(crate) struct WinSystemKeyFilter {
    pub(crate) phys_mods: u8,
    swallowed_vks: [u64; 4],
    held_vks: [u64; 4],
    capture_bare_modifiers: bool,
}

#[cfg(any(target_os = "windows", test))]
impl WinSystemKeyFilter {
    const MOD_VK_BITS: [(usize, u8); 8] = [
        (0xA2, MOD_LCTRL),
        (0xA3, MOD_RCTRL),
        (0xA0, MOD_LSHIFT),
        (0xA1, MOD_RSHIFT),
        (0xA4, MOD_LALT),
        (0xA5, MOD_RALT),
        (0x5B, MOD_LWIN),
        (0x5C, MOD_RWIN),
    ];

    pub(crate) const fn new() -> Self {
        Self {
            phys_mods: 0,
            swallowed_vks: [0; 4],
            held_vks: [0; 4],
            capture_bare_modifiers: false,
        }
    }

    pub(crate) fn set_capture_bare_modifiers(&mut self, enabled: bool) {
        self.capture_bare_modifiers = enabled;
    }

    pub(crate) fn reset(&mut self) {
        self.phys_mods = 0;
        self.swallowed_vks = [0; 4];
        self.held_vks = [0; 4];
    }

    /// Seeds initial physical modifier state right after `SetWindowsHookExW` succeeds.
    /// Marks already-held modifiers in `held_vks` (without marking `swallowed_vks`) so any
    /// subsequent auto-repeat of an already-held key (e.g. `Alt` held across `Alt+Tab`) is never
    /// swallowed mid-hold.
    pub(crate) fn seed_os_modifiers(&mut self, os_mods: u8) {
        self.reset();
        self.phys_mods = os_mods;
        for &(vk, bit) in &Self::MOD_VK_BITS {
            if (os_mods & bit) != 0 {
                Self::set_bit(&mut self.held_vks, vk);
            }
        }
    }

    /// Reconciles unswallowed modifier state against `GetAsyncKeyState` without ever resurrecting
    /// `Alt` / `Win` bits after a swallowed release:
    /// 1. For every modifier NOT currently in `swallowed_vks`, if the OS reports it UP, clear its
    ///    stale bit from `phys_mods` and `held_vks` (downward self-healing).
    /// 2. Only passive modifiers (`Ctrl` / `Shift`, which `WH_KEYBOARD_LL` never swallows alone)
    ///    are upward-synced when `!self.has_any_swallowed()`.
    pub(crate) fn reconcile_os_modifiers(&mut self, os_mods: u8) {
        for &(vk, bit) in &Self::MOD_VK_BITS {
            if Self::is_bit_set(&self.swallowed_vks, vk) {
                continue;
            }
            if (os_mods & bit) == 0 {
                self.phys_mods &= !bit;
                Self::clear_bit(&mut self.held_vks, vk);
            }
        }
        if !self.has_any_swallowed() && !self.capture_bare_modifiers {
            const PASSIVE_MASK: u8 = MOD_LCTRL | MOD_RCTRL | MOD_LSHIFT | MOD_RSHIFT;
            let passive_up = os_mods & PASSIVE_MASK;
            self.phys_mods |= passive_up;
            for &(vk, bit) in &Self::MOD_VK_BITS {
                if (passive_up & bit) != 0 {
                    Self::set_bit(&mut self.held_vks, vk);
                }
            }
        }
    }

    /// Clears stale unswallowed keys from `held_vks` (e.g. `VK_TAB` left behind after an
    /// `Alt+Tab` into KuKu Remote whose matching `WM_KEYUP` was dropped by UIPI while the
    /// DWM Task Switcher held foreground) so future `Alt+Tab` presses are never misclassified
    /// as auto-repeats and passed through unswallowed.
    pub(crate) fn reconcile_unswallowed_held_keys<F>(&mut self, mut is_vk_down: F)
    where
        F: FnMut(u32) -> bool,
    {
        for w in 0..4usize {
            let mut mask = self.held_vks[w] & !self.swallowed_vks[w];
            while mask != 0 {
                let bit = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let vk = (w << 6) | bit;
                if vk == 0 || vk >= 256 {
                    continue;
                }
                if !is_vk_down(vk as u32) {
                    Self::clear_bit(&mut self.held_vks, vk);
                    self.phys_mods &= !modifier_bit_for_vk(vk as u32, 0, 0);
                }
            }
        }
    }

    /// Drains all keys still marked in `swallowed_vks` (for example when the hook is disarmed
    /// while `Alt` or `Win` is held) so synthetic key-up releases can be emitted before reset.
    pub(crate) fn drain_swallowed_releases(&mut self) -> Vec<(&'static str, u8)> {
        let mut releases = Vec::new();
        for vk in 1usize..256usize {
            if Self::clear_bit(&mut self.swallowed_vks, vk) {
                Self::clear_bit(&mut self.held_vks, vk);
                let mod_bit = modifier_bit_for_vk(vk as u32, 0, 0);
                self.phys_mods &= !mod_bit;
                if let Some(code) = win32_vk_to_dom_code(vk as u32, 0, 0) {
                    releases.push((code, self.phys_mods));
                }
            }
        }
        releases
    }

    /// Reconciles swallowed and held VKs against physical OS key state during a
    /// `WM_APP_REFRESH_HOOK` hook re-installation:
    /// 1. Any key in `swallowed_vks` that is NO LONGER physically down is cleared from both
    ///    `swallowed_vks` and `held_vks` and returned as a synthetic release so remote state stays
    ///    1-to-1 paired without deadlocking hook refresh.
    /// 2. Any key in `swallowed_vks` that IS still physically down stays tracked in `swallowed_vks`
    ///    and `held_vks` so its upcoming `WM_KEYUP` is still captured cleanly.
    /// 3. Unswallowed `held_vks` and passive/active modifiers are synced to `os_mods`.
    pub(crate) fn reconcile_on_hook_refresh<F>(
        &mut self,
        os_mods: u8,
        mut is_vk_down: F,
    ) -> Vec<(&'static str, u8)>
    where
        F: FnMut(u32) -> bool,
    {
        let mut releases = Vec::new();
        for vk in 1usize..256usize {
            let was_swallowed = Self::is_bit_set(&self.swallowed_vks, vk);
            if was_swallowed {
                if !is_vk_down(vk as u32) {
                    Self::clear_bit(&mut self.swallowed_vks, vk);
                    Self::clear_bit(&mut self.held_vks, vk);
                    let mod_bit = modifier_bit_for_vk(vk as u32, 0, 0);
                    self.phys_mods &= !mod_bit;
                    if let Some(code) = win32_vk_to_dom_code(vk as u32, 0, 0) {
                        releases.push((code, self.phys_mods));
                    }
                } else {
                    Self::set_bit(&mut self.held_vks, vk);
                    self.phys_mods |= modifier_bit_for_vk(vk as u32, 0, 0);
                }
            } else if Self::is_bit_set(&self.held_vks, vk) && !is_vk_down(vk as u32) {
                Self::clear_bit(&mut self.held_vks, vk);
                let mod_bit = modifier_bit_for_vk(vk as u32, 0, 0);
                self.phys_mods &= !mod_bit;
            }
        }
        for &(vk, bit) in &Self::MOD_VK_BITS {
            if Self::is_bit_set(&self.swallowed_vks, vk) {
                continue;
            }
            if (os_mods & bit) != 0 {
                self.phys_mods |= bit;
                Self::set_bit(&mut self.held_vks, vk);
            } else {
                self.phys_mods &= !bit;
                Self::clear_bit(&mut self.held_vks, vk);
            }
        }
        releases
    }

    pub(crate) fn has_any_swallowed(&self) -> bool {
        (self.swallowed_vks[0]
            | self.swallowed_vks[1]
            | self.swallowed_vks[2]
            | self.swallowed_vks[3])
            != 0
    }

    #[inline]
    fn is_bit_set(words: &[u64; 4], vk: usize) -> bool {
        (words[vk >> 6] & (1u64 << (vk & 63))) != 0
    }

    #[inline]
    fn set_bit(words: &mut [u64; 4], vk: usize) {
        words[vk >> 6] |= 1u64 << (vk & 63);
    }

    #[inline]
    fn clear_bit(words: &mut [u64; 4], vk: usize) -> bool {
        let mask = 1u64 << (vk & 63);
        let word = &mut words[vk >> 6];
        let was = (*word & mask) != 0;
        *word &= !mask;
        was
    }

    #[inline]
    fn is_modifier_vk(canon_vk: u32) -> bool {
        matches!(canon_vk, 0xA0..=0xA5 | 0x10..=0x12 | 0x5B | 0x5C)
    }

    #[inline]
    fn is_system_chord(canon_vk: u32, mods: u8, capture_bare_modifiers: bool) -> bool {
        let any_win = (mods & (MOD_LWIN | MOD_RWIN)) != 0;
        let any_alt = (mods & (MOD_LALT | MOD_RALT)) != 0;
        let any_ctrl = (mods & (MOD_LCTRL | MOD_RCTRL)) != 0;
        let bare_ctrl_or_shift_or_caps =
            capture_bare_modifiers && matches!(canon_vk, 0xA0..=0xA3 | 0x10 | 0x11 | 0x14);
        matches!(canon_vk, 0x5B | 0x5C | 0xA4 | 0xA5 | 0x2C | 0x70..=0x7B)
            || any_win
            || any_alt
            || bare_ctrl_or_shift_or_caps
            || (any_ctrl && !Self::is_modifier_vk(canon_vk))
    }

    #[cfg(test)]
    pub(crate) fn is_system_key_candidate(
        &self,
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        extra_info: usize,
    ) -> bool {
        let is_self_injected = is_self_injected_kuku_key(flags, extra_info);
        if is_self_injected || vk_code == 0 || vk_code >= 256 {
            return false;
        }
        let canon_vk = canonical_win_vk(vk_code, scan_code, flags);
        let vk = canon_vk as usize;
        let was_held = Self::is_bit_set(&self.held_vks, vk);
        let was_swallowed = Self::is_bit_set(&self.swallowed_vks, vk);
        if was_held && !was_swallowed {
            return false;
        }
        let mut next_mods = self.phys_mods | modifier_bit_for_vk(canon_vk, scan_code, flags);
        if (flags & LLKHF_ALTDOWN) != 0 && (next_mods & (MOD_LALT | MOD_RALT)) == 0 {
            next_mods |= MOD_LALT;
        }
        was_swallowed || Self::is_system_chord(canon_vk, next_mods, self.capture_bare_modifiers)
    }

    /// Evaluates an incoming `WH_KEYBOARD_LL` event and returns:
    /// `(should_swallow, Option<(dom_code, is_repeat, current_phys_mods)>)`.
    pub(crate) fn process_key(
        &mut self,
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        extra_info: usize,
        is_down: bool,
        stage_focused: bool,
    ) -> (bool, Option<(&'static str, bool, u8)>) {
        let is_self_injected = is_self_injected_kuku_key(flags, extra_info);
        if is_self_injected || vk_code == 0 || vk_code >= 256 {
            return (false, None);
        }

        let canon_vk = canonical_win_vk(vk_code, scan_code, flags);
        let vk = canon_vk as usize;
        let mod_bit = modifier_bit_for_vk(canon_vk, scan_code, flags);
        let was_held = Self::is_bit_set(&self.held_vks, vk);
        let was_swallowed = Self::is_bit_set(&self.swallowed_vks, vk);
        if is_down {
            Self::set_bit(&mut self.held_vks, vk);
        } else {
            Self::clear_bit(&mut self.held_vks, vk);
        }

        let next_mods = if is_down {
            self.phys_mods | mod_bit
        } else {
            self.phys_mods & !mod_bit
        };

        if !is_down {
            self.phys_mods = next_mods;
            if Self::clear_bit(&mut self.swallowed_vks, vk) {
                let emit = win32_vk_to_dom_code(canon_vk, scan_code, flags)
                    .map(|code| (code, false, self.phys_mods));
                return (true, emit);
            }
            return (false, None);
        }

        if !stage_focused {
            self.phys_mods = next_mods;
            return (false, None);
        }

        // Never start swallowing an auto-repeat of a key whose initial key-down passed through to
        // Windows (e.g. `Alt` held across `Alt+Tab` into KuKu Remote); doing so would steal the
        // matching `keyup` from Windows and permanently poison `GetAsyncKeyState(VK_LMENU)`.
        if was_held && !was_swallowed {
            self.phys_mods = next_mods;
            return (false, None);
        }

        let Some(code) = win32_vk_to_dom_code(canon_vk, scan_code, flags) else {
            self.phys_mods = next_mods;
            return (false, None);
        };

        let effective_mods =
            if (flags & LLKHF_ALTDOWN) != 0 && (next_mods & (MOD_LALT | MOD_RALT)) == 0 {
                next_mods | MOD_LALT
            } else {
                next_mods
            };
        let should_swallow = was_swallowed
            || Self::is_system_chord(canon_vk, effective_mods, self.capture_bare_modifiers);

        self.phys_mods = next_mods;
        if should_swallow {
            Self::set_bit(&mut self.swallowed_vks, vk);
            (true, Some((code, was_held, effective_mods)))
        } else {
            (false, None)
        }
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn refresh_reason_code(reason: Option<&str>) -> usize {
    match reason.map(str::trim) {
        Some(r) if r.eq_ignore_ascii_case("leak") => 4,
        Some(r) if r.eq_ignore_ascii_case("watchdog") => 3,
        Some(r) if r.eq_ignore_ascii_case("fullscreen") => 2,
        _ => 1,
    }
}

#[cfg(any(target_os = "windows", test))]
#[inline]
pub(crate) fn is_hook_liveness_stale(cb_count: u64, last_cb_ms: u64, now_ms: u64) -> bool {
    cb_count == 0 || now_ms.saturating_sub(last_cb_ms) >= 1_500
}

#[cfg(any(target_os = "windows", test))]
#[inline]
pub(crate) fn should_reconcile_swallowed_on_refresh(
    reason_code: usize,
    has_swallowed: bool,
    cb_count: u64,
    last_cb_ms: u64,
    now_ms: u64,
) -> bool {
    if !has_swallowed || matches!(reason_code, 3 | 4) {
        return true;
    }
    is_hook_liveness_stale(cb_count, last_cb_ms, now_ms)
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WinZeroDeltaLeakDetector {
    last_leak_cb_count: Option<u64>,
    consecutive_zero_delta: u32,
    warned_once: bool,
}

#[cfg(any(target_os = "windows", test))]
impl WinZeroDeltaLeakDetector {
    pub(crate) const fn new() -> Self {
        Self {
            last_leak_cb_count: None,
            consecutive_zero_delta: 0,
            warned_once: false,
        }
    }

    /// Records a rearm/leak observation and returns `true` once when `>= 2` consecutive
    /// `reason=watchdog` (`3`) or `reason=leak` (`4`) events arrive while `hook_active == true`,
    /// `fg_matches_armed == true`, and `cb_count` did not advance (`last_leak_cb_count`).
    pub(crate) fn observe(
        &mut self,
        reason_code: usize,
        hook_active: bool,
        fg_matches_armed: bool,
        cb_count: u64,
    ) -> bool {
        if !matches!(reason_code, 3 | 4) || !hook_active || !fg_matches_armed {
            return false;
        }
        match self.last_leak_cb_count {
            Some(prev) if prev == cb_count => {
                self.consecutive_zero_delta = self.consecutive_zero_delta.saturating_add(1);
            }
            _ => {
                self.last_leak_cb_count = Some(cb_count);
                self.consecutive_zero_delta = 0;
            }
        }
        if self.consecutive_zero_delta >= 2 && !self.warned_once {
            self.warned_once = true;
            return true;
        }
        false
    }
}

/// Progressive backoff for DOM-key watchdog `WH_KEYBOARD_LL` rearms when `cb_count` stays flat
/// (e.g., blocked by AV/anti-keylogger software): `2s -> 8s -> 30s -> 120s`.
#[cfg(any(target_os = "windows", test))]
pub(crate) const fn watchdog_rearm_interval_ms(streak: u32) -> u64 {
    match streak {
        0 => 2_000,
        1 => 8_000,
        2 => 30_000,
        _ => 120_000,
    }
}

/// Never arm `RegisterRawInputDevices(RIDEV_NOHOTKEYS)` while `WH_KEYBOARD_LL` is installed:
/// same-process `RIDEV_NOHOTKEYS` does not block `Alt+Tab` and can starve `WH_KEYBOARD_LL`
/// callbacks whenever the armed stage window is foreground.
#[cfg(any(target_os = "windows", test))]
pub(crate) const fn should_register_raw_input_nohotkeys(hook_installed: bool) -> bool {
    !hook_installed
}

/// Alternates between `exe_module` and `NULL` `hMod` across flat watchdog retries so transient
/// module-attributed hook blocking can self-recover.
#[cfg(any(target_os = "windows", test))]
pub(crate) const fn should_reset_watchdog_streak_on_arm(
    has_armed_hwnd: bool,
    was_already_armed: bool,
) -> bool {
    has_armed_hwnd && !was_already_armed
}

/// Only clear a watchdog zero-delta streak on window focus once foreground-scoped
/// callbacks have actually resumed since the last watchdog sample. Never wipe a
/// confirmed blocked-hook streak just because focus bounced back from Alt+Tab.
#[cfg(any(target_os = "windows", test))]
pub(crate) const fn should_reset_watchdog_streak_on_focus(
    fg_cb_count: u64,
    last_watchdog_cb_count: u64,
) -> bool {
    last_watchdog_cb_count != u64::MAX && fg_cb_count > last_watchdog_cb_count
}

#[cfg(any(target_os = "windows", test))]
pub(crate) const fn should_advance_leak_zero_delta_streak(
    reason_code: usize,
    fg_matches_armed: bool,
    prev_cb_count: u64,
    cb_count: u64,
) -> bool {
    reason_code == 4 && fg_matches_armed && (cb_count == 0 || prev_cb_count == cb_count)
}

#[cfg(any(target_os = "windows", test))]
pub(crate) const fn should_prefer_null_hmod_on_hook_retry(watchdog_zero_delta_streak: u32) -> bool {
    watchdog_zero_delta_streak >= 1 && (watchdog_zero_delta_streak % 2) == 1
}

#[cfg(target_os = "windows")]
mod imp {
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{
        AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering,
    };
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::{Condvar, Mutex, OnceLock};
    use std::time::Instant;

    use tauri::Emitter;

    use super::{
        MOD_LALT, MOD_LCTRL, MOD_LSHIFT, MOD_LWIN, MOD_RALT, MOD_RCTRL, MOD_RSHIFT, MOD_RWIN,
        NativeSystemKeyPayload, WinSystemKeyFilter,
    };
    use crate::desktop_host::platform::WINMSG;

    const WH_KEYBOARD_LL: i32 = 13;
    const HC_ACTION: i32 = 0;
    const GA_ROOT: u32 = 2;
    const GA_ROOTOWNER: u32 = 3;
    const GW_OWNER: u32 = 4;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const WM_APP_SYNC_HOOK: u32 = 0x804B;
    const WM_APP_REFRESH_HOOK: u32 = 0x804C;
    const PM_NOREMOVE: u32 = 0x0000;
    const THREAD_PRIORITY_HIGHEST: i32 = 2;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const MAX_ARMED_WINDOWS: usize = 16;
    const RIDEV_REMOVE: u32 = 0x0000_0001;
    const RIDEV_NOHOTKEYS: u32 = 0x0000_0200;
    const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
    const HID_USAGE_GENERIC_KEYBOARD: u16 = 0x06;

    type HookProc = unsafe extern "system" fn(n_code: i32, w_param: usize, l_param: isize) -> isize;

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(clippy::upper_case_acronyms)]
    struct RAWINPUTDEVICE {
        us_usage_page: u16,
        us_usage: u16,
        dw_flags: u32,
        hwnd_target: *mut c_void,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(clippy::upper_case_acronyms)]
    struct KBDLLHOOKSTRUCT {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowsHookExW(
            id_hook: i32,
            lpfn: HookProc,
            hmod: *mut c_void,
            dw_thread_id: u32,
        ) -> *mut c_void;
        fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
        fn CallNextHookEx(
            hhk: *mut c_void,
            n_code: i32,
            w_param: usize,
            l_param: isize,
        ) -> isize;
        fn GetMessageW(
            lp_msg: *mut WINMSG,
            h_wnd: *mut c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
        fn PeekMessageW(
            lp_msg: *mut WINMSG,
            h_wnd: *mut c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
            w_remove_msg: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const WINMSG) -> i32;
        fn DispatchMessageW(lp_msg: *const WINMSG) -> isize;
        fn PostThreadMessageW(
            id_thread: u32,
            msg: u32,
            w_param: usize,
            l_param: isize,
        ) -> i32;
        fn GetForegroundWindow() -> *mut c_void;
        fn GetAncestor(hwnd: *mut c_void, ga_flags: u32) -> *mut c_void;
        fn GetWindow(h_wnd: *mut c_void, u_cmd: u32) -> *mut c_void;
        fn GetParent(h_wnd: *mut c_void) -> *mut c_void;
        fn GetClassNameW(h_wnd: *mut c_void, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowThreadProcessId(h_wnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn IsIconic(hwnd: *mut c_void) -> i32;
        fn IsWindow(hwnd: *mut c_void) -> i32;
        fn GetFocus() -> *mut c_void;
        fn EnumChildWindows(
            hwnd_parent: *mut c_void,
            lp_enum_func: extern "system" fn(hwnd: *mut c_void, lparam: isize) -> i32,
            lparam: isize,
        ) -> i32;
        fn SendMessageTimeoutW(
            hwnd: *mut c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
            fu_flags: u32,
            u_timeout: u32,
            lpdw_result: *mut usize,
        ) -> isize;
        fn GetKeyState(n_virt_key: i32) -> i16;
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn DefWindowProcW(hwnd: *mut c_void, u_msg: u32, w_param: usize, l_param: isize) -> isize;
        fn RegisterRawInputDevices(
            p_raw_input_devices: *const RAWINPUTDEVICE,
            ui_num_devices: u32,
            cb_size: u32,
        ) -> i32;
        fn GetRegisteredRawInputDevices(
            p_raw_input_devices: *mut RAWINPUTDEVICE,
            pui_num_devices: *mut u32,
            cb_size: u32,
        ) -> u32;
    }

    #[link(name = "imm32")]
    unsafe extern "system" {
        fn ImmGetContext(hwnd: *mut c_void) -> *mut c_void;
        fn ImmReleaseContext(hwnd: *mut c_void, himc: *mut c_void) -> i32;
        fn ImmAssociateContext(hwnd: *mut c_void, himc: *mut c_void) -> *mut c_void;
        fn ImmAssociateContextEx(hwnd: *mut c_void, himc: *mut c_void, dw_flags: u32) -> i32;
        fn ImmNotifyIME(himc: *mut c_void, dw_action: u32, dw_index: u32, dw_value: u32) -> i32;
        fn ImmGetDefaultIMEWnd(hwnd: *mut c_void) -> *mut c_void;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadPriority(h_thread: *mut c_void, n_priority: i32) -> i32;
        fn GetCurrentThreadId() -> u32;
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *const c_void;
        fn GetLastError() -> u32;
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
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    struct HookEmitEvent {
        target_top_hwnd: isize,
        code: &'static str,
        down: bool,
        repeat: bool,
        mods: u8,
        caps_lock: bool,
        num_lock: bool,
    }

    enum HookWorkerMsg {
        Key(HookEmitEvent),
        DiagWinPassThrough {
            vk: u32,
            scan: u32,
            flags: u32,
            extra_info: usize,
            fg_hwnd: isize,
            matched_hwnd: isize,
            armed_count: usize,
            cb_count: u64,
            is_down: bool,
            since_swallowed_win_ms: i64,
        },
        DiagRearm {
            reason_code: usize,
            hook_active: bool,
            cb_count: u64,
            fg_cb_count: u64,
            last_cb_age_ms: u64,
            raw_fg: isize,
            focus_hwnd: isize,
            hmod_mode: &'static str,
            armed_count: usize,
            since_swallowed_win_ms: i64,
            downgrade_to_verbose: bool,
        },
        DiagHookInstallFailed {
            err: u32,
        },
        DiagHookActive {
            armed_windows: usize,
            hmod_mode: &'static str,
        },
        DiagHookBlockedHint {
            cb_count: u64,
            fg_cb_count: u64,
            raw_fg: isize,
            hmod_mode: &'static str,
        },
        NotifyHookStatus {
            blocked: bool,
            cb_count: u64,
            fg_cb_count: u64,
        },
        ReassertImeSuppression {
            target_top_hwnd: isize,
        },
    }

    static ARMED_COUNT: AtomicUsize = AtomicUsize::new(0);
    static CAPTURE_BARE_MODIFIERS: AtomicBool = AtomicBool::new(false);
    static LAST_ACTIVE_TOP_HWND: AtomicIsize = AtomicIsize::new(0);
    static ARMED_TOP_HWNDS: [AtomicIsize; MAX_ARMED_WINDOWS] = [
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
    ];
    static ARMED_BARE_MODIFIERS: [AtomicBool; MAX_ARMED_WINDOWS] = [
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
    ];
    static SYSMENU_SUPPRESSED_HWNDS: [AtomicIsize; MAX_ARMED_WINDOWS] = [
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
        AtomicIsize::new(0),
    ];
    static SYSMENU_SUBCLASSED_HWNDS: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
    const KUKU_STAGE_SYSMENU_SUBCLASS_ID: usize = 0x4B55_4B56;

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
        static FNS: OnceLock<Option<ComctlSubclassFns>> = OnceLock::new();
        *FNS.get_or_init(|| unsafe {
            let dll: Vec<u16> = "comctl32.dll\0".encode_utf16().collect();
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
                remove_subclass: std::mem::transmute::<*const c_void, RemoveWindowSubclassFn>(
                    p_rem,
                ),
            })
        })
    }

    fn sysmenu_subclassed_set() -> &'static Mutex<HashSet<isize>> {
        SYSMENU_SUBCLASSED_HWNDS.get_or_init(|| Mutex::new(HashSet::new()))
    }

    #[inline]
    fn is_hwnd_sysmenu_suppressed(hwnd_val: isize) -> bool {
        if hwnd_val == 0 {
            return false;
        }
        SYSMENU_SUPPRESSED_HWNDS
            .iter()
            .any(|slot| slot.load(Ordering::Acquire) == hwnd_val)
    }

    fn set_hwnd_sysmenu_suppressed_slot(hwnd_val: isize, suppressed: bool) {
        if hwnd_val == 0 {
            return;
        }
        if suppressed {
            for slot in &SYSMENU_SUPPRESSED_HWNDS {
                if slot.load(Ordering::Acquire) == hwnd_val {
                    return;
                }
            }
            for slot in &SYSMENU_SUPPRESSED_HWNDS {
                if slot
                    .compare_exchange(0, hwnd_val, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return;
                }
            }
        } else {
            for slot in &SYSMENU_SUPPRESSED_HWNDS {
                let _ = slot.compare_exchange(hwnd_val, 0, Ordering::AcqRel, Ordering::Acquire);
            }
        }
    }

    unsafe extern "system" fn win_stage_sysmenu_subclass_proc(
        hwnd: *mut c_void,
        u_msg: u32,
        w_param: usize,
        l_param: isize,
        u_id_subclass: usize,
        _dw_ref_data: usize,
    ) -> isize {
        let hwnd_key = hwnd as isize;
        if super::should_suppress_win_syscommand(
            u_msg,
            w_param,
            is_hwnd_sysmenu_suppressed(hwnd_key),
        ) {
            return 0;
        }
        if u_msg == super::WM_NCDESTROY_MSG {
            set_hwnd_sysmenu_suppressed_slot(hwnd_key, false);
            if let Ok(mut set) = sysmenu_subclassed_set().lock() {
                set.remove(&hwnd_key);
            }
            if let Some(fns) = comctl_subclass_fns() {
                unsafe {
                    let _ =
                        (fns.remove_subclass)(hwnd, win_stage_sysmenu_subclass_proc, u_id_subclass);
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

    fn set_window_sysmenu_suppressed(window: &tauri::WebviewWindow, suppressed: bool) {
        if cfg!(test) {
            return;
        }
        let Some(top_hwnd) = resolve_top_hwnd(window) else {
            return;
        };
        set_hwnd_sysmenu_suppressed_slot(top_hwnd, suppressed);
        if !suppressed {
            return;
        }
        let already_installed = sysmenu_subclassed_set()
            .lock()
            .map(|set| set.contains(&top_hwnd))
            .unwrap_or(true);
        if already_installed {
            return;
        }
        let _ = window.run_on_main_thread(move || {
            let hwnd = top_hwnd as *mut c_void;
            if hwnd.is_null() || unsafe { IsWindow(hwnd) == 0 } {
                return;
            }
            let wnd_tid = unsafe { GetWindowThreadProcessId(hwnd, ptr::null_mut()) };
            let cur_tid = unsafe { GetCurrentThreadId() };
            if wnd_tid == 0 || wnd_tid != cur_tid {
                return;
            }
            let Some(fns) = comctl_subclass_fns() else {
                return;
            };
            let inserted = sysmenu_subclassed_set()
                .lock()
                .map(|mut set| set.insert(top_hwnd))
                .unwrap_or(false);
            if !inserted {
                return;
            }
            let installed = unsafe {
                (fns.set_subclass)(
                    hwnd,
                    win_stage_sysmenu_subclass_proc,
                    KUKU_STAGE_SYSMENU_SUBCLASS_ID,
                    0,
                ) != 0
            };
            if !installed && let Ok(mut set) = sysmenu_subclassed_set().lock() {
                set.remove(&top_hwnd);
            }
        });
    }

    static ARMED_WINDOWS: OnceLock<Mutex<HashMap<String, (isize, tauri::WebviewWindow)>>> =
        OnceLock::new();
    static ARMED_BARE_FLAGS: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    /// Retains `(window_label -> (top_hwnd, window))` until `clear_window_capture` so synthetic
    /// key-up releases drained when disarming the hook still reach the webview reliably.
    static RELEASE_FALLBACK_WINDOWS: OnceLock<
        Mutex<HashMap<String, (isize, tauri::WebviewWindow)>>,
    > = OnceLock::new();

    #[derive(Default)]
    struct SuppressedWindowImeState {
        /// Same-process HWNDs (`hwnd -> original_himc`) detached via `ImmAssociateContext(h, NULL)`.
        own_hwnds: HashMap<isize, isize>,
        /// Cross-process WebView2 IME windows (`ime_wnd -> was_open_before_suppress`) closed via
        /// `WM_IME_CONTROL(IMC_SETOPENSTATUS, 0)`.
        remote_ime_wnds: HashMap<isize, bool>,
    }

    static DESIRED_IME_SUPPRESS: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    static SUPPRESSED_IME_STATE: OnceLock<Mutex<HashMap<String, SuppressedWindowImeState>>> =
        OnceLock::new();
    static IME_REASSERT_PENDING: AtomicBool = AtomicBool::new(false);

    fn desired_ime_suppress_map() -> &'static Mutex<HashMap<String, bool>> {
        DESIRED_IME_SUPPRESS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn suppressed_ime_state_map() -> &'static Mutex<HashMap<String, SuppressedWindowImeState>> {
        SUPPRESSED_IME_STATE.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn set_desired_ime_suppress(label: &str, suppress: bool) {
        if let Ok(mut map) = desired_ime_suppress_map().lock() {
            if suppress {
                map.insert(label.to_owned(), true);
            } else {
                map.remove(label);
            }
        }
    }

    fn is_desired_ime_suppress(label: &str) -> bool {
        desired_ime_suppress_map()
            .lock()
            .map(|map| map.get(label).copied().unwrap_or(false))
            .unwrap_or(false)
    }

    extern "system" fn collect_child_hwnd_proc(hwnd: *mut c_void, lparam: isize) -> i32 {
        if !hwnd.is_null() && lparam != 0 {
            let out = unsafe { &mut *(lparam as *mut Vec<*mut c_void>) };
            out.push(hwnd);
        }
        1
    }

    fn push_unique_hwnd(list: &mut Vec<*mut c_void>, hwnd: *mut c_void) {
        if !hwnd.is_null() && !list.contains(&hwnd) {
            list.push(hwnd);
        }
    }

    unsafe fn collect_ime_target_hwnds(
        window: &tauri::WebviewWindow,
    ) -> Vec<*mut c_void> {
        let mut out = Vec::with_capacity(16);
        let raw_hwnd = window
            .hwnd()
            .ok()
            .map(|h| h.0)
            .unwrap_or(ptr::null_mut());
        let top_hwnd = resolve_top_hwnd(window)
            .map(|v| v as *mut c_void)
            .unwrap_or(raw_hwnd);
        push_unique_hwnd(&mut out, top_hwnd);
        push_unique_hwnd(&mut out, raw_hwnd);
        if !top_hwnd.is_null() {
            unsafe {
                let _ = EnumChildWindows(
                    top_hwnd,
                    collect_child_hwnd_proc,
                    (&mut out as *mut Vec<*mut c_void>) as isize,
                );
            }
        }
        if !raw_hwnd.is_null() && raw_hwnd != top_hwnd {
            unsafe {
                let _ = EnumChildWindows(
                    raw_hwnd,
                    collect_child_hwnd_proc,
                    (&mut out as *mut Vec<*mut c_void>) as isize,
                );
            }
        }
        let focus = unsafe { GetFocus() };
        if !focus.is_null() {
            let root = unsafe { GetAncestor(focus, GA_ROOT) };
            if focus == top_hwnd
                || focus == raw_hwnd
                || (!top_hwnd.is_null() && root == top_hwnd)
                || (!raw_hwnd.is_null() && root == raw_hwnd)
            {
                push_unique_hwnd(&mut out, focus);
            }
        }
        out
    }

    fn sync_window_ime_on_ui_thread(window: &tauri::WebviewWindow, label: &str) {
        const NI_COMPOSITIONSTR: u32 = 0x0015;
        const CPS_CANCEL: u32 = 0x0004;
        const IACE_DEFAULT: u32 = 0x0010;
        const WM_IME_CONTROL: u32 = 0x0283;
        const IMC_GETOPENSTATUS: usize = 0x0005;
        const IMC_SETOPENSTATUS: usize = 0x0006;
        const SMTO_ABORTIFHUNG: u32 = 0x0002;

        let suppress = is_desired_ime_suppress(label);
        if !suppress {
            let drained = suppressed_ime_state_map()
                .lock()
                .ok()
                .and_then(|mut map| map.remove(label));
            if let Some(state) = drained {
                unsafe {
                    for (hwnd_val, orig_himc_val) in state.own_hwnds {
                        let hwnd = hwnd_val as *mut c_void;
                        if hwnd.is_null() || IsWindow(hwnd) == 0 {
                            continue;
                        }
                        if orig_himc_val != 0
                            && ImmAssociateContextEx(hwnd, orig_himc_val as *mut c_void, 0) == 0
                        {
                            let _ = ImmAssociateContextEx(hwnd, ptr::null_mut(), IACE_DEFAULT);
                        }
                    }
                    for (ime_wnd_val, was_open) in state.remote_ime_wnds {
                        if !was_open {
                            continue;
                        }
                        let ime_wnd = ime_wnd_val as *mut c_void;
                        if !ime_wnd.is_null() && IsWindow(ime_wnd) != 0 {
                            let mut dummy: usize = 0;
                            let _ = SendMessageTimeoutW(
                                ime_wnd,
                                WM_IME_CONTROL,
                                IMC_SETOPENSTATUS,
                                1,
                                SMTO_ABORTIFHUNG,
                                30,
                                &mut dummy,
                            );
                        }
                    }
                }
            }
            return;
        }

        let hwnds = unsafe { collect_ime_target_hwnds(window) };
        if hwnds.is_empty() {
            return;
        }
        let self_pid = std::process::id();
        let Ok(mut all_states) = suppressed_ime_state_map().lock() else {
            return;
        };
        let state = all_states.entry(label.to_owned()).or_default();

        unsafe {
            for hwnd in hwnds {
                if IsWindow(hwnd) == 0 {
                    continue;
                }
                let mut pid: u32 = 0;
                let _ = GetWindowThreadProcessId(hwnd, &mut pid);
                if pid == self_pid {
                    let cur = ImmGetContext(hwnd);
                    if !cur.is_null() {
                        let _ = ImmNotifyIME(cur, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
                        let _ = ImmReleaseContext(hwnd, cur);
                    }
                    let hwnd_val = hwnd as isize;
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        state.own_hwnds.entry(hwnd_val)
                    {
                        let prev = ImmAssociateContext(hwnd, ptr::null_mut());
                        e.insert(prev as isize);
                    } else if !cur.is_null() {
                        let _ = ImmAssociateContext(hwnd, ptr::null_mut());
                    }
                } else if pid != 0 {
                    let ime_wnd = ImmGetDefaultIMEWnd(hwnd);
                    if !ime_wnd.is_null() && IsWindow(ime_wnd) != 0 {
                        let mut is_open: usize = 0;
                        let queried = SendMessageTimeoutW(
                            ime_wnd,
                            WM_IME_CONTROL,
                            IMC_GETOPENSTATUS,
                            0,
                            SMTO_ABORTIFHUNG,
                            30,
                            &mut is_open,
                        ) != 0;
                        if queried {
                            state
                                .remote_ime_wnds
                                .entry(ime_wnd as isize)
                                .or_insert(is_open != 0);
                            if is_open != 0 {
                                let mut dummy: usize = 0;
                                let _ = SendMessageTimeoutW(
                                    ime_wnd,
                                    WM_IME_CONTROL,
                                    IMC_SETOPENSTATUS,
                                    0,
                                    SMTO_ABORTIFHUNG,
                                    30,
                                    &mut dummy,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn schedule_window_ime_sync(window: tauri::WebviewWindow) {
        let label = window.label().to_owned();
        let win_for_ui = window.clone();
        let _ = window.run_on_main_thread(move || {
            sync_window_ime_on_ui_thread(&win_for_ui, &label);
        });
    }
    static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static LAST_HOOK_INSTALL_MS: AtomicU64 = AtomicU64::new(0);
    static HOOK_CALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);
    static LAST_CALLBACK_MS: AtomicU64 = AtomicU64::new(0);
    static HOOK_FG_CALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);
    static LAST_FG_CALLBACK_MS: AtomicU64 = AtomicU64::new(0);
    static HOOK_BLOCKED_REPORTED: AtomicBool = AtomicBool::new(false);
    static LAST_SWALLOWED_WIN_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_WIN_PASS_DIAG_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_WIN_ORPHAN_UP_DIAG_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_ALT_TAB_PASS_DIAG_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_REARM_DIAG_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_WATCHDOG_REARM_MS: AtomicU64 = AtomicU64::new(0);
    static WATCHDOG_ZERO_DELTA_STREAK: AtomicU32 = AtomicU32::new(0);
    static LAST_WATCHDOG_CB_COUNT: AtomicU64 = AtomicU64::new(u64::MAX);
    static HOOK_INSTALLED_LOGGED_ONCE: AtomicBool = AtomicBool::new(false);
    static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
    static LAST_HOOK_HMOD_MODE: AtomicU8 = AtomicU8::new(0);
    static DESIRED_NOHOTKEYS_HWND: AtomicIsize = AtomicIsize::new(0);
    static REGISTERED_NOHOTKEYS_HWND: AtomicIsize = AtomicIsize::new(0);
    static EMIT_TX: OnceLock<SyncSender<HookWorkerMsg>> = OnceLock::new();

    #[inline]
    fn hook_hmod_mode_str() -> &'static str {
        match LAST_HOOK_HMOD_MODE.load(Ordering::Acquire) {
            1 => "exe_module",
            2 => "null_fallback",
            _ => "none",
        }
    }

    fn is_keyboard_raw_input_registered() -> bool {
        let cb_size = std::mem::size_of::<RAWINPUTDEVICE>() as u32;
        let mut count: u32 = 0;
        unsafe {
            let _ = GetRegisteredRawInputDevices(ptr::null_mut(), &mut count, cb_size);
            if count == 0 || count > 256 {
                return false;
            }
            let mut devs = vec![
                RAWINPUTDEVICE {
                    us_usage_page: 0,
                    us_usage: 0,
                    dw_flags: 0,
                    hwnd_target: ptr::null_mut(),
                };
                count as usize
            ];
            let n = GetRegisteredRawInputDevices(devs.as_mut_ptr(), &mut count, cb_size);
            if n == u32::MAX {
                return false;
            }
            let len = (n as usize).min(devs.len());
            devs[..len].iter().any(|d| {
                d.us_usage_page == HID_USAGE_PAGE_GENERIC
                    && d.us_usage == HID_USAGE_GENERIC_KEYBOARD
            })
        }
    }

    fn apply_desired_raw_input_nohotkeys() {
        let want = DESIRED_NOHOTKEYS_HWND.load(Ordering::Acquire);
        let cur = REGISTERED_NOHOTKEYS_HWND.load(Ordering::Acquire);
        if want == 0 {
            if cur == 0 && !is_keyboard_raw_input_registered() {
                return;
            }
            unsafe {
                let dev = RAWINPUTDEVICE {
                    us_usage_page: HID_USAGE_PAGE_GENERIC,
                    us_usage: HID_USAGE_GENERIC_KEYBOARD,
                    dw_flags: RIDEV_REMOVE,
                    hwnd_target: ptr::null_mut(),
                };
                if RegisterRawInputDevices(
                    &dev,
                    1,
                    std::mem::size_of::<RAWINPUTDEVICE>() as u32,
                ) == 0
                {
                    let err = GetLastError();
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "input.keyhook",
                        &format!("RegisterRawInputDevices(RIDEV_REMOVE) failed err={err}"),
                    );
                }
                REGISTERED_NOHOTKEYS_HWND.store(0, Ordering::Release);
            }
            return;
        }
        if want == cur {
            return;
        }
        unsafe {
            let dev = RAWINPUTDEVICE {
                us_usage_page: HID_USAGE_PAGE_GENERIC,
                us_usage: HID_USAGE_GENERIC_KEYBOARD,
                dw_flags: RIDEV_NOHOTKEYS,
                hwnd_target: want as *mut c_void,
            };
            if RegisterRawInputDevices(
                &dev,
                1,
                std::mem::size_of::<RAWINPUTDEVICE>() as u32,
            ) != 0
            {
                REGISTERED_NOHOTKEYS_HWND.store(want, Ordering::Release);
            } else {
                let err = GetLastError();
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "input.keyhook",
                    &format!(
                        "RegisterRawInputDevices(RIDEV_NOHOTKEYS) failed hwnd=0x{:x} err={err}",
                        want as usize
                    ),
                );
            }
        }
    }

    fn schedule_raw_input_nohotkeys_sync(window: &tauri::WebviewWindow) {
        let _ = window.run_on_main_thread(move || {
            apply_desired_raw_input_nohotkeys();
        });
    }

    fn query_hwnd_class_and_pid(hwnd_val: isize) -> (String, u32) {
        if hwnd_val == 0 {
            return (String::from("<null>"), 0);
        }
        let hwnd = hwnd_val as *mut c_void;
        let mut buf = [0u16; 128];
        let mut pid: u32 = 0;
        let cls = unsafe {
            let _ = GetWindowThreadProcessId(hwnd, &mut pid);
            let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len > 0 {
                String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
            } else {
                String::from("<unknown>")
            }
        };
        (cls, pid)
    }

    fn query_pid_image_basename(pid: u32) -> String {
        if pid == 0 {
            return String::from("<none>");
        }
        unsafe {
            let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if hproc.is_null() {
                let err = GetLastError();
                return if err == 5 {
                    String::from("<denied>")
                } else {
                    String::from("<unknown>")
                };
            }
            let mut buf = [0u16; 512];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut size);
            let _ = CloseHandle(hproc);
            if ok != 0 && size > 0 {
                let full = String::from_utf16_lossy(&buf[..(size as usize).min(buf.len())]);
                let base = full.rsplit(['\\', '/']).next().unwrap_or(&full);
                if !base.is_empty() {
                    return base.to_owned();
                }
            }
            String::from("<unknown>")
        }
    }

    fn compute_since_swallowed_win_ms(now_ms: u64) -> i64 {
        let last = LAST_SWALLOWED_WIN_MS.load(Ordering::Relaxed);
        if last == 0 {
            return -1;
        }
        let delta = now_ms.max(1).saturating_sub(last);
        if delta <= 5_000 {
            delta as i64
        } else {
            -1
        }
    }

    fn format_armed_hwnds_hex() -> String {
        let mut out = String::new();
        for slot in &ARMED_TOP_HWNDS {
            let v = slot.load(Ordering::Acquire);
            if v != 0 {
                if !out.is_empty() {
                    out.push(',');
                }
                use std::fmt::Write as _;
                let _ = write!(out, "0x{:x}", v as usize);
            }
        }
        if out.is_empty() {
            String::from("none")
        } else {
            out
        }
    }

    fn try_claim_diag_window(slot: &AtomicU64, now_ms: u64, min_interval_ms: u64) -> bool {
        let prev = slot.load(Ordering::Relaxed);
        if prev != 0 && now_ms.saturating_sub(prev) < min_interval_ms {
            return false;
        }
        slot.compare_exchange(prev, now_ms.max(1), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }

    fn monotonic_ms() -> u64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_millis() as u64
    }

    // Accessed exclusively on the single `"kuku-win-kbd-hook"` thread (zero cross-thread contention).
    static mut THREAD_LOCAL_FILTER: WinSystemKeyFilter = WinSystemKeyFilter::new();

    fn armed_windows_map() -> &'static Mutex<HashMap<String, (isize, tauri::WebviewWindow)>> {
        ARMED_WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn armed_bare_flags_map() -> &'static Mutex<HashMap<String, bool>> {
        ARMED_BARE_FLAGS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    #[inline]
    fn capture_bare_modifiers_for_hwnd(hwnd: isize) -> bool {
        for (idx, slot) in ARMED_TOP_HWNDS.iter().enumerate() {
            if slot.load(Ordering::Acquire) == hwnd {
                return ARMED_BARE_MODIFIERS[idx].load(Ordering::Acquire);
            }
        }
        CAPTURE_BARE_MODIFIERS.load(Ordering::Acquire)
    }

    fn release_fallback_windows_map()
    -> &'static Mutex<HashMap<String, (isize, tauri::WebviewWindow)>> {
        RELEASE_FALLBACK_WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn resolve_top_hwnd(window: &tauri::WebviewWindow) -> Option<isize> {
        let raw = window.hwnd().ok()?.0;
        if raw.is_null() {
            return None;
        }
        let root = unsafe { GetAncestor(raw, GA_ROOT) };
        let top = if !root.is_null() {
            root
        } else {
            let owner_root = unsafe { GetAncestor(raw, GA_ROOTOWNER) };
            if !owner_root.is_null() {
                owner_root
            } else {
                raw
            }
        };
        Some(top as isize)
    }

    #[inline]
    fn find_non_iconic_armed_slot(candidate: *mut c_void) -> Option<isize> {
        if candidate.is_null() {
            return None;
        }
        let val = candidate as isize;
        for slot in &ARMED_TOP_HWNDS {
            let cur = slot.load(Ordering::Acquire);
            if cur != 0 && cur == val {
                if unsafe { IsIconic(cur as *mut c_void) } == 0 {
                    return Some(cur);
                }
                return None;
            }
        }
        None
    }

    #[inline]
    fn match_armed_hwnd_chain(hwnd: *mut c_void) -> Option<isize> {
        if hwnd.is_null() {
            return None;
        }
        if let Some(m) = find_non_iconic_armed_slot(hwnd) {
            return Some(m);
        }
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if !root.is_null()
            && root != hwnd
            && let Some(m) = find_non_iconic_armed_slot(root)
        {
            return Some(m);
        }
        let root_owner = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
        if !root_owner.is_null()
            && root_owner != hwnd
            && root_owner != root
            && let Some(m) = find_non_iconic_armed_slot(root_owner)
        {
            return Some(m);
        }
        // Walk up to 8 parent/owner hops so WebView2 child HWNDs, IME overlays, or nested
        // owned popups (including under `--disable-direct-composition`) resolve reliably.
        let mut cur = hwnd;
        for _ in 0..8 {
            let parent = unsafe { GetParent(cur) };
            let next = if !parent.is_null() && parent != cur {
                parent
            } else {
                unsafe { GetWindow(cur, GW_OWNER) }
            };
            if next.is_null() || next == cur {
                break;
            }
            if let Some(m) = find_non_iconic_armed_slot(next) {
                return Some(m);
            }
            cur = next;
        }
        None
    }

    fn match_process_owned_fallback(hwnd: *mut c_void) -> Option<isize> {
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == 0 || pid != std::process::id() {
            return None;
        }
        let last = LAST_ACTIVE_TOP_HWND.load(Ordering::Acquire);
        if last != 0
            && let Some(m) = find_non_iconic_armed_slot(last as *mut c_void)
        {
            return Some(m);
        }
        for slot in &ARMED_TOP_HWNDS {
            let cur = slot.load(Ordering::Acquire);
            if cur != 0
                && let Some(m) = find_non_iconic_armed_slot(cur as *mut c_void)
            {
                return Some(m);
            }
        }
        None
    }

    fn active_armed_foreground_hwnd() -> Option<isize> {
        if ARMED_COUNT.load(Ordering::Acquire) == 0 {
            return None;
        }
        unsafe {
            let fg = GetForegroundWindow();
            let mut matched = if !fg.is_null() {
                match_armed_hwnd_chain(fg)
            } else {
                None
            };

            if matched.is_none() {
                let (hwnd_active, hwnd_focus) =
                    crate::desktop_host::platform::query_gui_thread_active_and_focus_hwnds(0);
                if !hwnd_active.is_null() || !hwnd_focus.is_null() {
                    matched = match_armed_hwnd_chain(hwnd_focus)
                        .or_else(|| match_armed_hwnd_chain(hwnd_active));
                    if matched.is_none() && fg.is_null() {
                        matched = match_process_owned_fallback(hwnd_focus)
                            .or_else(|| match_process_owned_fallback(hwnd_active));
                    }
                }
            }

            // When `GetForegroundWindow()` is transiently `NULL` (e.g. fullscreen style rebuild),
            // `GetGUIThreadInfo(0, ...)` has no foreground thread to query; probe each non-iconic
            // armed window's own UI thread directly so focus never leaks during style mutations.
            if matched.is_none() && fg.is_null() {
                for slot in &ARMED_TOP_HWNDS {
                    let cur = slot.load(Ordering::Acquire);
                    if cur == 0 {
                        continue;
                    }
                    let slot_ptr = cur as *mut c_void;
                    if IsIconic(slot_ptr) != 0 {
                        continue;
                    }
                    let tid = GetWindowThreadProcessId(slot_ptr, ptr::null_mut());
                    if tid == 0 {
                        continue;
                    }
                    let (hwnd_active, hwnd_focus) =
                        crate::desktop_host::platform::query_gui_thread_active_and_focus_hwnds(tid);
                    if !hwnd_focus.is_null() || !hwnd_active.is_null() {
                        matched = match_armed_hwnd_chain(hwnd_focus)
                            .or_else(|| match_armed_hwnd_chain(hwnd_active))
                            .or_else(|| match_process_owned_fallback(hwnd_focus))
                            .or_else(|| match_process_owned_fallback(hwnd_active));
                        if matched.is_some() {
                            break;
                        }
                    }
                }
            }

            let top_val = matched?;
            LAST_ACTIVE_TOP_HWND.store(top_val, Ordering::Release);
            Some(top_val)
        }
    }

    fn query_async_os_modifiers() -> u8 {
        unsafe {
            let mut m = 0u8;
            if (GetAsyncKeyState(0xA2) as u16 & 0x8000) != 0 {
                m |= MOD_LCTRL;
            }
            if (GetAsyncKeyState(0xA3) as u16 & 0x8000) != 0 {
                m |= MOD_RCTRL;
            }
            if (GetAsyncKeyState(0xA0) as u16 & 0x8000) != 0 {
                m |= MOD_LSHIFT;
            }
            if (GetAsyncKeyState(0xA1) as u16 & 0x8000) != 0 {
                m |= MOD_RSHIFT;
            }
            if (GetAsyncKeyState(0xA4) as u16 & 0x8000) != 0 {
                m |= MOD_LALT;
            }
            if (GetAsyncKeyState(0xA5) as u16 & 0x8000) != 0 {
                m |= MOD_RALT;
            }
            if (GetAsyncKeyState(0x5B) as u16 & 0x8000) != 0 {
                m |= MOD_LWIN;
            }
            if (GetAsyncKeyState(0x5C) as u16 & 0x8000) != 0 {
                m |= MOD_RWIN;
            }
            m
        }
    }

    fn sync_unswallowed_os_modifiers(filter: &mut WinSystemKeyFilter) {
        let os_mods = query_async_os_modifiers();
        filter.reconcile_os_modifiers(os_mods);
        filter.reconcile_unswallowed_held_keys(|vk| unsafe {
            (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0
        });
    }

    fn emit_key_releases(releases: Vec<(&'static str, u8)>) {
        if releases.is_empty() {
            return;
        }
        let target_hwnd = LAST_ACTIVE_TOP_HWND.load(Ordering::Acquire);
        if target_hwnd == 0 {
            return;
        }
        let Some(tx) = EMIT_TX.get() else {
            return;
        };
        let caps_lock = unsafe { (GetKeyState(0x14) & 1) != 0 };
        let num_lock = unsafe { (GetKeyState(0x90) & 1) != 0 };
        for (code, mods) in releases {
            let _ = tx.try_send(HookWorkerMsg::Key(HookEmitEvent {
                target_top_hwnd: target_hwnd,
                code,
                down: false,
                repeat: false,
                mods,
                caps_lock,
                num_lock,
            }));
        }
    }

    fn emit_drained_swallowed_releases(filter: &mut WinSystemKeyFilter) {
        emit_key_releases(filter.drain_swallowed_releases());
    }

    unsafe extern "system" fn low_level_keyboard_proc(
        n_code: i32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        if n_code != HC_ACTION || l_param == 0 {
            return unsafe { CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param) };
        }
        let cb_count = HOOK_CALLBACK_COUNT
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let now_ms = monotonic_ms();
        LAST_CALLBACK_MS.store(now_ms, Ordering::Relaxed);
        if ARMED_COUNT.load(Ordering::Acquire) > 0 {
            let raw_fg = unsafe { GetForegroundWindow() };
            if !raw_fg.is_null() && match_armed_hwnd_chain(raw_fg).is_some() {
                let fg_cb_count = HOOK_FG_CALLBACK_COUNT
                    .fetch_add(1, Ordering::Relaxed)
                    .saturating_add(1);
                LAST_FG_CALLBACK_MS.store(now_ms, Ordering::Relaxed);
                if WATCHDOG_ZERO_DELTA_STREAK.load(Ordering::Relaxed) != 0 {
                    WATCHDOG_ZERO_DELTA_STREAK.store(0, Ordering::Release);
                    LAST_WATCHDOG_CB_COUNT.store(u64::MAX, Ordering::Release);
                }
                if HOOK_BLOCKED_REPORTED.load(Ordering::Acquire)
                    && HOOK_BLOCKED_REPORTED.swap(false, Ordering::AcqRel)
                    && let Some(tx) = EMIT_TX.get()
                {
                    let _ = tx.try_send(HookWorkerMsg::NotifyHookStatus {
                        blocked: false,
                        cb_count,
                        fg_cb_count,
                    });
                }
            }
        }
        let is_down = match w_param {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return unsafe { CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param) },
        };

        let kb = unsafe { *(l_param as *const KBDLLHOOKSTRUCT) };
        let canon_vk = super::canonical_win_vk(kb.vk_code, kb.scan_code, kb.flags);
        let is_self_injected = super::is_self_injected_kuku_key(kb.flags, kb.dw_extra_info);
        let fg_hwnd = active_armed_foreground_hwnd();
        if fg_hwnd.is_some() && (kb.flags & crate::system_key_hook::LLKHF_INJECTED) == 0 {
            let os_mods = query_async_os_modifiers();
            let boss_mods = u8::from((os_mods & (MOD_LCTRL | MOD_RCTRL)) != 0)
                | (u8::from((os_mods & (MOD_LALT | MOD_RALT)) != 0) << 1)
                | (u8::from((os_mods & (MOD_LSHIFT | MOD_RSHIFT)) != 0) << 2)
                | (u8::from((os_mods & (MOD_LWIN | MOD_RWIN)) != 0) << 3);
            if crate::boss_key::check_win_vk_boss_key(canon_vk, boss_mods, is_down)
                || crate::boss_key::check_win_vk_boss_key(kb.vk_code, boss_mods, is_down)
            {
                return 1;
            }
        }

        let bare_mods = fg_hwnd.is_some_and(capture_bare_modifiers_for_hwnd);
        let (swallow, emit_opt) = unsafe {
            let filter = &mut *ptr::addr_of_mut!(THREAD_LOCAL_FILTER);
            filter.set_capture_bare_modifiers(bare_mods);
            if fg_hwnd.is_some() {
                sync_unswallowed_os_modifiers(filter);
            }
            // Windows strictly isolates `WH_KEYBOARD_LL` per desktop (`WinSta0\Default` vs
            // `WinSta0\Winlogon`), so a hook installed on the default desktop is never invoked
            // on UAC/Lock-Screen secure desktops. Avoid calling `OpenInputDesktop` on the hot
            // path, which can silently fail closed under EDR/AV desktop-ACL hooks or burn
            // `LowLevelHooksTimeout` budget.
            let effective_focused = fg_hwnd.is_some();
            filter.process_key(
                kb.vk_code,
                kb.scan_code,
                kb.flags,
                kb.dw_extra_info,
                is_down,
                effective_focused,
            )
        };

        if swallow && is_down && matches!(canon_vk, 0x5B | 0x5C) {
            LAST_SWALLOWED_WIN_MS.store(now_ms.max(1), Ordering::Relaxed);
        }

        if let Some((code, repeat, mods)) = emit_opt {
            let target_hwnd = fg_hwnd.unwrap_or_else(|| LAST_ACTIVE_TOP_HWND.load(Ordering::Acquire));
            if target_hwnd != 0
                && let Some(tx) = EMIT_TX.get()
            {
                let caps_lock = unsafe { (GetKeyState(0x14) & 1) != 0 };
                let num_lock = unsafe { (GetKeyState(0x90) & 1) != 0 };
                let _ = tx.try_send(HookWorkerMsg::Key(HookEmitEvent {
                    target_top_hwnd: target_hwnd,
                    code,
                    down: is_down,
                    repeat,
                    mods,
                    caps_lock,
                    num_lock,
                }));
            }
        } else if !swallow && !is_self_injected {
            let armed_count = ARMED_COUNT.load(Ordering::Acquire);
            if armed_count > 0 && matches!(canon_vk, 0x5B | 0x5C) {
                let is_orphan_up = !is_down && fg_hwnd.is_none();
                if is_down || is_orphan_up {
                    let diag_slot = if is_down {
                        &LAST_WIN_PASS_DIAG_MS
                    } else {
                        &LAST_WIN_ORPHAN_UP_DIAG_MS
                    };
                    if try_claim_diag_window(diag_slot, now_ms, 2_000)
                        && let Some(tx) = EMIT_TX.get()
                    {
                        let raw_fg = unsafe { GetForegroundWindow() } as isize;
                        let since_swallowed_win_ms = compute_since_swallowed_win_ms(now_ms);
                        let _ = tx.try_send(HookWorkerMsg::DiagWinPassThrough {
                            vk: kb.vk_code,
                            scan: kb.scan_code,
                            flags: kb.flags,
                            extra_info: kb.dw_extra_info,
                            fg_hwnd: raw_fg,
                            matched_hwnd: fg_hwnd.unwrap_or(0),
                            armed_count,
                            cb_count,
                            is_down,
                            since_swallowed_win_ms,
                        });
                    }
                }
            } else if armed_count > 0
                && is_down
                && canon_vk == 0x09
                && ((kb.flags & super::LLKHF_ALTDOWN) != 0
                    || (query_async_os_modifiers() & (MOD_LALT | MOD_RALT)) != 0)
                && try_claim_diag_window(&LAST_ALT_TAB_PASS_DIAG_MS, now_ms, 2_000)
                && let Some(tx) = EMIT_TX.get()
            {
                let raw_fg = unsafe { GetForegroundWindow() } as isize;
                let since_swallowed_win_ms = compute_since_swallowed_win_ms(now_ms);
                let _ = tx.try_send(HookWorkerMsg::DiagWinPassThrough {
                    vk: kb.vk_code,
                    scan: kb.scan_code,
                    flags: kb.flags,
                    extra_info: kb.dw_extra_info,
                    fg_hwnd: raw_fg,
                    matched_hwnd: fg_hwnd.unwrap_or(0),
                    armed_count,
                    cb_count,
                    is_down,
                    since_swallowed_win_ms,
                });
            }
        }
        if !is_down
            && matches!(canon_vk, 0xA0 | 0xA1 | 0x14 | 0x15 | 0x19)
            && let Some(target_hwnd) = fg_hwnd
            && let Some(tx) = EMIT_TX.get()
        {
            let _ = tx.try_send(HookWorkerMsg::ReassertImeSuppression {
                target_top_hwnd: target_hwnd,
            });
        }

        if swallow {
            1
        } else {
            unsafe { CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param) }
        }
    }

    fn emit_hook_status_event(blocked: bool, cb_count: u64, fg_cb_count: u64) {
        let is_elevated = crate::desktop_host::is_process_elevated();
        let payload = serde_json::json!({
            "blocked": blocked,
            "isElevated": is_elevated,
            "cbCount": cb_count,
            "fgCbCount": fg_cb_count,
        });
        let windows: Vec<tauri::WebviewWindow> = armed_windows_map()
            .lock()
            .map(|map| map.values().map(|(_, w)| w.clone()).collect())
            .unwrap_or_default();
        for win in windows {
            let label = win.label().to_owned();
            let _ = win.emit_to(
                tauri::EventTarget::webview_window(&label),
                "native-system-key-hook-status",
                payload.clone(),
            );
        }
    }

    fn ensure_hook_workers_started() -> u32 {
        let existing_tid = HOOK_THREAD_ID.load(Ordering::Acquire);
        if existing_tid != 0 {
            return existing_tid;
        }

        let _ = EMIT_TX.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<HookWorkerMsg>(256);
            let _ = std::thread::Builder::new()
                .name("kuku-win-kbd-emit".into())
                .spawn(move || {
                    while let Ok(msg) = rx.recv() {
                        match msg {
                            HookWorkerMsg::Key(ev) => {
                                let mut win_opt = armed_windows_map().lock().ok().and_then(|map| {
                                    map.values()
                                        .find(|(hwnd, _)| *hwnd == ev.target_top_hwnd)
                                        .map(|(_, w)| w.clone())
                                });
                                if win_opt.is_none() && !ev.down {
                                    win_opt =
                                        release_fallback_windows_map().lock().ok().and_then(|map| {
                                            map.values()
                                                .find(|(hwnd, _)| *hwnd == ev.target_top_hwnd)
                                                .map(|(_, w)| w.clone())
                                        });
                                }
                                if let Some(win) = win_opt {
                                    let label = win.label().to_owned();
                                    let payload = NativeSystemKeyPayload {
                                        window_label: label.clone(),
                                        code: ev.code,
                                        down: ev.down,
                                        repeat: ev.repeat,
                                        ctrl: (ev.mods & (MOD_LCTRL | MOD_RCTRL)) != 0,
                                        shift: (ev.mods & (MOD_LSHIFT | MOD_RSHIFT)) != 0,
                                        alt: (ev.mods & (MOD_LALT | MOD_RALT)) != 0,
                                        meta: (ev.mods & (MOD_LWIN | MOD_RWIN)) != 0,
                                        caps_lock: ev.caps_lock,
                                        num_lock: ev.num_lock,
                                    };
                                    let _ = win.emit_to(
                                        tauri::EventTarget::webview_window(&label),
                                        "native-system-key-event",
                                        payload,
                                    );
                                }
                            }
                            HookWorkerMsg::DiagWinPassThrough {
                                vk,
                                scan,
                                flags,
                                extra_info,
                                fg_hwnd,
                                matched_hwnd,
                                armed_count,
                                cb_count,
                                is_down,
                                since_swallowed_win_ms,
                            } => {
                                let (fg_class, fg_pid) = query_hwnd_class_and_pid(fg_hwnd);
                                let fg_exe = query_pid_image_basename(fg_pid);
                                let self_pid = std::process::id();
                                // Cached once via OnceLock<bool> over OpenProcessToken + GetTokenInformation(TokenElevation).
                                let is_elevated = crate::desktop_host::is_process_elevated();
                                let armed_hwnds = format_armed_hwnds_hex();
                                let phase = if is_down { "down" } else { "orphan_up" };
                                let key_label = if vk == 0x09 { "Alt+Tab" } else { "Win key" };
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "input.keyhook",
                                    &format!(
                                        "WH_KEYBOARD_LL {key_label} passed through unswallowed phase={phase} vk=0x{vk:02x} scan=0x{scan:02x} flags=0x{flags:02x} extra=0x{extra_info:x} fg=0x{:x} fg_class=\"{fg_class}\" fg_pid={fg_pid} fg_exe=\"{fg_exe}\" self_pid={self_pid} is_elevated={is_elevated} matched=0x{:x} armed={armed_count} armed_hwnds=[{armed_hwnds}] cb_count={cb_count} since_swallowed_win_ms={since_swallowed_win_ms}",
                                        fg_hwnd as usize, matched_hwnd as usize
                                    ),
                                );
                            }
                            HookWorkerMsg::DiagRearm {
                                reason_code,
                                hook_active,
                                cb_count,
                                fg_cb_count,
                                last_cb_age_ms,
                                raw_fg,
                                focus_hwnd,
                                hmod_mode,
                                armed_count,
                                since_swallowed_win_ms,
                                downgrade_to_verbose,
                            } => {
                                let reason_str = match reason_code {
                                    4 => "leak",
                                    3 => "watchdog",
                                    2 => "fullscreen",
                                    _ => "focus",
                                };
                                let (fg_class, fg_pid) = query_hwnd_class_and_pid(raw_fg);
                                let fg_exe = query_pid_image_basename(fg_pid);
                                let (_focus_class, focus_pid) = query_hwnd_class_and_pid(focus_hwnd);
                                let focus_exe = query_pid_image_basename(focus_pid);
                                let self_pid = std::process::id();
                                let is_elevated = crate::desktop_host::is_process_elevated();
                                let armed_hwnds = format_armed_hwnds_hex();
                                let raw_kbd = u8::from(is_keyboard_raw_input_registered());
                                let msg = format!(
                                    "WH_KEYBOARD_LL refresh requested (reason={reason_str}) hook_active={hook_active} hmod_mode={hmod_mode} cb_count={cb_count} fg_cb_count={fg_cb_count} last_cb_age_ms={} fg=0x{:x} fg_class=\"{fg_class}\" fg_pid={fg_pid} fg_exe=\"{fg_exe}\" focus_hwnd=0x{:x} focus_pid={focus_pid} focus_exe=\"{focus_exe}\" self_pid={self_pid} is_elevated={is_elevated} armed={armed_count} armed_hwnds=[{armed_hwnds}] since_swallowed_win_ms={since_swallowed_win_ms} raw_kbd={raw_kbd}",
                                    if last_cb_age_ms == u64::MAX { -1i64 } else { last_cb_age_ms as i64 },
                                    raw_fg as usize,
                                    focus_hwnd as usize,
                                );
                                if downgrade_to_verbose {
                                    kuku_proto::record_diag_verbose("input.keyhook", &msg);
                                } else {
                                    match reason_code {
                                        3 | 4 => kuku_proto::record_diag(
                                            kuku_proto::DiagLevel::Warn,
                                            "input.keyhook",
                                            &msg,
                                        ),
                                        2 => kuku_proto::record_diag(
                                            kuku_proto::DiagLevel::Info,
                                            "input.keyhook",
                                            &msg,
                                        ),
                                        _ => kuku_proto::record_diag_verbose("input.keyhook", &msg),
                                    }
                                }
                            }
                            HookWorkerMsg::DiagHookInstallFailed { err } => {
                                let is_elevated = crate::desktop_host::is_process_elevated();
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "input.keyhook",
                                    &format!(
                                        "WH_KEYBOARD_LL install failed err={err} is_elevated={is_elevated}"
                                    ),
                                );
                            }
                            HookWorkerMsg::DiagHookActive {
                                armed_windows,
                                hmod_mode,
                            } => {
                                let is_elevated = crate::desktop_host::is_process_elevated();
                                let raw_kbd = u8::from(is_keyboard_raw_input_registered());
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Info,
                                    "input.keyhook",
                                    &format!(
                                        "WH_KEYBOARD_LL active (armed_windows={armed_windows} hmod_mode={hmod_mode} is_elevated={is_elevated} raw_kbd={raw_kbd})"
                                    ),
                                );
                            }
                            HookWorkerMsg::DiagHookBlockedHint {
                                cb_count,
                                fg_cb_count,
                                raw_fg,
                                hmod_mode,
                            } => {
                                HOOK_BLOCKED_REPORTED.store(true, Ordering::Release);
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "input.keyhook",
                                    &format!(
                                        "WH_KEYBOARD_LL callbacks blocked while foreground matches armed window (cb_count={cb_count} fg_cb_count={fg_cb_count} fg=0x{:x} hmod_mode={hmod_mode}): likely blocked by third-party keyboard/anti-keylogger protection (360/火绒/网银安全键盘) for kuku-remote-app.exe",
                                        raw_fg as usize
                                    ),
                                );
                                emit_hook_status_event(true, cb_count, fg_cb_count);
                            }
                            HookWorkerMsg::NotifyHookStatus {
                                blocked,
                                cb_count,
                                fg_cb_count,
                            } => {
                                emit_hook_status_event(blocked, cb_count, fg_cb_count);
                            }
                            HookWorkerMsg::ReassertImeSuppression { target_top_hwnd } => {
                                let win_opt = armed_windows_map().lock().ok().and_then(|map| {
                                    map.values()
                                        .find(|(hwnd, _)| *hwnd == target_top_hwnd)
                                        .map(|(_, w)| w.clone())
                                });
                                if let Some(win) = win_opt
                                    && is_desired_ime_suppress(win.label())
                                    && IME_REASSERT_PENDING
                                        .compare_exchange(
                                            false,
                                            true,
                                            Ordering::SeqCst,
                                            Ordering::Relaxed,
                                        )
                                        .is_ok()
                                {
                                    let _ = kuku_remote_backend::thread_guard::spawn_guarded_once(
                                        "kuku-win-ime-reassert",
                                        move || {
                                            std::thread::sleep(std::time::Duration::from_millis(25));
                                            IME_REASSERT_PENDING.store(false, Ordering::Release);
                                            if is_desired_ime_suppress(win.label()) {
                                                schedule_window_ime_sync(win);
                                            }
                                        },
                                    );
                                }
                            }
                        }
                    }
                });
            tx
        });

        static START_LOCK: OnceLock<(Mutex<u32>, Condvar)> = OnceLock::new();
        let pair = START_LOCK.get_or_init(|| (Mutex::new(0), Condvar::new()));
        let mut guard = pair.0.lock().unwrap_or_else(|e| e.into_inner());
        if *guard != 0 {
            return *guard;
        }

        let pair_ref = pair;
        let spawn_res = std::thread::Builder::new()
            .name("kuku-win-kbd-hook".into())
            .spawn(move || unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                let mut init_msg = WINMSG::default();
                let _ = PeekMessageW(&mut init_msg, ptr::null_mut(), 0, 0, PM_NOREMOVE);
                let tid = GetCurrentThreadId();
                HOOK_THREAD_ID.store(tid, Ordering::Release);
                if let Ok(mut g) = pair_ref.0.lock() {
                    *g = tid;
                    pair_ref.1.notify_all();
                }

                let mut active_hook: *mut c_void = ptr::null_mut();
                let mut leak_detector = super::WinZeroDeltaLeakDetector::new();
                if ARMED_COUNT.load(Ordering::Acquire) > 0 {
                    (*ptr::addr_of_mut!(THREAD_LOCAL_FILTER))
                        .seed_os_modifiers(query_async_os_modifiers());
                    active_hook = try_install_low_level_keyboard_hook(false);
                }

                let mut msg = WINMSG::default();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    if msg.message == WM_APP_SYNC_HOOK {
                        let want = ARMED_COUNT.load(Ordering::Acquire) > 0;
                        if want && active_hook.is_null() {
                            (*ptr::addr_of_mut!(THREAD_LOCAL_FILTER))
                                .seed_os_modifiers(query_async_os_modifiers());
                            active_hook = try_install_low_level_keyboard_hook(false);
                        } else if !want && !active_hook.is_null() {
                            let _ = UnhookWindowsHookEx(active_hook);
                            active_hook = ptr::null_mut();
                            HOOK_ACTIVE.store(false, Ordering::Release);
                            let filter = &mut *ptr::addr_of_mut!(THREAD_LOCAL_FILTER);
                            emit_drained_swallowed_releases(filter);
                            filter.reset();
                            filter.set_capture_bare_modifiers(false);
                        }
                        continue;
                    }
                    if msg.message == WM_APP_REFRESH_HOOK {
                        if ARMED_COUNT.load(Ordering::Acquire) > 0 {
                            let filter = &mut *ptr::addr_of_mut!(THREAD_LOCAL_FILTER);
                            let now_ms = monotonic_ms();
                            let reason_code = if msg.w_param == 0 { 1 } else { msg.w_param };
                            let cb_count = HOOK_CALLBACK_COUNT.load(Ordering::Relaxed);
                            let fg_cb_count = HOOK_FG_CALLBACK_COUNT.load(Ordering::Relaxed);
                            let raw_fg = GetForegroundWindow();
                            if matches!(reason_code, 3 | 4) {
                                let fg_matches_armed =
                                    !raw_fg.is_null() && match_armed_hwnd_chain(raw_fg).is_some();
                                let prev_cb_count =
                                    LAST_WATCHDOG_CB_COUNT.swap(fg_cb_count, Ordering::AcqRel);
                                if reason_code == 3 {
                                    if fg_matches_armed && prev_cb_count == fg_cb_count {
                                        WATCHDOG_ZERO_DELTA_STREAK.fetch_add(1, Ordering::AcqRel);
                                    } else if prev_cb_count != u64::MAX
                                        && fg_cb_count > prev_cb_count
                                    {
                                        WATCHDOG_ZERO_DELTA_STREAK.store(0, Ordering::Release);
                                    }
                                } else if super::should_advance_leak_zero_delta_streak(
                                    reason_code,
                                    fg_matches_armed,
                                    prev_cb_count,
                                    fg_cb_count,
                                ) {
                                    WATCHDOG_ZERO_DELTA_STREAK.fetch_add(1, Ordering::AcqRel);
                                }
                                if leak_detector.observe(
                                    reason_code,
                                    !active_hook.is_null(),
                                    fg_matches_armed,
                                    fg_cb_count,
                                ) && let Some(tx) = EMIT_TX.get()
                                {
                                    let _ = tx.try_send(HookWorkerMsg::DiagHookBlockedHint {
                                        cb_count,
                                        fg_cb_count,
                                        raw_fg: raw_fg as isize,
                                        hmod_mode: hook_hmod_mode_str(),
                                    });
                                }
                            }
                            let downgrade_watchdog_verbose = reason_code == 3
                                && WATCHDOG_ZERO_DELTA_STREAK.load(Ordering::Acquire) >= 2;
                            let should_diag = match reason_code {
                                3 if downgrade_watchdog_verbose => {
                                    kuku_proto::is_diag_verbose()
                                        && try_claim_diag_window(&LAST_REARM_DIAG_MS, now_ms, 2_000)
                                }
                                3 | 4 => try_claim_diag_window(&LAST_REARM_DIAG_MS, now_ms, 2_000),
                                2 => try_claim_diag_window(&LAST_REARM_DIAG_MS, now_ms, 1_000),
                                _ => {
                                    kuku_proto::is_diag_verbose()
                                        && try_claim_diag_window(&LAST_REARM_DIAG_MS, now_ms, 3_000)
                                }
                            };
                            if should_diag && let Some(tx) = EMIT_TX.get() {
                                let last_cb_ms = LAST_CALLBACK_MS.load(Ordering::Relaxed);
                                let last_cb_age_ms = if last_cb_ms == 0 {
                                    u64::MAX
                                } else {
                                    now_ms.saturating_sub(last_cb_ms)
                                };
                                let (_, raw_focus) =
                                    crate::desktop_host::platform::query_gui_thread_active_and_focus_hwnds(0);
                                let since_swallowed_win_ms = compute_since_swallowed_win_ms(now_ms);
                                let _ = tx.try_send(HookWorkerMsg::DiagRearm {
                                    reason_code,
                                    hook_active: !active_hook.is_null(),
                                    cb_count,
                                    fg_cb_count,
                                    last_cb_age_ms,
                                    raw_fg: raw_fg as isize,
                                    focus_hwnd: raw_focus as isize,
                                    hmod_mode: hook_hmod_mode_str(),
                                    armed_count: ARMED_COUNT.load(Ordering::Acquire),
                                    since_swallowed_win_ms,
                                    downgrade_to_verbose: downgrade_watchdog_verbose,
                                });
                            }
                            if active_hook.is_null() {
                                filter.seed_os_modifiers(query_async_os_modifiers());
                                active_hook = try_install_low_level_keyboard_hook(false);
                            } else {
                                let force_rearm = matches!(reason_code, 2..=4);
                                if force_rearm
                                    || now_ms.saturating_sub(
                                        LAST_HOOK_INSTALL_MS.load(Ordering::Acquire),
                                    ) >= 300
                                {
                                    let last_cb_ms = LAST_CALLBACK_MS.load(Ordering::Relaxed);
                                    if super::should_reconcile_swallowed_on_refresh(
                                        reason_code,
                                        filter.has_any_swallowed(),
                                        cb_count,
                                        last_cb_ms,
                                        now_ms,
                                    ) {
                                        let releases = filter.reconcile_on_hook_refresh(
                                            query_async_os_modifiers(),
                                            |vk| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0,
                                        );
                                        emit_key_releases(releases);
                                    } else {
                                        sync_unswallowed_os_modifiers(filter);
                                    }
                                    // Make-before-break: install replacement hook BEFORE unhooking
                                    // the active hook so there is zero unhooked race window and
                                    // transient install failures never leave `active_hook = NULL`.
                                    let new_hook =
                                        try_install_low_level_keyboard_hook(!active_hook.is_null());
                                    if !new_hook.is_null() {
                                        let _ = UnhookWindowsHookEx(active_hook);
                                        active_hook = new_hook;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    let _ = DispatchMessageW(&msg);
                }

                if !active_hook.is_null() {
                    let _ = UnhookWindowsHookEx(active_hook);
                }
                if let Ok(mut g) = pair_ref.0.lock() {
                    *g = 0;
                    HOOK_ACTIVE.store(false, Ordering::Release);
                    HOOK_THREAD_ID.store(0, Ordering::Release);
                } else {
                    HOOK_ACTIVE.store(false, Ordering::Release);
                    HOOK_THREAD_ID.store(0, Ordering::Release);
                }
            });
        if let Err(e) = spawn_res {
            let is_elevated = crate::desktop_host::is_process_elevated();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "input.keyhook",
                &format!(
                    "WH_KEYBOARD_LL worker thread spawn failed: {e} is_elevated={is_elevated}"
                ),
            );
            return 0;
        }

        while *guard == 0 {
            guard = pair.1.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        *guard
    }

    fn sync_nohotkeys_fallback_for_hook_state(hook_installed: bool) {
        if !super::should_register_raw_input_nohotkeys(hook_installed) {
            let had_desired = DESIRED_NOHOTKEYS_HWND.swap(0, Ordering::AcqRel) != 0;
            if (had_desired || is_keyboard_raw_input_registered())
                && let Some(win) = armed_windows_map()
                    .lock()
                    .ok()
                    .and_then(|map| map.values().next().map(|(_, w)| w.clone()))
            {
                schedule_raw_input_nohotkeys_sync(&win);
            }
            return;
        }
        let target = armed_windows_map()
            .lock()
            .ok()
            .and_then(|map| map.values().find(|(h, _)| *h != 0).cloned());
        if let Some((top_hwnd, win)) = target {
            DESIRED_NOHOTKEYS_HWND.store(top_hwnd, Ordering::Release);
            schedule_raw_input_nohotkeys_sync(&win);
        }
    }

    fn try_install_low_level_keyboard_hook(has_existing_active_hook: bool) -> *mut c_void {
        unsafe {
            let prefer_null = super::should_prefer_null_hmod_on_hook_retry(
                WATCHDOG_ZERO_DELTA_STREAK.load(Ordering::Acquire),
            );
            let (mut hook, mut hmod_mode_code) = if prefer_null {
                (
                    SetWindowsHookExW(WH_KEYBOARD_LL, low_level_keyboard_proc, ptr::null_mut(), 0),
                    2u8,
                )
            } else {
                // Try `GetModuleHandleW(NULL)` first so security/anti-keylogger filters can attribute
                // the hook cleanly to our EXE module, falling back to `NULL` only if that fails.
                let hmod = GetModuleHandleW(ptr::null());
                if !hmod.is_null() {
                    (
                        SetWindowsHookExW(WH_KEYBOARD_LL, low_level_keyboard_proc, hmod, 0),
                        1u8,
                    )
                } else {
                    (ptr::null_mut(), 0u8)
                }
            };
            if hook.is_null() {
                if prefer_null {
                    let hmod = GetModuleHandleW(ptr::null());
                    if !hmod.is_null() {
                        let fallback_hook =
                            SetWindowsHookExW(WH_KEYBOARD_LL, low_level_keyboard_proc, hmod, 0);
                        if !fallback_hook.is_null() {
                            hook = fallback_hook;
                            hmod_mode_code = 1u8;
                        }
                    }
                } else {
                    let fallback_hook = SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        low_level_keyboard_proc,
                        ptr::null_mut(),
                        0,
                    );
                    if !fallback_hook.is_null() {
                        hook = fallback_hook;
                        hmod_mode_code = 2u8;
                    }
                }
            }
            let hook_installed = !hook.is_null();
            let err = if hook_installed { 0 } else { GetLastError() };
            if hook_installed || !has_existing_active_hook {
                HOOK_ACTIVE.store(hook_installed, Ordering::Release);
                sync_nohotkeys_fallback_for_hook_state(hook_installed);
            }
            if !hook_installed {
                if !has_existing_active_hook {
                    LAST_HOOK_HMOD_MODE.store(0, Ordering::Release);
                }
                if let Some(tx) = EMIT_TX.get() {
                    let _ = tx.try_send(HookWorkerMsg::DiagHookInstallFailed { err });
                }
            } else {
                LAST_HOOK_HMOD_MODE.store(hmod_mode_code, Ordering::Release);
                LAST_HOOK_INSTALL_MS.store(monotonic_ms(), Ordering::Release);
                if !HOOK_INSTALLED_LOGGED_ONCE.swap(true, Ordering::Relaxed)
                    && let Some(tx) = EMIT_TX.get()
                {
                    let _ = tx.try_send(HookWorkerMsg::DiagHookActive {
                        armed_windows: ARMED_COUNT.load(Ordering::Acquire),
                        hmod_mode: hook_hmod_mode_str(),
                    });
                }
            }
            hook
        }
    }

    fn refresh_atomic_armed_hwnds_locked(
        map: &HashMap<String, (isize, tauri::WebviewWindow)>,
    ) -> usize {
        let bare_guard = armed_bare_flags_map().lock().ok();
        let mut idx = 0usize;
        let mut any_bare = false;
        for (lbl, &(hwnd, _)) in map.iter() {
            if hwnd != 0 && idx < MAX_ARMED_WINDOWS {
                let bare = bare_guard
                    .as_ref()
                    .and_then(|g| g.get(lbl).copied())
                    .unwrap_or(false);
                any_bare |= bare;
                ARMED_TOP_HWNDS[idx].store(hwnd, Ordering::Release);
                ARMED_BARE_MODIFIERS[idx].store(bare, Ordering::Release);
                idx += 1;
            }
        }
        for slot in &ARMED_TOP_HWNDS[idx..] {
            slot.store(0, Ordering::Release);
        }
        for slot in &ARMED_BARE_MODIFIERS[idx..] {
            slot.store(false, Ordering::Release);
        }
        CAPTURE_BARE_MODIFIERS.store(any_bare && idx > 0, Ordering::Release);
        ARMED_COUNT.store(idx, Ordering::Release);
        idx
    }

    pub fn set_system_key_capture(
        window: &tauri::WebviewWindow,
        enabled: bool,
        reason: Option<&str>,
        capture_bare_modifiers: bool,
        suppress_sysmenu: bool,
    ) -> Result<bool, String> {
        if cfg!(test) {
            return Ok(enabled);
        }
        set_window_sysmenu_suppressed(window, suppress_sysmenu);
        let label = window.label().to_owned();
        let (was_already_armed, armed_top_hwnd, removed_hwnd, count) = {
            let mut map = armed_windows_map()
                .lock()
                .map_err(|_| "armed_windows_map poisoned".to_owned())?;
            let existed = map.contains_key(&label);
            let mut armed_hwnd = None;
            let mut removed = None;
            if enabled {
                let Some(top_hwnd) = resolve_top_hwnd(window) else {
                    let is_elevated = crate::desktop_host::is_process_elevated();
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "input.keyhook",
                        &format!(
                            "WH_KEYBOARD_LL resolve_top_hwnd failed for window={label} is_elevated={is_elevated}"
                        ),
                    );
                    return Ok(false);
                };
                map.insert(label.clone(), (top_hwnd, window.clone()));
                if let Ok(mut bare_map) = armed_bare_flags_map().lock() {
                    bare_map.insert(label.clone(), capture_bare_modifiers);
                }
                if let Ok(mut fb) = release_fallback_windows_map().lock() {
                    fb.insert(label, (top_hwnd, window.clone()));
                }
                armed_hwnd = Some(top_hwnd);
            } else {
                if let Ok(mut bare_map) = armed_bare_flags_map().lock() {
                    bare_map.remove(&label);
                }
                if let Some((old_hwnd, _)) = map.remove(&label) {
                    removed = Some(old_hwnd);
                }
            }
            (
                existed,
                armed_hwnd,
                removed,
                refresh_atomic_armed_hwnds_locked(&map),
            )
        };

        if armed_top_hwnd.is_some() {
            if super::should_reset_watchdog_streak_on_arm(true, was_already_armed) {
                WATCHDOG_ZERO_DELTA_STREAK.store(0, Ordering::Release);
                LAST_WATCHDOG_CB_COUNT.store(u64::MAX, Ordering::Release);
            }
            // Keep `RIDEV_NOHOTKEYS` unregistered while `WH_KEYBOARD_LL` is active/expected;
            // `try_install_low_level_keyboard_hook` enables it only if hook installation fails.
            DESIRED_NOHOTKEYS_HWND.store(0, Ordering::Release);
            schedule_raw_input_nohotkeys_sync(window);
        } else if !enabled {
            let cur_desired = DESIRED_NOHOTKEYS_HWND.load(Ordering::Acquire);
            if count == 0 || removed_hwnd.is_some_and(|h| h == cur_desired) {
                DESIRED_NOHOTKEYS_HWND.store(0, Ordering::Release);
                schedule_raw_input_nohotkeys_sync(window);
            }
        }

        if count > 0 || HOOK_THREAD_ID.load(Ordering::Acquire) != 0 {
            let tid = ensure_hook_workers_started();
            if tid != 0 {
                unsafe {
                    if enabled && was_already_armed {
                        let reason_code = super::refresh_reason_code(reason);
                        let _ = PostThreadMessageW(tid, WM_APP_REFRESH_HOOK, reason_code, 0);
                    } else {
                        let _ = PostThreadMessageW(tid, WM_APP_SYNC_HOOK, usize::from(count > 0), 0);
                    }
                }
            }
        }
        set_desired_ime_suppress(window.label(), enabled && count > 0);
        schedule_window_ime_sync(window.clone());
        Ok(enabled && count > 0)
    }

    pub fn set_trackpad_capture(
        window: &tauri::WebviewWindow,
        enabled: bool,
    ) -> Result<bool, String> {
        let _ = (window, enabled);
        Ok(false)
    }

    pub fn on_window_focused(window_label: &str) {
        if cfg!(test) || ARMED_COUNT.load(Ordering::Acquire) == 0 {
            return;
        }
        let win_opt = armed_windows_map()
            .lock()
            .ok()
            .and_then(|map| map.get(window_label).cloned());
        let Some((top_hwnd, win)) = win_opt else {
            return;
        };
        // Keep `null_fallback` (mode 2) sticky across focus bounces so a working fallback
        // hook does not snap back to `exe_module`.
        if LAST_HOOK_HMOD_MODE.load(Ordering::Acquire) != 2
            && super::should_reset_watchdog_streak_on_focus(
                HOOK_FG_CALLBACK_COUNT.load(Ordering::Relaxed),
                LAST_WATCHDOG_CB_COUNT.load(Ordering::Acquire),
            )
        {
            WATCHDOG_ZERO_DELTA_STREAK.store(0, Ordering::Release);
            LAST_WATCHDOG_CB_COUNT.store(u64::MAX, Ordering::Release);
        }
        if super::should_register_raw_input_nohotkeys(HOOK_ACTIVE.load(Ordering::Acquire)) {
            DESIRED_NOHOTKEYS_HWND.store(top_hwnd, Ordering::Release);
        } else {
            DESIRED_NOHOTKEYS_HWND.store(0, Ordering::Release);
        }
        schedule_raw_input_nohotkeys_sync(&win);
        if is_desired_ime_suppress(window_label) {
            schedule_window_ime_sync(win);
        }
        let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP_REFRESH_HOOK, 1, 0);
            }
        }
    }

    pub fn on_window_blurred(window_label: &str) {
        if cfg!(test) {
            return;
        }
        let armed_hwnd = armed_windows_map()
            .lock()
            .ok()
            .and_then(|map| map.get(window_label).map(|(h, _)| *h));
        let cur_desired = DESIRED_NOHOTKEYS_HWND.load(Ordering::Acquire);
        if cur_desired != 0 && (armed_hwnd == Some(cur_desired) || armed_hwnd.is_none()) {
            DESIRED_NOHOTKEYS_HWND.store(0, Ordering::Release);
            apply_desired_raw_input_nohotkeys();
        }
    }

    pub fn on_window_fullscreen_changed() {
        if cfg!(test) || ARMED_COUNT.load(Ordering::Acquire) == 0 {
            return;
        }
        let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP_REFRESH_HOOK, 2, 0);
            }
        }
    }

    pub fn check_liveness_on_dom_key() {
        if cfg!(test) || ARMED_COUNT.load(Ordering::Acquire) == 0 {
            return;
        }
        let fg_cb_count = HOOK_FG_CALLBACK_COUNT.load(Ordering::Relaxed);
        let last_fg_cb_ms = LAST_FG_CALLBACK_MS.load(Ordering::Relaxed);
        let now_ms = monotonic_ms();
        if !super::is_hook_liveness_stale(fg_cb_count, last_fg_cb_ms, now_ms) {
            return;
        }
        let prev_streak = WATCHDOG_ZERO_DELTA_STREAK.load(Ordering::Acquire);
        let interval_ms = super::watchdog_rearm_interval_ms(prev_streak);
        if !try_claim_diag_window(&LAST_WATCHDOG_REARM_MS, now_ms, interval_ms) {
            return;
        }
        let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP_REFRESH_HOOK, 3, 0);
            }
        }
    }

    pub fn clear_window_capture(window_label: &str) {
        if cfg!(test) {
            return;
        }
        let trimmed = window_label.trim();
        if trimmed.is_empty() {
            return;
        }
        set_desired_ime_suppress(trimmed, false);
        let (removed_hwnd, count, win_opt) = {
            let Ok(mut map) = armed_windows_map().lock() else {
                return;
            };
            if let Ok(mut bare_map) = armed_bare_flags_map().lock() {
                bare_map.remove(trimmed);
            }
            let armed_entry = map.remove(trimmed);
            let fb_entry = release_fallback_windows_map()
                .lock()
                .ok()
                .and_then(|mut fb| fb.remove(trimmed));
            let removed_hwnd = armed_entry.as_ref().map(|(h, _)| *h);
            let win_opt = armed_entry
                .as_ref()
                .map(|(_, w)| w.clone())
                .or_else(|| fb_entry.map(|(_, w)| w));
            let c = refresh_atomic_armed_hwnds_locked(&map);
            (removed_hwnd, c, win_opt)
        };
        if let Some(win) = win_opt {
            if let Some(h) = removed_hwnd {
                set_hwnd_sysmenu_suppressed_slot(h, false);
            }
            let cur_desired = DESIRED_NOHOTKEYS_HWND.load(Ordering::Acquire);
            if count == 0 || removed_hwnd.is_some_and(|h| h == cur_desired) {
                DESIRED_NOHOTKEYS_HWND.store(0, Ordering::Release);
                schedule_raw_input_nohotkeys_sync(&win);
            }
            schedule_window_ime_sync(win);
        } else if count == 0 {
            for slot in &SYSMENU_SUPPRESSED_HWNDS {
                slot.store(0, Ordering::Release);
            }
            DESIRED_NOHOTKEYS_HWND.store(0, Ordering::Release);
            apply_desired_raw_input_nohotkeys();
        }
        if removed_hwnd.is_some() {
            let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_APP_SYNC_HOOK, usize::from(count > 0), 0);
                }
            }
        }
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn modifier_bit_for_macos_keycode(keycode: u16) -> u8 {
    match keycode {
        0x3B => MOD_LCTRL,
        0x3E => MOD_RCTRL,
        0x38 => MOD_LSHIFT,
        0x3C => MOD_RSHIFT,
        0x3A => MOD_LALT,
        0x3D => MOD_RALT,
        0x37 => MOD_LWIN,
        0x36 => MOD_RWIN,
        _ => 0,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_keycode_to_dom_code(keycode: u16) -> Option<&'static str> {
    let code = match keycode {
        0x00 => "KeyA",
        0x01 => "KeyS",
        0x02 => "KeyD",
        0x03 => "KeyF",
        0x04 => "KeyH",
        0x05 => "KeyG",
        0x06 => "KeyZ",
        0x07 => "KeyX",
        0x08 => "KeyC",
        0x09 => "KeyV",
        0x0A => "IntlBackslash",
        0x0B => "KeyB",
        0x0C => "KeyQ",
        0x0D => "KeyW",
        0x0E => "KeyE",
        0x0F => "KeyR",
        0x10 => "KeyY",
        0x11 => "KeyT",
        0x12 => "Digit1",
        0x13 => "Digit2",
        0x14 => "Digit3",
        0x15 => "Digit4",
        0x16 => "Digit6",
        0x17 => "Digit5",
        0x18 => "Equal",
        0x19 => "Digit9",
        0x1A => "Digit7",
        0x1B => "Minus",
        0x1C => "Digit8",
        0x1D => "Digit0",
        0x1E => "BracketRight",
        0x1F => "KeyO",
        0x20 => "KeyU",
        0x21 => "BracketLeft",
        0x22 => "KeyI",
        0x23 => "KeyP",
        0x24 => "Enter",
        0x25 => "KeyL",
        0x26 => "KeyJ",
        0x27 => "Quote",
        0x28 => "KeyK",
        0x29 => "Semicolon",
        0x2A => "Backslash",
        0x2B => "Comma",
        0x2C => "Slash",
        0x2D => "KeyN",
        0x2E => "KeyM",
        0x2F => "Period",
        0x30 => "Tab",
        0x31 => "Space",
        0x32 => "Backquote",
        0x33 => "Backspace",
        0x35 => "Escape",
        0x36 => "MetaRight",
        0x37 => "MetaLeft",
        0x38 => "ShiftLeft",
        0x39 => "CapsLock",
        0x3A => "AltLeft",
        0x3B => "ControlLeft",
        0x3C => "ShiftRight",
        0x3D => "AltRight",
        0x3E => "ControlRight",
        0x3F => "Fn",
        0x40 => "F17",
        0x41 => "NumpadDecimal",
        0x43 => "NumpadMultiply",
        0x45 => "NumpadAdd",
        0x47 => "NumLock",
        0x48 => "AudioVolumeUp",
        0x49 => "AudioVolumeDown",
        0x4A => "AudioVolumeMute",
        0x4B => "NumpadDivide",
        0x4C => "NumpadEnter",
        0x4E => "NumpadSubtract",
        0x4F => "F18",
        0x50 => "F19",
        0x51 => "NumpadEqual",
        0x52 => "Numpad0",
        0x53 => "Numpad1",
        0x54 => "Numpad2",
        0x55 => "Numpad3",
        0x56 => "Numpad4",
        0x57 => "Numpad5",
        0x58 => "Numpad6",
        0x59 => "Numpad7",
        0x5A => "F20",
        0x5B => "Numpad8",
        0x5C => "Numpad9",
        0x5F => "Comma",
        0x60 => "F5",
        0x61 => "F6",
        0x62 => "F7",
        0x63 => "F3",
        0x64 => "F8",
        0x65 => "F9",
        0x67 => "F11",
        0x69 => "F13",
        0x6A => "F16",
        0x6B => "F14",
        0x6D => "F10",
        0x6E => "ContextMenu",
        0x6F => "F12",
        0x71 => "F15",
        0x72 => "Insert",
        0x73 => "Home",
        0x74 => "PageUp",
        0x75 => "Delete",
        0x76 => "F4",
        0x77 => "End",
        0x78 => "F2",
        0x79 => "PageDown",
        0x7A => "F1",
        0x7B => "ArrowLeft",
        0x7C => "ArrowRight",
        0x7D => "ArrowDown",
        0x7E => "ArrowUp",
        _ => return None,
    };
    Some(code)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_nx_media_key_to_dom_code(nx_key_type: i32) -> Option<&'static str> {
    match nx_key_type {
        0 => Some("AudioVolumeUp"),
        1 => Some("AudioVolumeDown"),
        2 => Some("BrightnessUp"),
        3 => Some("BrightnessDown"),
        7 => Some("AudioVolumeMute"),
        14 => Some("Eject"),
        16 => Some("MediaPlayPause"),
        17 | 19 => Some("MediaTrackNext"),
        18 | 20 => Some("MediaTrackPrevious"),
        _ => None,
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct MacSystemKeyFilter {
    pub(crate) phys_mods: u8,
    swallowed_kcs: [u64; 4],
    held_kcs: [u64; 4],
    capture_bare_modifiers: bool,
}

#[cfg(any(target_os = "macos", test))]
impl MacSystemKeyFilter {
    pub(crate) const fn new() -> Self {
        Self {
            phys_mods: 0,
            swallowed_kcs: [0; 4],
            held_kcs: [0; 4],
            capture_bare_modifiers: false,
        }
    }

    pub(crate) fn set_capture_bare_modifiers(&mut self, enabled: bool) {
        self.capture_bare_modifiers = enabled;
    }

    pub(crate) fn reset(&mut self) {
        self.phys_mods = 0;
        self.swallowed_kcs = [0; 4];
        self.held_kcs = [0; 4];
    }

    #[cfg(test)]
    pub(crate) fn has_any_swallowed(&self) -> bool {
        (self.swallowed_kcs[0]
            | self.swallowed_kcs[1]
            | self.swallowed_kcs[2]
            | self.swallowed_kcs[3])
            != 0
    }

    /// Drains all non-modifier keys still marked in `swallowed_kcs` (compensating for AppKit
    /// dropping `NSEventTypeKeyUp` during `Command` chords in local-monitor fallback) without
    /// altering held modifier bits in `phys_mods`.
    pub(crate) fn drain_swallowed_non_modifier_releases(&mut self) -> Vec<(&'static str, u8)> {
        let mut releases = Vec::new();
        for kc in 0usize..256usize {
            if modifier_bit_for_macos_keycode(kc as u16) == 0
                && Self::clear_bit(&mut self.swallowed_kcs, kc)
            {
                Self::clear_bit(&mut self.held_kcs, kc);
                if let Some(code) = macos_keycode_to_dom_code(kc as u16) {
                    releases.push((code, self.phys_mods));
                }
            }
        }
        releases
    }

    /// Drains all keys still marked in `swallowed_kcs` (for example when capture is disarmed or
    /// focus leaves the stage while `Command` is held) and resets `held_kcs` / `phys_mods` so no
    /// stale un-swallowed key state survives into the next focused interaction.
    pub(crate) fn drain_swallowed_releases(&mut self) -> Vec<(&'static str, u8)> {
        let mut releases = Vec::new();
        for kc in 0usize..256usize {
            if Self::clear_bit(&mut self.swallowed_kcs, kc) {
                Self::clear_bit(&mut self.held_kcs, kc);
                let mod_bit = modifier_bit_for_macos_keycode(kc as u16);
                self.phys_mods &= !mod_bit;
                if let Some(code) = macos_keycode_to_dom_code(kc as u16) {
                    releases.push((code, self.phys_mods));
                }
            }
        }
        self.reset();
        releases
    }

    #[inline]
    fn is_bit_set(words: &[u64; 4], kc: usize) -> bool {
        (words[kc >> 6] & (1u64 << (kc & 63))) != 0
    }

    #[inline]
    fn set_bit(words: &mut [u64; 4], kc: usize) {
        words[kc >> 6] |= 1u64 << (kc & 63);
    }

    #[inline]
    fn clear_bit(words: &mut [u64; 4], kc: usize) -> bool {
        let mask = 1u64 << (kc & 63);
        let word = &mut words[kc >> 6];
        let was = (*word & mask) != 0;
        *word &= !mask;
        was
    }

    /// Reconciles `phys_mods` against live `CGEventFlags` so modifiers pressed before our window
    /// gained focus are reflected accurately when evaluating `Cmd+Tab` / `Ctrl+Arrow` chords,
    /// without clearing modifiers currently marked in `swallowed_kcs`.
    fn sync_mods_from_cg_flags(&self, base: u8, cg_flags: u64) -> u8 {
        let mut m = base;
        if (cg_flags & 0x0004_0000) == 0 {
            if !Self::is_bit_set(&self.swallowed_kcs, 0x3B) {
                m &= !MOD_LCTRL;
            }
            if !Self::is_bit_set(&self.swallowed_kcs, 0x3E) {
                m &= !MOD_RCTRL;
            }
        } else if (m & (MOD_LCTRL | MOD_RCTRL)) == 0 {
            m |= MOD_LCTRL;
        }
        if (cg_flags & 0x0002_0000) == 0 {
            if !Self::is_bit_set(&self.swallowed_kcs, 0x38) {
                m &= !MOD_LSHIFT;
            }
            if !Self::is_bit_set(&self.swallowed_kcs, 0x3C) {
                m &= !MOD_RSHIFT;
            }
        } else if (m & (MOD_LSHIFT | MOD_RSHIFT)) == 0 {
            m |= MOD_LSHIFT;
        }
        if (cg_flags & 0x0008_0000) == 0 {
            if !Self::is_bit_set(&self.swallowed_kcs, 0x3A) {
                m &= !MOD_LALT;
            }
            if !Self::is_bit_set(&self.swallowed_kcs, 0x3D) {
                m &= !MOD_RALT;
            }
        } else if (m & (MOD_LALT | MOD_RALT)) == 0 {
            m |= MOD_LALT;
        }
        if (cg_flags & 0x0010_0000) == 0 {
            if !Self::is_bit_set(&self.swallowed_kcs, 0x37) {
                m &= !MOD_LMETA_ALIAS;
            }
            if !Self::is_bit_set(&self.swallowed_kcs, 0x36) {
                m &= !MOD_RMETA_ALIAS;
            }
        } else if (m & (MOD_LMETA_ALIAS | MOD_RMETA_ALIAS)) == 0 {
            m |= MOD_LMETA_ALIAS;
        }
        m
    }

    pub(crate) fn process_key(
        &mut self,
        keycode: u16,
        cg_flags: u64,
        is_down: bool,
        is_autorepeat: bool,
        stage_focused: bool,
    ) -> (bool, Option<(&'static str, bool, u8)>) {
        if keycode >= 256 {
            return (false, None);
        }
        // Physical CapsLock on macOS fires one `kCGEventFlagsChanged` toggle per tap; when strict
        // passthrough is armed while focused, swallow it before WindowServer toggles local CapsLock
        // and emit a synthetic press+release pair (see `on_mac_key_hook`).
        if keycode == 0x39 && stage_focused && self.capture_bare_modifiers {
            Self::clear_bit(&mut self.held_kcs, 0x39);
            Self::clear_bit(&mut self.swallowed_kcs, 0x39);
            return (true, Some(("CapsLock", false, self.phys_mods)));
        }
        let kc = keycode as usize;
        let mod_bit = modifier_bit_for_macos_keycode(keycode);
        let was_held = Self::is_bit_set(&self.held_kcs, kc);
        let was_swallowed = Self::is_bit_set(&self.swallowed_kcs, kc);
        if is_down {
            Self::set_bit(&mut self.held_kcs, kc);
        } else {
            Self::clear_bit(&mut self.held_kcs, kc);
        }

        let raw_next_mods = if is_down {
            self.phys_mods | mod_bit
        } else {
            self.phys_mods & !mod_bit
        };
        let next_mods = if cg_flags != 0 || mod_bit == 0 {
            self.sync_mods_from_cg_flags(raw_next_mods, cg_flags)
        } else {
            raw_next_mods
        };

        if !is_down {
            self.phys_mods = next_mods;
            if Self::clear_bit(&mut self.swallowed_kcs, kc) {
                let emit =
                    macos_keycode_to_dom_code(keycode).map(|code| (code, false, self.phys_mods));
                return (true, emit);
            }
            return (false, None);
        }

        if !stage_focused {
            self.phys_mods = next_mods;
            return (false, None);
        }

        if was_held && !was_swallowed {
            self.phys_mods = next_mods;
            return (false, None);
        }

        let Some(code) = macos_keycode_to_dom_code(keycode) else {
            self.phys_mods = next_mods;
            return (false, None);
        };

        let any_cmd = (next_mods & (MOD_LMETA_ALIAS | MOD_RMETA_ALIAS)) != 0;
        let any_ctrl = (next_mods & (MOD_LCTRL | MOD_RCTRL)) != 0;
        let any_alt = (next_mods & (MOD_LALT | MOD_RALT)) != 0;
        let bare_ctrl_or_shift =
            self.capture_bare_modifiers && matches!(keycode, 0x3B | 0x3E | 0x38 | 0x3C);

        let should_swallow = was_swallowed
            || bare_ctrl_or_shift
            || matches!(
                keycode,
                0x36
                    | 0x37
                    | 0x3F
                    | 0x40
                    | 0x48..=0x4A
                    | 0x4F..=0x51
                    | 0x5A
                    | 0x60
                    | 0x61
                    | 0x62
                    | 0x63
                    | 0x64
                    | 0x65
                    | 0x67
                    | 0x69..=0x6B
                    | 0x6D
                    | 0x6F
                    | 0x71
                    | 0x76
                    | 0x78
                    | 0x7A
            )
            || any_cmd
            || (any_ctrl && !any_cmd && (keycode == 0x31 || matches!(keycode, 0x7B..=0x7E)))
            || (any_alt && !any_cmd && keycode == 0x31)
            || (any_alt && !any_cmd && keycode == 0x30)
            || (any_ctrl && !any_alt && !any_cmd && keycode == 0x30);

        self.phys_mods = next_mods;
        if should_swallow {
            Self::set_bit(&mut self.swallowed_kcs, kc);
            let repeat = is_autorepeat || was_held;
            (true, Some((code, repeat, self.phys_mods)))
        } else {
            (false, None)
        }
    }
}

#[cfg(any(target_os = "macos", test))]
const MOD_LMETA_ALIAS: u8 = MOD_LWIN;
#[cfg(any(target_os = "macos", test))]
const MOD_RMETA_ALIAS: u8 = MOD_RWIN;

#[cfg(target_os = "macos")]
mod imp {
    use std::collections::HashMap;
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::{Mutex, OnceLock};

    use tauri::Emitter;

    use super::{
        MOD_LALT, MOD_LCTRL, MOD_LSHIFT, MOD_LWIN, MOD_RALT, MOD_RCTRL, MOD_RSHIFT, MOD_RWIN,
        MacSystemKeyFilter, NativeSystemKeyPayload, NativeTrackpadGesturePayload,
        macos_nx_media_key_to_dom_code,
    };

    type KukuMacKeyHookCb = extern "C" fn(usize, u16, i32, i32, u64, i32) -> i32;
    type KukuMacMediaKeyHookCb = extern "C" fn(usize, i32, i32);
    type KukuMacTrackpadHookCb = extern "C" fn(usize, u8, u8, f32, f32, i32, f64, f64);

    unsafe extern "C" {
        fn kuku_macos_register_controller_input_callbacks(
            key_cb: KukuMacKeyHookCb,
            media_cb: KukuMacMediaKeyHookCb,
            trackpad_cb: KukuMacTrackpadHookCb,
        );
        fn kuku_macos_set_window_input_capture(
            ns_window_ptr: usize,
            system_keys_enabled: i32,
            trackpad_enabled: i32,
        );
        fn kuku_macos_clear_window_input_capture(ns_window_ptr: usize);
        fn kuku_macos_refresh_window_focus(ns_window_ptr: usize);
    }

    struct MacWindowCaptureEntry {
        ns_win: usize,
        window: tauri::WebviewWindow,
        sys_keys: bool,
        trackpad: bool,
        bare_modifiers: bool,
    }

    enum MacEmitEvent {
        Key {
            ns_win: usize,
            code: &'static str,
            down: bool,
            repeat: bool,
            mods: u8,
            caps_lock: bool,
        },
        DirectKey {
            label: String,
            window: Box<tauri::WebviewWindow>,
            code: &'static str,
            down: bool,
            repeat: bool,
            mods: u8,
            caps_lock: bool,
        },
        Trackpad {
            ns_win: usize,
            kind: u8,
            phase: u8,
            value: f32,
            aux_value: f32,
            alt_key: bool,
            client_x: f64,
            client_y: f64,
        },
    }

    static MAC_WINDOWS: OnceLock<Mutex<HashMap<String, MacWindowCaptureEntry>>> = OnceLock::new();
    static MAC_KEY_FILTER: OnceLock<Mutex<MacSystemKeyFilter>> = OnceLock::new();
    static MAC_EMIT_TX: OnceLock<SyncSender<MacEmitEvent>> = OnceLock::new();

    fn mac_windows_map() -> &'static Mutex<HashMap<String, MacWindowCaptureEntry>> {
        MAC_WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn mac_key_filter() -> &'static Mutex<MacSystemKeyFilter> {
        MAC_KEY_FILTER.get_or_init(|| Mutex::new(MacSystemKeyFilter::new()))
    }

    extern "C" fn on_mac_key_hook(
        ns_window_ptr: usize,
        mac_keycode: u16,
        is_down: i32,
        is_repeat: i32,
        cg_modifier_flags: u64,
        from_cgevent_tap: i32,
    ) -> i32 {
        if from_cgevent_tap == 2 && mac_keycode == 0xFFFF && is_down == 0 {
            let Ok(mut filter) = mac_key_filter().lock() else {
                return 0;
            };
            let releases = filter.drain_swallowed_releases();
            drop(filter);
            if !releases.is_empty()
                && ns_window_ptr != 0
                && let Some(tx) = MAC_EMIT_TX.get()
            {
                for (code, mods) in releases {
                    let _ = tx.try_send(MacEmitEvent::Key {
                        ns_win: ns_window_ptr,
                        code,
                        down: false,
                        repeat: false,
                        mods,
                        caps_lock: false,
                    });
                }
            }
            return 0;
        }
        if ns_window_ptr != 0
            && is_repeat == 0
            && crate::boss_key::check_mac_keycode_boss_key(
                mac_keycode,
                cg_modifier_flags,
                is_down != 0,
            )
        {
            return 1;
        }
        let Ok(mut filter) = mac_key_filter().lock() else {
            return 0;
        };
        let dropped_non_mods = if from_cgevent_tap == 0
            && is_down == 0
            && matches!(mac_keycode, 0x36 | 0x37)
        {
            filter.drain_swallowed_non_modifier_releases()
        } else {
            Vec::new()
        };
        let stage_focused = ns_window_ptr != 0;
        let (swallow, emit_opt) = filter.process_key(
            mac_keycode,
            cg_modifier_flags,
            is_down != 0,
            is_repeat != 0,
            stage_focused,
        );
        drop(filter);

        if (!dropped_non_mods.is_empty() || emit_opt.is_some())
            && ns_window_ptr != 0
            && let Some(tx) = MAC_EMIT_TX.get()
        {
            let caps_lock = (cg_modifier_flags & 0x0001_0000) != 0;
            for (code, mods) in dropped_non_mods {
                let _ = tx.try_send(MacEmitEvent::Key {
                    ns_win: ns_window_ptr,
                    code,
                    down: false,
                    repeat: false,
                    mods,
                    caps_lock,
                });
            }
            if let Some((code, repeat, mods)) = emit_opt {
                if mac_keycode == 0x39 && code == "CapsLock" {
                    let _ = tx.try_send(MacEmitEvent::Key {
                        ns_win: ns_window_ptr,
                        code,
                        down: true,
                        repeat: false,
                        mods,
                        caps_lock,
                    });
                    let _ = tx.try_send(MacEmitEvent::Key {
                        ns_win: ns_window_ptr,
                        code,
                        down: false,
                        repeat: false,
                        mods,
                        caps_lock,
                    });
                } else {
                    let _ = tx.try_send(MacEmitEvent::Key {
                        ns_win: ns_window_ptr,
                        code,
                        down: is_down != 0,
                        repeat,
                        mods,
                        caps_lock,
                    });
                }
            }
        }
        i32::from(swallow)
    }

    extern "C" fn on_mac_media_key_hook(ns_window_ptr: usize, nx_key_type: i32, is_down: i32) {
        if ns_window_ptr == 0 {
            return;
        }
        let Some(code) = macos_nx_media_key_to_dom_code(nx_key_type) else {
            return;
        };
        let mods = mac_key_filter().lock().map(|f| f.phys_mods).unwrap_or(0);
        if let Some(tx) = MAC_EMIT_TX.get() {
            let _ = tx.try_send(MacEmitEvent::Key {
                ns_win: ns_window_ptr,
                code,
                down: is_down != 0,
                repeat: false,
                mods,
                caps_lock: false,
            });
        }
    }

    extern "C" fn on_mac_trackpad_hook(
        ns_window_ptr: usize,
        kind: u8,
        phase_or_flags: u8,
        value: f32,
        aux_value: f32,
        alt_held: i32,
        client_x: f64,
        client_y: f64,
    ) {
        if ns_window_ptr == 0 {
            return;
        }
        if let Some(tx) = MAC_EMIT_TX.get() {
            let _ = tx.try_send(MacEmitEvent::Trackpad {
                ns_win: ns_window_ptr,
                kind,
                phase: phase_or_flags,
                value,
                aux_value,
                alt_key: alt_held != 0,
                client_x,
                client_y,
            });
        }
    }

    fn ensure_mac_input_bridge_started() {
        static INIT: OnceLock<()> = OnceLock::new();
        INIT.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<MacEmitEvent>(512);
            let _ = MAC_EMIT_TX.set(tx);
            let _ = std::thread::Builder::new()
                .name("kuku-mac-input-emit".into())
                .spawn(move || {
                    while let Ok(ev) = rx.recv() {
                        match ev {
                            MacEmitEvent::Key {
                                ns_win,
                                code,
                                down,
                                repeat,
                                mods,
                                caps_lock,
                            } => {
                                let target = mac_windows_map().lock().ok().and_then(|map| {
                                    map.iter().find_map(|(lbl, entry)| {
                                        (entry.ns_win == ns_win)
                                            .then(|| (lbl.clone(), entry.window.clone()))
                                    })
                                });
                                if let Some((label, win)) = target {
                                    let payload = NativeSystemKeyPayload {
                                        window_label: label.clone(),
                                        code,
                                        down,
                                        repeat,
                                        ctrl: (mods & (MOD_LCTRL | MOD_RCTRL)) != 0,
                                        shift: (mods & (MOD_LSHIFT | MOD_RSHIFT)) != 0,
                                        alt: (mods & (MOD_LALT | MOD_RALT)) != 0,
                                        meta: (mods & (MOD_LWIN | MOD_RWIN)) != 0,
                                        caps_lock,
                                        num_lock: true,
                                    };
                                    let _ = win.emit_to(
                                        tauri::EventTarget::webview_window(&label),
                                        "native-system-key-event",
                                        payload,
                                    );
                                }
                            }
                            MacEmitEvent::DirectKey {
                                label,
                                window,
                                code,
                                down,
                                repeat,
                                mods,
                                caps_lock,
                            } => {
                                let payload = NativeSystemKeyPayload {
                                    window_label: label.clone(),
                                    code,
                                    down,
                                    repeat,
                                    ctrl: (mods & (MOD_LCTRL | MOD_RCTRL)) != 0,
                                    shift: (mods & (MOD_LSHIFT | MOD_RSHIFT)) != 0,
                                    alt: (mods & (MOD_LALT | MOD_RALT)) != 0,
                                    meta: (mods & (MOD_LWIN | MOD_RWIN)) != 0,
                                    caps_lock,
                                    num_lock: true,
                                };
                                let _ = window.emit_to(
                                    tauri::EventTarget::webview_window(&label),
                                    "native-system-key-event",
                                    payload,
                                );
                            }
                            MacEmitEvent::Trackpad {
                                ns_win,
                                kind,
                                phase,
                                value,
                                aux_value,
                                alt_key,
                                client_x,
                                client_y,
                            } => {
                                let target = mac_windows_map().lock().ok().and_then(|map| {
                                    map.iter().find_map(|(lbl, entry)| {
                                        (entry.ns_win == ns_win)
                                            .then(|| (lbl.clone(), entry.window.clone()))
                                    })
                                });
                                if let Some((label, win)) = target {
                                    let payload = NativeTrackpadGesturePayload {
                                        window_label: label.clone(),
                                        kind,
                                        phase,
                                        value,
                                        aux_value,
                                        alt_key,
                                        client_x,
                                        client_y,
                                    };
                                    let _ = win.emit_to(
                                        tauri::EventTarget::webview_window(&label),
                                        "native-trackpad-gesture-event",
                                        payload,
                                    );
                                }
                            }
                        }
                    }
                });

            unsafe {
                kuku_macos_register_controller_input_callbacks(
                    on_mac_key_hook,
                    on_mac_media_key_hook,
                    on_mac_trackpad_hook,
                );
            }
        });
    }

    fn update_window_flags(
        window: &tauri::WebviewWindow,
        sys_keys_patch: Option<bool>,
        trackpad_patch: Option<bool>,
        bare_modifiers_patch: Option<bool>,
    ) -> Result<bool, String> {
        if cfg!(test) {
            return Ok(sys_keys_patch.or(trackpad_patch).unwrap_or(false));
        }
        let ns_win = window.ns_window().map_err(|e| e.to_string())? as usize;
        if ns_win == 0 {
            return Ok(false);
        }
        ensure_mac_input_bridge_started();

        let label = window.label().to_owned();
        let (was_sys_keys, sys_keys, trackpad, bare_modifiers, remaining_sys) = {
            let mut map = mac_windows_map()
                .lock()
                .map_err(|_| "mac_windows_map poisoned".to_owned())?;
            let cur_sys = map.get(&label).is_some_and(|e| e.sys_keys);
            let cur_tp = map.get(&label).is_some_and(|e| e.trackpad);
            let cur_bare = map.get(&label).is_some_and(|e| e.bare_modifiers);
            let next_sys = sys_keys_patch.unwrap_or(cur_sys);
            let next_tp = trackpad_patch.unwrap_or(cur_tp);
            let next_bare = if next_sys {
                bare_modifiers_patch.unwrap_or(cur_bare)
            } else {
                false
            };
            if !next_sys && !next_tp {
                map.remove(&label);
            } else {
                map.insert(
                    label.clone(),
                    MacWindowCaptureEntry {
                        ns_win,
                        window: window.clone(),
                        sys_keys: next_sys,
                        trackpad: next_tp,
                        bare_modifiers: next_bare,
                    },
                );
            }
            let rem_sys = map.values().filter(|e| e.sys_keys).count();
            (cur_sys, next_sys, next_tp, next_bare, rem_sys)
        };

        if let Ok(mut filter) = mac_key_filter().lock() {
            if was_sys_keys && !sys_keys && remaining_sys == 0 {
                let releases = filter.drain_swallowed_releases();
                if !releases.is_empty()
                    && let Some(tx) = MAC_EMIT_TX.get()
                {
                    for (code, mods) in releases {
                        let _ = tx.try_send(MacEmitEvent::DirectKey {
                            label: label.clone(),
                            window: Box::new(window.clone()),
                            code,
                            down: false,
                            repeat: false,
                            mods,
                            caps_lock: false,
                        });
                    }
                }
            }
            filter.set_capture_bare_modifiers(sys_keys && bare_modifiers);
        }

        unsafe {
            kuku_macos_set_window_input_capture(ns_win, i32::from(sys_keys), i32::from(trackpad));
        }
        Ok(sys_keys_patch
            .map(|_| sys_keys)
            .or(trackpad_patch.map(|_| trackpad))
            .unwrap_or(false))
    }

    pub fn set_system_key_capture(
        window: &tauri::WebviewWindow,
        enabled: bool,
        _reason: Option<&str>,
        capture_bare_modifiers: bool,
        _suppress_sysmenu: bool,
    ) -> Result<bool, String> {
        update_window_flags(window, Some(enabled), None, Some(enabled && capture_bare_modifiers))
    }

    pub fn set_trackpad_capture(
        window: &tauri::WebviewWindow,
        enabled: bool,
    ) -> Result<bool, String> {
        update_window_flags(window, None, Some(enabled), None)
    }

    pub fn on_window_focused(window_label: &str) {
        if cfg!(test) {
            return;
        }
        let (ns_win, bare_modifiers) = mac_windows_map()
            .lock()
            .ok()
            .and_then(|map| {
                map.get(window_label.trim())
                    .map(|entry| (entry.ns_win, entry.sys_keys && entry.bare_modifiers))
            })
            .unwrap_or((0, false));
        if let Ok(mut filter) = mac_key_filter().lock() {
            filter.set_capture_bare_modifiers(bare_modifiers);
        }
        unsafe {
            kuku_macos_refresh_window_focus(ns_win);
        }
    }

    pub fn on_window_fullscreen_changed() {}

    pub fn on_window_blurred(_window_label: &str) {}

    pub fn check_liveness_on_dom_key() {}

    pub fn clear_window_capture(window_label: &str) {
        if cfg!(test) {
            return;
        }
        let trimmed = window_label.trim();
        if trimmed.is_empty() {
            return;
        }
        let (removed, remaining_sys) = mac_windows_map()
            .lock()
            .ok()
            .map(|mut map| {
                let entry = map.remove(trimmed);
                let rem = map.values().filter(|e| e.sys_keys).count();
                (entry, rem)
            })
            .unwrap_or((None, 0));
        if let Some(entry) = removed {
            if entry.sys_keys
                && remaining_sys == 0
                && let Ok(mut filter) = mac_key_filter().lock()
            {
                filter.set_capture_bare_modifiers(false);
                let releases = filter.drain_swallowed_releases();
                if !releases.is_empty()
                    && let Some(tx) = MAC_EMIT_TX.get()
                {
                    for (code, mods) in releases {
                        let _ = tx.try_send(MacEmitEvent::DirectKey {
                            label: trimmed.to_owned(),
                            window: Box::new(entry.window.clone()),
                            code,
                            down: false,
                            repeat: false,
                            mods,
                            caps_lock: false,
                        });
                    }
                }
            }
            if entry.ns_win != 0 {
                unsafe {
                    kuku_macos_clear_window_input_capture(entry.ns_win);
                }
            }
        }
    }
}

#[cfg(target_os = "ios")]
mod imp {
    unsafe extern "C" {
        fn kuku_ios_set_hardware_key_capture(enabled: bool);
        fn kuku_ios_set_trackpad_gesture_capture(enabled: bool);
    }

    pub fn set_system_key_capture(
        _window: &tauri::WebviewWindow,
        enabled: bool,
        _reason: Option<&str>,
        _capture_bare_modifiers: bool,
        _suppress_sysmenu: bool,
    ) -> Result<bool, String> {
        if !cfg!(test) {
            unsafe {
                kuku_ios_set_hardware_key_capture(enabled);
            }
        }
        Ok(enabled)
    }

    pub fn set_trackpad_capture(
        _window: &tauri::WebviewWindow,
        enabled: bool,
    ) -> Result<bool, String> {
        if !cfg!(test) {
            unsafe {
                kuku_ios_set_trackpad_gesture_capture(enabled);
            }
        }
        Ok(enabled)
    }

    pub fn on_window_focused(_window_label: &str) {}

    pub fn on_window_blurred(_window_label: &str) {}

    pub fn on_window_fullscreen_changed() {}

    pub fn check_liveness_on_dom_key() {}

    pub fn clear_window_capture(_window_label: &str) {
        if !cfg!(test) {
            unsafe {
                kuku_ios_set_hardware_key_capture(false);
                kuku_ios_set_trackpad_gesture_capture(false);
            }
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "ios")))]
mod imp {
    pub fn set_system_key_capture(
        window: &tauri::WebviewWindow,
        enabled: bool,
        _reason: Option<&str>,
        _capture_bare_modifiers: bool,
        _suppress_sysmenu: bool,
    ) -> Result<bool, String> {
        let _ = (window, enabled);
        Ok(false)
    }

    pub fn set_trackpad_capture(
        window: &tauri::WebviewWindow,
        enabled: bool,
    ) -> Result<bool, String> {
        let _ = (window, enabled);
        Ok(false)
    }

    pub fn on_window_focused(_window_label: &str) {}

    pub fn on_window_blurred(_window_label: &str) {}

    pub fn on_window_fullscreen_changed() {}

    pub fn check_liveness_on_dom_key() {}

    pub fn clear_window_capture(window_label: &str) {
        let _ = window_label;
    }
}

/// Arms (`enabled == true`) or disarms (`enabled == false`) OS-level system shortcut capture
/// (`WH_KEYBOARD_LL` on Windows, `CGEventTap` + AppKit `NSEvent` monitor on macOS, `UIPress`
/// Magic Keyboard responder bridge on iPadOS) for `window` while it is the active foreground window.
pub fn set_system_key_capture(
    window: &tauri::WebviewWindow,
    enabled: bool,
) -> Result<bool, String> {
    set_system_key_capture_with_options(window, enabled, None, false, enabled)
}

/// Same as [`set_system_key_capture`], with an optional telemetry/refresh `reason`
/// (`"focus"`, `"fullscreen"`, `"watchdog"`, `"leak"`).
pub fn set_system_key_capture_with_reason(
    window: &tauri::WebviewWindow,
    enabled: bool,
    reason: Option<&str>,
) -> Result<bool, String> {
    set_system_key_capture_with_options(window, enabled, reason, false, enabled)
}

/// Same as [`set_system_key_capture_with_reason`], with `capture_bare_modifiers` to also
/// intercept bare `Ctrl` / `Shift` presses on Windows (`WH_KEYBOARD_LL`) and `suppress_sysmenu`
/// to block `WM_SYSCOMMAND (SC_KEYMENU)` on active remote desktop stage windows even if
/// third-party security software blocks `WH_KEYBOARD_LL`.
pub fn set_system_key_capture_with_options(
    window: &tauri::WebviewWindow,
    enabled: bool,
    reason: Option<&str>,
    capture_bare_modifiers: bool,
    suppress_sysmenu: bool,
) -> Result<bool, String> {
    imp::set_system_key_capture(
        window,
        enabled,
        reason,
        capture_bare_modifiers,
        suppress_sysmenu,
    )
}

/// Arms (`enabled == true`) or disarms (`enabled == false`) native trackpad multi-touch gesture &
/// continuous scroll-phase capture (`NSEvent` + indirect `NSTouch` on macOS, indirect trackpad
/// gesture recognizers on iPadOS) for `window`.
pub fn set_trackpad_capture(window: &tauri::WebviewWindow, enabled: bool) -> Result<bool, String> {
    imp::set_trackpad_capture(window, enabled)
}

/// Notifies the native key-hook backend that `window_label` gained OS focus so Windows can
/// refresh `WH_KEYBOARD_LL` health if evicted or stacked behind another hook.
pub fn on_window_focused(window_label: &str) {
    imp::on_window_focused(window_label);
}

/// Notifies the native key-hook backend that `window_label` lost OS focus so Windows can
/// cleanly unregister foreground `RIDEV_NOHOTKEYS` raw-input suppression.
pub fn on_window_blurred(window_label: &str) {
    imp::on_window_blurred(window_label);
}

/// Notifies the native key-hook backend that a window's fullscreen style changed so Windows
/// can re-seat `WH_KEYBOARD_LL` after `WS_POPUP` / `WS_OVERLAPPEDWINDOW` mutations.
pub fn on_window_fullscreen_changed() {
    imp::on_window_fullscreen_changed();
}

/// Lock-free dead-hook watchdog invoked on DOM key presses: re-seats `WH_KEYBOARD_LL`
/// immediately if armed on Windows while callbacks have gone silent.
pub fn check_liveness_on_dom_key() {
    imp::check_liveness_on_dom_key();
}

/// Removes `window_label` from the armed system-shortcut capture set on window close/destroy.
pub fn clear_window_capture(window_label: &str) {
    imp::clear_window_capture(window_label);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_tap_swallowed_both_down_and_up_preventing_local_start_menu() {
        let mut f = WinSystemKeyFilter::new();
        let (sw_down, ev_down) = f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true);
        assert!(sw_down);
        assert_eq!(ev_down, Some(("MetaLeft", false, MOD_LWIN)));

        let (sw_up, ev_up) = f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, false, true);
        assert!(sw_up);
        assert_eq!(ev_up, Some(("MetaLeft", false, 0)));
        assert!(!f.has_any_swallowed());
    }

    #[test]
    fn win_plus_d_and_win_released_before_d_never_leaks_keyup() {
        let mut f = WinSystemKeyFilter::new();
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x44, 0x20, 0, 0, true, true),
            (true, Some(("KeyD", false, MOD_LWIN)))
        );
        // User releases Left Win BEFORE releasing D:
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, false, true),
            (true, Some(("MetaLeft", false, 0)))
        );
        // D keyup MUST still be swallowed and emitted via the same channel!
        assert_eq!(
            f.process_key(0x44, 0x20, 0, 0, false, true),
            (true, Some(("KeyD", false, 0)))
        );
        assert!(!f.has_any_swallowed());
    }

    #[test]
    fn alt_plus_tab_multi_cycle_and_shift_before_alt_stay_paired() {
        let mut f = WinSystemKeyFilter::new();
        // Shift pressed first -> goes to WebView2 (not swallowed), tracked passively
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, true, true), (false, None));
        // Alt pressed -> swallowed
        assert_eq!(
            f.process_key(0xA4, 0x38, 0, 0, true, true),
            (true, Some(("AltLeft", false, MOD_LSHIFT | MOD_LALT)))
        );
        // First Tab press + auto-repeat + release -> swallowed
        assert_eq!(
            f.process_key(0x09, 0x0F, 0, 0, true, true),
            (true, Some(("Tab", false, MOD_LSHIFT | MOD_LALT)))
        );
        assert_eq!(
            f.process_key(0x09, 0x0F, 0, 0, true, true),
            (true, Some(("Tab", true, MOD_LSHIFT | MOD_LALT)))
        );
        assert_eq!(
            f.process_key(0x09, 0x0F, 0, 0, false, true),
            (true, Some(("Tab", false, MOD_LSHIFT | MOD_LALT)))
        );
        // Alt released -> swallowed
        assert_eq!(
            f.process_key(0xA4, 0x38, 0, 0, false, true),
            (true, Some(("AltLeft", false, MOD_LSHIFT)))
        );
        // Shift released -> goes to WebView2 (not swallowed) so WebView2 keydown/keyup stay paired!
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, false, true), (false, None));
        assert_eq!(f.phys_mods, 0);
    }

    #[test]
    fn ctrl_chords_swallowed_for_pixpin_wechat_and_paste_while_bare_modifiers_and_esc_pass_through() {
        let mut f = WinSystemKeyFilter::new();
        // Plain Esc passes through so Double-Tap Esc works natively
        assert_eq!(f.process_key(0x1B, 0x01, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0x1B, 0x01, 0, 0, false, true), (false, None));

        // Plain V passes through locally
        assert_eq!(f.process_key(0x56, 0x2F, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0x56, 0x2F, 0, 0, false, true), (false, None));

        // Bare LCtrl and LShift pass through locally (double-tap Ctrl unlock & IME toggle)
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, false, true), (false, None));

        // PixPin Ctrl+1 (0x31) is swallowed down+up so local RegisterHotKey cannot hijack it
        assert_eq!(
            f.process_key(0x31, 0x02, 0, 0, true, true),
            (true, Some(("Digit1", false, MOD_LCTRL)))
        );
        assert_eq!(
            f.process_key(0x31, 0x02, 0, 0, false, true),
            (true, Some(("Digit1", false, MOD_LCTRL)))
        );

        // Ctrl+V (0x56) is swallowed down+up when armed
        assert_eq!(
            f.process_key(0x56, 0x2F, 0, 0, true, true),
            (true, Some(("KeyV", false, MOD_LCTRL)))
        );
        assert_eq!(
            f.process_key(0x56, 0x2F, 0, 0, false, true),
            (true, Some(("KeyV", false, MOD_LCTRL)))
        );

        // WeChat Ctrl+Shift+A (0x41) is swallowed down+up; Ctrl+Shift+Esc (0x1B) also swallowed
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, true, true), (false, None));
        assert_eq!(
            f.process_key(0x41, 0x1E, 0, 0, true, true),
            (true, Some(("KeyA", false, MOD_LCTRL | MOD_LSHIFT)))
        );
        assert_eq!(
            f.process_key(0x41, 0x1E, 0, 0, false, true),
            (true, Some(("KeyA", false, MOD_LCTRL | MOD_LSHIFT)))
        );
        assert_eq!(
            f.process_key(0x1B, 0x01, 0, 0, true, true),
            (true, Some(("Escape", false, MOD_LCTRL | MOD_LSHIFT)))
        );
        assert_eq!(
            f.process_key(0x1B, 0x01, 0, 0, false, true),
            (true, Some(("Escape", false, MOD_LCTRL | MOD_LSHIFT)))
        );
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, false, true), (false, None));
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, false, true), (false, None));
        assert!(!f.has_any_swallowed());
        assert_eq!(f.phys_mods, 0);
    }

    #[test]
    fn win_stage_syscommand_keymenu_suppression_blocks_only_sc_keymenu_when_active() {
        assert!(should_suppress_win_syscommand(WM_SYSCOMMAND_MSG, SC_KEYMENU_CMD, true));
        assert!(should_suppress_win_syscommand(WM_SYSCOMMAND_MSG, 0xF101, true));
        assert!(should_suppress_win_syscommand(WM_SYSCOMMAND_MSG, 0xF10F, true));
        assert!(!should_suppress_win_syscommand(WM_SYSCOMMAND_MSG, SC_KEYMENU_CMD, false));
        assert!(!should_suppress_win_syscommand(WM_SYSCOMMAND_MSG, 0xF020, true)); // SC_MINIMIZE
        assert!(!should_suppress_win_syscommand(WM_SYSCOMMAND_MSG, 0xF030, true)); // SC_MAXIMIZE
        assert!(!should_suppress_win_syscommand(WM_SYSCOMMAND_MSG, 0xF060, true)); // SC_CLOSE
        assert!(!should_suppress_win_syscommand(0x0100, SC_KEYMENU_CMD, true)); // WM_KEYDOWN
    }

    #[test]
    fn injected_sendinput_events_and_orphan_keyup_after_focus_loss_behave_safely() {
        let mut f = WinSystemKeyFilter::new();
        // Self-injected SendInput Win key (tagged with KUKU_SYNTHETIC_WIN_EXTRA_INFO) must NEVER be re-captured
        assert_eq!(
            f.process_key(
                0x5B,
                0x5B,
                LLKHF_EXTENDED | LLKHF_INJECTED,
                KUKU_SYNTHETIC_WIN_EXTRA_INFO,
                true,
                true
            ),
            (false, None)
        );
        // OEM / ASUS / remapper LLKHF_INJECTED Win key (extra_info != KUKU_SYNTHETIC_WIN_EXTRA_INFO) MUST be captured!
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED | LLKHF_INJECTED, 0, true, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED | LLKHF_INJECTED, 0, false, true),
            (true, Some(("MetaLeft", false, 0)))
        );
        assert!(!f.has_any_swallowed());

        // Physical Win down while focused -> swallowed
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        // Focus moves away (`stage_focused == false`) before user lifts finger off Win ->
        // orphan keyup is STILL swallowed so local Explorer does not pop Start Menu!
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, false, false),
            (true, Some(("MetaLeft", false, 0)))
        );
        // Subsequent Win tap while unfocused passes straight to local Windows OS
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, false),
            (false, None)
        );
        f.reset();
        assert_eq!(f.phys_mods, 0);
        assert!(!f.has_any_swallowed());
    }

    #[test]
    fn alt_held_across_focus_entry_or_stale_async_state_never_sticks_subsequent_f() {
        let mut f = WinSystemKeyFilter::new();
        // 1. User starts Alt+Tab outside our window (`stage_focused == false`) -> NOT swallowed:
        assert_eq!(f.process_key(0xA4, 0x38, 0, 0, true, false), (false, None));
        assert!(!f.has_any_swallowed());
        // 2. Focus lands on KuKu Remote while Alt auto-repeats -> MUST NOT start swallowing
        //    mid-hold (otherwise Alt key-up would be stolen from Windows and poison GetAsyncKeyState):
        assert_eq!(f.process_key(0xA4, 0x38, 0, 0, true, true), (false, None));
        assert!(!f.has_any_swallowed());
        // 3. User releases Alt -> passes through to Windows, phys_mods clears to 0:
        assert_eq!(f.process_key(0xA4, 0x38, 0, 0, false, true), (false, None));
        assert_eq!(f.phys_mods, 0);
        // 4. Even if GetAsyncKeyState still reported stale MOD_LALT, reconcile_os_modifiers MUST
        //    NOT resurrect Alt on subsequent `KeyF`!
        f.reconcile_os_modifiers(MOD_LALT);
        assert_eq!(f.phys_mods, 0);
        assert_eq!(f.process_key(0x46, 0x21, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0x46, 0x21, 0, 0, false, true), (false, None));

        // 5. Generic VK_MENU (0x12) down paired with VK_LMENU (0xA4) up clears swallowed state:
        assert_eq!(
            f.process_key(0x12, 0x38, 0, 0, true, true),
            (true, Some(("AltLeft", false, MOD_LALT)))
        );
        assert_eq!(
            f.process_key(0xA4, 0x38, 0, 0, false, true),
            (true, Some(("AltLeft", false, 0)))
        );
        assert!(!f.has_any_swallowed());
        assert_eq!(f.process_key(0x46, 0x21, 0, 0, true, true), (false, None));

        // 6. Disarming hook while AltLeft is held drains synthetic AltLeft release cleanly:
        assert_eq!(
            f.process_key(0xA4, 0x38, 0, 0, true, true),
            (true, Some(("AltLeft", false, MOD_LALT)))
        );
        assert_eq!(f.drain_swallowed_releases(), vec![("AltLeft", 0)]);
        assert!(!f.has_any_swallowed());
        assert_eq!(f.phys_mods, 0);

        // 7. Seeding on hook install while Shift+Alt are already held marks them held without
        //    swallowing, and downward reconciliation clears them once released:
        f.seed_os_modifiers(MOD_LSHIFT | MOD_LALT);
        assert_eq!(f.process_key(0xA4, 0x38, 0, 0, true, true), (false, None));
        f.reconcile_os_modifiers(MOD_LSHIFT);
        assert_eq!(f.phys_mods, MOD_LSHIFT);
    }

    #[test]
    fn win_plus_r_and_system_key_candidate_checks_work_cleanly() {
        let mut f = WinSystemKeyFilter::new();
        // Plain KeyA is NOT a system key candidate, while Ctrl+C IS a system key candidate
        assert!(!f.is_system_key_candidate(0x41, 0x1E, 0, 0));
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, true, true), (false, None));
        assert!(f.is_system_key_candidate(0x43, 0x2E, 0, 0));
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, false, true), (false, None));

        // Left Win + R IS a system key candidate and fully swallowed down+up
        assert!(f.is_system_key_candidate(0x5B, 0x5B, LLKHF_EXTENDED, 0));
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert!(f.is_system_key_candidate(0x52, 0x13, 0, 0));
        assert_eq!(
            f.process_key(0x52, 0x13, 0, 0, true, true),
            (true, Some(("KeyR", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x52, 0x13, 0, 0, false, true),
            (true, Some(("KeyR", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, false, true),
            (true, Some(("MetaLeft", false, 0)))
        );
        assert!(!f.has_any_swallowed());

        // Win held across focus entry (`stage_focused: false -> true`) never hijacks mid-hold
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, false),
            (false, None)
        );
        assert!(!f.is_system_key_candidate(0x5B, 0x5B, LLKHF_EXTENDED, 0));
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true),
            (false, None)
        );
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, false, true),
            (false, None)
        );
        assert!(!f.has_any_swallowed());
    }

    #[test]
    fn win_ctrl_shift_del_swallowed_and_refresh_reconciliation_handles_held_keys() {
        let mut f = WinSystemKeyFilter::new();

        // Plain Delete passes through unswallowed; Ctrl+Delete and Ctrl+Shift+Del are swallowed
        assert!(!f.is_system_key_candidate(0x2E, 0x53, LLKHF_EXTENDED, 0));
        assert_eq!(
            f.process_key(0x2E, 0x53, LLKHF_EXTENDED, 0, true, true),
            (false, None)
        );
        assert_eq!(
            f.process_key(0x2E, 0x53, LLKHF_EXTENDED, 0, false, true),
            (false, None)
        );
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, true, true), (false, None));
        assert!(f.is_system_key_candidate(0x2E, 0x53, LLKHF_EXTENDED, 0));
        assert_eq!(
            f.process_key(0x2E, 0x53, LLKHF_EXTENDED, 0, true, true),
            (true, Some(("Delete", false, MOD_LCTRL)))
        );
        assert_eq!(
            f.process_key(0x2E, 0x53, LLKHF_EXTENDED, 0, false, true),
            (true, Some(("Delete", false, MOD_LCTRL)))
        );

        // Adding Shift -> Ctrl+Shift+Del is also swallowed down+up when armed
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, true, true), (false, None));
        assert!(f.is_system_key_candidate(0x2E, 0x53, LLKHF_EXTENDED, 0));
        assert_eq!(
            f.process_key(0x2E, 0x53, LLKHF_EXTENDED, 0, true, true),
            (true, Some(("Delete", false, MOD_LCTRL | MOD_LSHIFT)))
        );
        assert_eq!(
            f.process_key(0x2E, 0x53, LLKHF_EXTENDED, 0, false, true),
            (true, Some(("Delete", false, MOD_LCTRL | MOD_LSHIFT)))
        );
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, false, true), (false, None));
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, false, true), (false, None));
        assert!(!f.has_any_swallowed());

        // Telemetry reason mapping & lock-free watchdog liveness checks
        assert_eq!(refresh_reason_code(None), 1);
        assert_eq!(refresh_reason_code(Some("focus")), 1);
        assert_eq!(refresh_reason_code(Some("fullscreen")), 2);
        assert_eq!(refresh_reason_code(Some("watchdog")), 3);
        assert_eq!(refresh_reason_code(Some("leak")), 4);
        assert!(is_hook_liveness_stale(0, 0, 100));
        assert!(!is_hook_liveness_stale(5, 1_000, 2_499));
        assert!(is_hook_liveness_stale(5, 1_000, 2_500));

        // Hook refresh reconciliation while `Win` is STILL down and `KeyD` was already released
        // (missed WM_KEYUP): drains `KeyD` release cleanly while keeping `MetaLeft` tracked so
        // its eventual keyup is still swallowed 1-to-1.
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x44, 0x20, 0, 0, true, true),
            (true, Some(("KeyD", false, MOD_LWIN)))
        );
        assert!(f.has_any_swallowed());
        let releases = f.reconcile_on_hook_refresh(MOD_LWIN, |vk| vk == 0x5B);
        assert_eq!(releases, vec![("KeyD", MOD_LWIN)]);
        assert!(f.has_any_swallowed());
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, false, true),
            (true, Some(("MetaLeft", false, 0)))
        );
        assert!(!f.has_any_swallowed());

        // When no swallowed keys remain physically down, reconciliation drains everything cleanly.
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        let releases2 = f.reconcile_on_hook_refresh(0, |_| false);
        assert_eq!(releases2, vec![("MetaLeft", 0)]);
        assert!(!f.has_any_swallowed());
        assert_eq!(f.phys_mods, 0);
    }

    #[test]
    fn mac_magic_keyboard_cmd_tab_cmd_q_ctrl_arrows_and_globe_swallowed_cleanly() {
        let mut f = MacSystemKeyFilter::new();
        // 1. Standalone Left Command (`0x37`) down/up is swallowed in FIFO order so direct Win tap works
        assert_eq!(
            f.process_key(0x37, 0x0010_0008, true, false, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x37, 0, false, false, true),
            (true, Some(("MetaLeft", false, 0)))
        );
        assert!(!f.has_any_swallowed());

        // 2. Holding Left Command + `Cmd + Tab` (`0x30`) + `Cmd + R` (`0x0F`) + `Cmd + V` (`0x09`)
        assert_eq!(
            f.process_key(0x37, 0x0010_0008, true, false, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x30, 0x0010_0008, true, false, true),
            (true, Some(("Tab", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x30, 0x0010_0008, false, false, true),
            (true, Some(("Tab", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x0F, 0x0010_0008, true, false, true),
            (true, Some(("KeyR", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x0F, 0x0010_0008, false, false, true),
            (true, Some(("KeyR", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x09, 0x0010_0008, true, false, true),
            (true, Some(("KeyV", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x09, 0x0010_0008, false, false, true),
            (true, Some(("KeyV", false, MOD_LWIN)))
        );

        // 3. `Cmd + Q` (`0x0C`) is swallowed so local `KuKu Remote.app` never quits accidentally;
        //    even if Command is released before `Q`, `Q` keyUp is still swallowed 1-to-1:
        assert_eq!(
            f.process_key(0x0C, 0x0010_0008, true, false, true),
            (true, Some(("KeyQ", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x37, 0, false, false, true),
            (true, Some(("MetaLeft", false, 0)))
        );
        assert_eq!(
            f.process_key(0x0C, 0, false, false, true),
            (true, Some(("KeyQ", false, 0)))
        );
        assert!(!f.has_any_swallowed());

        // 4. Swallowed Command modifier stays asserted in `phys_mods` even if cg_flags momentarily drops
        assert_eq!(
            f.process_key(0x37, 0x0010_0008, true, false, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert_eq!(f.sync_mods_from_cg_flags(MOD_LWIN, 0), MOD_LWIN);
        assert_eq!(f.drain_swallowed_releases(), vec![("MetaLeft", 0)]);
        assert!(!f.has_any_swallowed());

        // 5. Command held across focus entry (`stage_focused: false -> true`) never swallows mid-hold
        assert_eq!(
            f.process_key(0x37, 0x0010_0008, true, false, false),
            (false, None)
        );
        assert_eq!(
            f.process_key(0x37, 0x0010_0008, true, false, true),
            (false, None)
        );
        assert_eq!(f.process_key(0x37, 0, false, false, true), (false, None));
        assert!(!f.has_any_swallowed());

        // 6. `Ctrl + Right` (`0x7C`) and Magic Keyboard `Fn/Globe` (`0x3F`) + `NumpadEqual` (`0x51`)
        assert_eq!(
            f.process_key(0x3B, 0x0004_0001, true, false, true),
            (false, None)
        );
        assert_eq!(
            f.process_key(0x7C, 0x0084_0001, true, false, true),
            (true, Some(("ArrowRight", false, MOD_LCTRL)))
        );
        assert_eq!(
            f.process_key(0x7C, 0x0084_0001, false, false, true),
            (true, Some(("ArrowRight", false, MOD_LCTRL)))
        );
        assert_eq!(f.process_key(0x3B, 0, false, false, true), (false, None));

        assert_eq!(
            f.process_key(0x3F, 0x0080_0000, true, false, true),
            (true, Some(("Fn", false, 0)))
        );
        assert_eq!(
            f.process_key(0x3F, 0, false, false, true),
            (true, Some(("Fn", false, 0)))
        );
        assert_eq!(
            f.process_key(0x51, 0x0020_0000, true, false, true),
            (true, Some(("NumpadEqual", false, 0)))
        );
        assert_eq!(
            f.process_key(0x51, 0x0020_0000, false, false, true),
            (true, Some(("NumpadEqual", false, 0)))
        );

        assert_eq!(macos_nx_media_key_to_dom_code(16), Some("MediaPlayPause"));
        assert_eq!(macos_nx_media_key_to_dom_code(2), Some("BrightnessUp"));
        f.reset();
        assert!(!f.has_any_swallowed());
    }

    #[test]
    fn win_and_mac_filters_swallow_all_f1_through_f12_when_focused_only() {
        let mut wf = WinSystemKeyFilter::new();
        let win_f_keys: [(u32, &str); 12] = [
            (0x70, "F1"),
            (0x71, "F2"),
            (0x72, "F3"),
            (0x73, "F4"),
            (0x74, "F5"),
            (0x75, "F6"),
            (0x76, "F7"),
            (0x77, "F8"),
            (0x78, "F9"),
            (0x79, "F10"),
            (0x7A, "F11"),
            (0x7B, "F12"),
        ];
        for (vk, expected_code) in win_f_keys {
            assert!(wf.is_system_key_candidate(vk, 0, 0, 0));
            assert_eq!(wf.process_key(vk, 0, 0, 0, true, false), (false, None));
            assert_eq!(wf.process_key(vk, 0, 0, 0, false, false), (false, None));
            assert_eq!(
                wf.process_key(vk, 0, 0, 0, true, true),
                (true, Some((expected_code, false, 0)))
            );
            assert_eq!(
                wf.process_key(vk, 0, 0, 0, false, true),
                (true, Some((expected_code, false, 0)))
            );
        }
        // Normal typing keys must pass through unswallowed
        assert!(!wf.is_system_key_candidate(0x41, 0x1E, 0, 0));
        assert_eq!(wf.process_key(0x41, 0x1E, 0, 0, true, true), (false, None));
        assert_eq!(wf.process_key(0x41, 0x1E, 0, 0, false, true), (false, None));
        assert!(!wf.has_any_swallowed());

        let mut mf = MacSystemKeyFilter::new();
        let mac_f_keys: [(u16, &str); 12] = [
            (0x7A, "F1"),
            (0x78, "F2"),
            (0x63, "F3"),
            (0x76, "F4"),
            (0x60, "F5"),
            (0x61, "F6"),
            (0x62, "F7"),
            (0x64, "F8"),
            (0x65, "F9"),
            (0x6D, "F10"),
            (0x67, "F11"),
            (0x6F, "F12"),
        ];
        for (kc, expected_code) in mac_f_keys {
            assert_eq!(mf.process_key(kc, 0, true, false, false), (false, None));
            assert_eq!(mf.process_key(kc, 0, false, false, false), (false, None));
            assert_eq!(
                mf.process_key(kc, 0, true, false, true),
                (true, Some((expected_code, false, 0)))
            );
            assert_eq!(
                mf.process_key(kc, 0, false, false, true),
                (true, Some((expected_code, false, 0)))
            );
        }
        // Normal typing key `KeyA` (0x00) must NOT be swallowed
        assert_eq!(mf.process_key(0x00, 0, true, false, true), (false, None));
        assert_eq!(mf.process_key(0x00, 0, false, false, true), (false, None));
        assert!(!mf.has_any_swallowed());
    }

    #[test]
    fn mac_unfocused_command_and_local_monitor_dropped_arrow_keyup_recover_cleanly() {
        let mut f = MacSystemKeyFilter::new();

        // 1. User holds Left Command (`0x37`) while unfocused, then focus returns and stage resigns:
        //    un-swallowed `held_kcs` must be cleared by `drain_swallowed_releases()`.
        assert_eq!(
            f.process_key(0x37, 0x0010_0008, true, false, false),
            (false, None)
        );
        assert_eq!(f.drain_swallowed_releases(), Vec::new());

        // Next focused `Cmd + ArrowLeft` (`0x37` + `0x7B`) MUST swallow cleanly.
        assert_eq!(
            f.process_key(0x37, 0x0010_0008, true, false, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x7B, 0x0010_0008, true, false, true),
            (true, Some(("ArrowLeft", false, MOD_LWIN)))
        );

        // 2. Simulate AppKit local-monitor fallback dropping `ArrowLeft` KeyUp while Command is down:
        //    releasing `0x37` first drains `ArrowLeft`, then releases `MetaLeft`.
        assert_eq!(
            f.drain_swallowed_non_modifier_releases(),
            vec![("ArrowLeft", MOD_LWIN)]
        );
        assert_eq!(
            f.process_key(0x37, 0, false, false, true),
            (true, Some(("MetaLeft", false, 0)))
        );
        assert!(!f.has_any_swallowed());

        // Subsequent `Cmd + ArrowRight` (`0x7C`) must NOT be marked `repeat: true` or stuck.
        assert_eq!(
            f.process_key(0x37, 0x0010_0008, true, false, true),
            (true, Some(("MetaLeft", false, MOD_LWIN)))
        );
        assert_eq!(
            f.process_key(0x7C, 0x0010_0008, true, false, true),
            (true, Some(("ArrowRight", false, MOD_LWIN)))
        );
        assert_eq!(
            f.drain_swallowed_non_modifier_releases(),
            vec![("ArrowRight", MOD_LWIN)]
        );
        assert_eq!(
            f.process_key(0x37, 0, false, false, true),
            (true, Some(("MetaLeft", false, 0)))
        );
        assert!(!f.has_any_swallowed());
    }

    #[test]
    fn win_zero_delta_leak_detector_emits_once_after_two_consecutive_zero_delta_leaks() {
        let mut det = WinZeroDeltaLeakDetector::new();

        // Ignored when not reason=watchdog (3) / leak (4), hook inactive, or foreground doesn't match armed.
        assert!(!det.observe(1, true, true, 10));
        assert!(!det.observe(4, false, true, 10));
        assert!(!det.observe(4, true, false, 10));
        assert!(!det.observe(3, false, true, 10));

        // 1st leak sets baseline cb_count=10.
        assert!(!det.observe(4, true, true, 10));
        // 1st zero-delta leak (cb_count still 10).
        assert!(!det.observe(4, true, true, 10));
        // Callback progresses -> resets consecutive counter to new baseline 12.
        assert!(!det.observe(4, true, true, 12));
        // 1st zero-delta leak at 12.
        assert!(!det.observe(4, true, true, 12));
        // 2nd consecutive zero-delta leak at 12 -> emits warning once.
        assert!(det.observe(4, true, true, 12));
        // Subsequent zero-delta leaks do not re-emit.
        assert!(!det.observe(4, true, true, 12));

        // Watchdog (reason=3) also triggers the blocked-hook detector after two zero-delta ticks.
        let mut wd_det = WinZeroDeltaLeakDetector::new();
        assert!(!wd_det.observe(3, true, true, 0));
        assert!(!wd_det.observe(3, true, true, 0));
        assert!(wd_det.observe(3, true, true, 0));
        assert!(!wd_det.observe(3, true, true, 0));
    }

    #[test]
    fn watchdog_rearm_interval_backs_off_progressively() {
        assert_eq!(watchdog_rearm_interval_ms(0), 2_000);
        assert_eq!(watchdog_rearm_interval_ms(1), 8_000);
        assert_eq!(watchdog_rearm_interval_ms(2), 30_000);
        assert_eq!(watchdog_rearm_interval_ms(3), 120_000);
        assert_eq!(watchdog_rearm_interval_ms(99), 120_000);
    }

    #[test]
    fn win_capture_bare_modifiers_option_controls_ctrl_and_shift_interception() {
        // Default (`capture_bare_modifiers == false`) lets bare Ctrl, Shift, and CapsLock pass through locally.
        let mut f = WinSystemKeyFilter::new();
        assert!(!f.is_system_key_candidate(0xA2, 0x1D, 0, 0));
        assert!(!f.is_system_key_candidate(0xA3, 0x1D, LLKHF_EXTENDED, 0));
        assert!(!f.is_system_key_candidate(0xA0, 0x2A, 0, 0));
        assert!(!f.is_system_key_candidate(0xA1, 0x36, 0, 0));
        assert!(!f.is_system_key_candidate(0x14, 0x3A, 0, 0));
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, false, true), (false, None));
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0xA0, 0x2A, 0, 0, false, true), (false, None));
        assert_eq!(f.process_key(0x14, 0x3A, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0x14, 0x3A, 0, 0, false, true), (false, None));
        assert!(!f.has_any_swallowed());

        // With `capture_bare_modifiers == true`, bare Left/Right Ctrl, Shift & CapsLock are swallowed down+up.
        f.set_capture_bare_modifiers(true);
        assert!(f.is_system_key_candidate(0xA2, 0x1D, 0, 0));
        assert!(f.is_system_key_candidate(0xA3, 0x1D, LLKHF_EXTENDED, 0));
        assert!(f.is_system_key_candidate(0xA0, 0x2A, 0, 0));
        assert!(f.is_system_key_candidate(0xA1, 0x36, 0, 0));
        assert!(f.is_system_key_candidate(0x14, 0x3A, 0, 0));

        assert_eq!(
            f.process_key(0x14, 0x3A, 0, 0, true, true),
            (true, Some(("CapsLock", false, 0)))
        );
        assert_eq!(
            f.process_key(0x14, 0x3A, 0, 0, false, true),
            (true, Some(("CapsLock", false, 0)))
        );

        assert_eq!(
            f.process_key(0xA2, 0x1D, 0, 0, true, true),
            (true, Some(("ControlLeft", false, MOD_LCTRL)))
        );
        assert_eq!(
            f.process_key(0xA2, 0x1D, 0, 0, false, true),
            (true, Some(("ControlLeft", false, 0)))
        );

        assert_eq!(
            f.process_key(0xA3, 0x1D, LLKHF_EXTENDED, 0, true, true),
            (true, Some(("ControlRight", false, MOD_RCTRL)))
        );
        assert_eq!(
            f.process_key(0xA3, 0x1D, LLKHF_EXTENDED, 0, false, true),
            (true, Some(("ControlRight", false, 0)))
        );

        assert_eq!(
            f.process_key(0xA0, 0x2A, 0, 0, true, true),
            (true, Some(("ShiftLeft", false, MOD_LSHIFT)))
        );
        assert_eq!(
            f.process_key(0xA0, 0x2A, 0, 0, false, true),
            (true, Some(("ShiftLeft", false, 0)))
        );

        assert_eq!(
            f.process_key(0xA1, 0x36, 0, 0, true, true),
            (true, Some(("ShiftRight", false, MOD_RSHIFT)))
        );
        assert_eq!(
            f.process_key(0xA1, 0x36, 0, 0, false, true),
            (true, Some(("ShiftRight", false, 0)))
        );
        assert!(!f.has_any_swallowed());

        // Stale GetAsyncKeyState after a swallowed release must NOT resurrect MOD_LCTRL or break next press.
        f.reconcile_os_modifiers(MOD_LCTRL);
        assert_eq!(f.phys_mods, 0);
        assert_eq!(f.process_key(0x46, 0x21, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0x46, 0x21, 0, 0, false, true), (false, None));

        // Key held before focus entry (`stage_focused == false`) must NOT swallow mid-hold repeats.
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, true, false), (false, None));
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0xA2, 0x1D, 0, 0, false, true), (false, None));
        assert!(!f.has_any_swallowed());
        assert_eq!(f.phys_mods, 0);
    }

    #[test]
    fn mac_capture_bare_modifiers_option_controls_ctrl_shift_and_capslock_passthrough() {
        let mut f = MacSystemKeyFilter::new();
        // Default: bare ControlLeft (0x3B), ShiftLeft (0x38), and CapsLock (0x39) pass through locally.
        assert_eq!(f.process_key(0x3B, 0x0004_0000, true, false, true), (false, None));
        assert_eq!(f.process_key(0x3B, 0, false, false, true), (false, None));
        assert_eq!(f.process_key(0x38, 0x0002_0000, true, false, true), (false, None));
        assert_eq!(f.process_key(0x38, 0, false, false, true), (false, None));
        assert_eq!(f.process_key(0x39, 0x0001_0000, true, false, true), (false, None));
        assert!(!f.has_any_swallowed());

        // Enabled: bare Ctrl, Shift, and CapsLock are swallowed and forwarded.
        f.set_capture_bare_modifiers(true);
        assert_eq!(
            f.process_key(0x3B, 0x0004_0000, true, false, true),
            (true, Some(("ControlLeft", false, MOD_LCTRL)))
        );
        assert_eq!(
            f.process_key(0x3B, 0, false, false, true),
            (true, Some(("ControlLeft", false, 0)))
        );
        assert_eq!(
            f.process_key(0x38, 0x0002_0000, true, false, true),
            (true, Some(("ShiftLeft", false, MOD_LSHIFT)))
        );
        assert_eq!(
            f.process_key(0x38, 0, false, false, true),
            (true, Some(("ShiftLeft", false, 0)))
        );
        assert_eq!(
            f.process_key(0x39, 0x0001_0000, true, false, true),
            (true, Some(("CapsLock", false, 0)))
        );
        assert_eq!(
            f.process_key(0x39, 0, false, false, true),
            (true, Some(("CapsLock", false, 0)))
        );
        assert!(!f.has_any_swallowed());
    }

    #[test]
    fn mac_option_plus_space_swallowed_and_paired_cleanly() {
        let mut f = MacSystemKeyFilter::new();
        // Press Option/AltLeft (0x3A) -> local pass-through, tracked in phys_mods
        assert_eq!(f.process_key(0x3A, 0x0008_0000, true, false, true), (false, None));
        // Press Space (0x31) with Alt held -> swallowed and emitted so remote uTools receives Alt+Space
        assert_eq!(
            f.process_key(0x31, 0x0008_0000, true, false, true),
            (true, Some(("Space", false, MOD_LALT)))
        );
        // Release Space -> swallowed and emitted
        assert_eq!(
            f.process_key(0x31, 0x0008_0000, false, false, true),
            (true, Some(("Space", false, MOD_LALT)))
        );
        // Release Option -> local pass-through
        assert_eq!(f.process_key(0x3A, 0, false, false, true), (false, None));
        assert!(!f.has_any_swallowed());
        assert_eq!(f.phys_mods, 0);
    }

    #[test]
    fn win_stale_unswallowed_tab_from_alt_tab_entry_self_heals_for_next_alt_tab() {
        let mut f = WinSystemKeyFilter::new();
        // User enters KuKu Remote via Alt+Tab (initial downs occur while unfocused):
        assert_eq!(f.process_key(0xA4, 0x38, 0, 0, true, false), (false, None));
        assert_eq!(
            f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, 0, true, false),
            (false, None)
        );
        // Simulate UIPI dropping both WM_KEYUPs while DWM Task Switcher owned foreground.
        // KeyA (0x41) is pressed while unfocused and remains genuinely held, while Alt/Tab are up:
        assert_eq!(f.process_key(0x41, 0x1E, 0, 0, true, false), (false, None));
        f.reconcile_os_modifiers(0);
        f.reconcile_unswallowed_held_keys(|vk| vk == 0x41);

        // Actually-held KeyA stays held (auto-repeat is not lost):
        assert!(WinSystemKeyFilter::is_bit_set(&f.held_vks, 0x41));
        assert!(!WinSystemKeyFilter::is_bit_set(&f.held_vks, 0x09));
        assert!(!WinSystemKeyFilter::is_bit_set(&f.held_vks, 0xA4));
        assert_eq!(f.phys_mods, 0);

        // Next focused Alt+Tab down/up MUST be swallowed and emitted cleanly!
        assert_eq!(
            f.process_key(0xA4, 0x38, 0, 0, true, true),
            (true, Some(("AltLeft", false, MOD_LALT)))
        );
        assert_eq!(
            f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, 0, true, true),
            (true, Some(("Tab", false, MOD_LALT)))
        );
        assert_eq!(
            f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, 0, false, true),
            (true, Some(("Tab", false, MOD_LALT)))
        );
        assert_eq!(
            f.process_key(0xA4, 0x38, 0, 0, false, true),
            (true, Some(("AltLeft", false, 0)))
        );
        assert!(!f.has_any_swallowed());
        assert_eq!(f.phys_mods, 0);
    }

    #[test]
    fn win_llkhf_altdown_swallows_alt_tab_even_if_phys_mods_lost_alt() {
        let mut f = WinSystemKeyFilter::new();
        assert_eq!(f.phys_mods, 0);
        assert!(f.is_system_key_candidate(0x09, 0x0F, LLKHF_ALTDOWN, 0));
        assert_eq!(
            f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, 0, true, true),
            (true, Some(("Tab", false, MOD_LALT)))
        );
        // Must NOT leave a phantom MOD_LALT stuck in phys_mods after release!
        assert_eq!(f.phys_mods, 0);
        assert_eq!(
            f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, 0, false, true),
            (true, Some(("Tab", false, 0)))
        );
        assert!(!f.has_any_swallowed());
        assert_eq!(f.phys_mods, 0);
    }

    #[test]
    fn win_routine_fullscreen_refresh_preserves_active_swallowed_alt_while_stale_or_leak_reconciles() {
        // Nothing swallowed -> always reconcile.
        assert!(should_reconcile_swallowed_on_refresh(1, false, 10, 1_000, 1_100));
        assert!(should_reconcile_swallowed_on_refresh(2, false, 10, 1_000, 1_100));
        // Routine focus (1) / fullscreen (2) refresh while hook is actively alive -> preserve swallowed keys.
        assert!(!should_reconcile_swallowed_on_refresh(1, true, 10, 1_000, 2_499));
        assert!(!should_reconcile_swallowed_on_refresh(2, true, 10, 1_000, 2_499));
        // Hook liveness stale -> reconcile even for focus/fullscreen.
        assert!(should_reconcile_swallowed_on_refresh(1, true, 10, 1_000, 2_500));
        assert!(should_reconcile_swallowed_on_refresh(2, true, 0, 0, 100));
        // Watchdog (3) / leak (4) -> always reconcile.
        assert!(should_reconcile_swallowed_on_refresh(3, true, 10, 1_000, 1_100));
        assert!(should_reconcile_swallowed_on_refresh(4, true, 10, 1_000, 1_100));
    }

    #[test]
    fn mac_cg_tap_swallows_option_tab_and_option_shift_tab_with_held_alt() {
        let mut f = MacSystemKeyFilter::new();
        // Option (0x3A) down -> not swallowed itself, updates phys_mods.
        assert_eq!(f.process_key(0x3A, 0x0008_0000, true, false, true), (false, None));
        // Option+Tab (0x30) down/up -> swallowed!
        assert_eq!(
            f.process_key(0x30, 0x0008_0000, true, false, true),
            (true, Some(("Tab", false, MOD_LALT)))
        );
        assert_eq!(
            f.process_key(0x30, 0x0008_0000, false, false, true),
            (true, Some(("Tab", false, MOD_LALT)))
        );
        // Second Tab tap while Option still held -> swallowed again!
        assert_eq!(
            f.process_key(0x30, 0x0008_0000, true, false, true),
            (true, Some(("Tab", false, MOD_LALT)))
        );
        assert_eq!(
            f.process_key(0x30, 0x0008_0000, false, false, true),
            (true, Some(("Tab", false, MOD_LALT)))
        );
        // Option+Shift+Tab -> swallowed with MOD_LALT | MOD_LSHIFT!
        assert_eq!(
            f.process_key(0x38, 0x000A_0000, true, false, true),
            (false, None)
        );
        assert_eq!(
            f.process_key(0x30, 0x000A_0000, true, false, true),
            (true, Some(("Tab", false, MOD_LALT | MOD_LSHIFT)))
        );
        assert_eq!(
            f.process_key(0x30, 0x000A_0000, false, false, true),
            (true, Some(("Tab", false, MOD_LALT | MOD_LSHIFT)))
        );
        assert_eq!(
            f.process_key(0x38, 0x0008_0000, false, false, true),
            (false, None)
        );
        // Option up -> clears MOD_LALT cleanly.
        assert_eq!(f.process_key(0x3A, 0, false, false, true), (false, None));
        assert_eq!(f.phys_mods, 0);
    }

    #[test]
    fn win_self_injected_helper_distinguishes_kuku_sendinput_from_oem() {
        assert!(is_self_injected_kuku_key(
            LLKHF_INJECTED,
            KUKU_SYNTHETIC_WIN_EXTRA_INFO
        ));
        assert!(is_self_injected_kuku_key(
            LLKHF_LOWER_IL_INJECTED,
            KUKU_SYNTHETIC_WIN_EXTRA_INFO
        ));
        assert!(!is_self_injected_kuku_key(LLKHF_INJECTED, 0));
        assert!(!is_self_injected_kuku_key(0, KUKU_SYNTHETIC_WIN_EXTRA_INFO));
        assert!(!is_self_injected_kuku_key(0, 0));
    }

    #[test]
    fn win_nohotkeys_disabled_while_hook_installed_and_hmod_alternates_on_retry() {
        assert!(!should_register_raw_input_nohotkeys(true));
        assert!(should_register_raw_input_nohotkeys(false));

        assert!(!should_prefer_null_hmod_on_hook_retry(0));
        assert!(should_prefer_null_hmod_on_hook_retry(1));
        assert!(!should_prefer_null_hmod_on_hook_retry(2));
        assert!(should_prefer_null_hmod_on_hook_retry(3));

        assert!(should_reset_watchdog_streak_on_arm(true, false));
        assert!(!should_reset_watchdog_streak_on_arm(true, true));
        assert!(!should_reset_watchdog_streak_on_arm(false, false));

        assert!(should_advance_leak_zero_delta_streak(4, true, u64::MAX, 0));
        assert!(should_advance_leak_zero_delta_streak(4, true, 12, 12));
        assert!(!should_advance_leak_zero_delta_streak(4, true, 12, 15));
        assert!(!should_advance_leak_zero_delta_streak(4, false, 12, 12));
        assert!(!should_advance_leak_zero_delta_streak(3, true, 12, 12));
    }

    #[test]
    fn win_watchdog_streak_on_focus_resets_only_when_fg_callbacks_resume() {
        // Before watchdog has sampled (sentinel u64::MAX), streak is already 0 -> no-op.
        assert!(!should_reset_watchdog_streak_on_focus(0, u64::MAX));
        assert!(!should_reset_watchdog_streak_on_focus(42, u64::MAX));
        // Focus bounced back from Alt+Tab with no new foreground callbacks -> preserve streak.
        assert!(!should_reset_watchdog_streak_on_focus(0, 0));
        assert!(!should_reset_watchdog_streak_on_focus(5, 5));
        assert!(!should_reset_watchdog_streak_on_focus(4, 5));
        // Foreground callbacks genuinely resumed -> safe to clear streak.
        assert!(should_reset_watchdog_streak_on_focus(1, 0));
        assert!(should_reset_watchdog_streak_on_focus(6, 5));
    }

    #[test]
    fn win_zero_delta_detector_triggers_on_frozen_fg_count_and_recovers_on_advance() {
        let mut det = WinZeroDeltaLeakDetector::new();
        // Global callbacks may advance (e.g., unfocused Alt+Tab), while fg_cb_count stays frozen at 3.
        assert!(!det.observe(3, true, true, 3));
        assert!(!det.observe(3, true, true, 3));
        assert!(det.observe(3, true, true, 3));
        // Once warned, further flat samples do not re-fire.
        assert!(!det.observe(3, true, true, 3));
        // Fresh detector observing fg_cb_count advancing recovers without warning.
        let mut recovering = WinZeroDeltaLeakDetector::new();
        assert!(!recovering.observe(3, true, true, 3));
        assert!(!recovering.observe(3, true, true, 3));
        assert!(!recovering.observe(3, true, true, 4));
        assert!(!recovering.observe(3, true, true, 4));
    }

}
