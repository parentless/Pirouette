//! The two global hotkeys. Windows gives a shortcut to one app only: whoever
//! registered it first. One that's already gone is watched for with raw input
//! instead, which reports every key press no matter whose hotkey it is. Unlike
//! a keyboard hook, raw input is a copy: no key waits for this app, so typing
//! and games feel no different. It's only switched on when it's needed.

use crate::prelude::*;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    RegisterHotKey, UnregisterHotKey, VK_CONTROL, VK_LWIN, VK_MENU, VK_NUMLOCK, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{RI_KEY_BREAK, RI_KEY_E0};

use crate::clock::{self, SECOND};
use crate::config::Config;

pub const SAVE: i32 = 1;
pub const RECORD: i32 = 2;

/// Modifier flags and virtual key code; key 0 = no hotkey.
pub type Keys = (u32, u32);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Hold {
    /// Not asked for, or let go of for now.
    #[default]
    Off,
    /// Windows gave it to us.
    Ours,
    /// Another app has it. It works anyway, but that app reacts as well.
    Shared,
    /// Another app has it, and there was no way around that.
    Refused,
}

/// Where a key that's held down repeats at the latest. Windows' slowest
/// setting waits a second before the first repeat.
const REPEATS_WITHIN: i64 = SECOND * 5 / 4;

#[derive(Default)]
pub struct Hotkeys {
    keys: [Keys; 2],
    hold: [Hold; 2],
    /// Raw input is switched on.
    watching: bool,
    /// The key that last went down, and when that was last heard of.
    down: Option<(u32, i64)>,
}

impl Hotkeys {
    /// Ask Windows for both hotkeys.
    pub fn take(&mut self, hwnd: HWND, cfg: &Config) {
        self.release(hwnd);
        self.keys = [(cfg.hotkey_modifiers, cfg.hotkey_key), (cfg.record_hotkey_modifiers, cfg.record_hotkey_key)];
        for (i, id) in [SAVE, RECORD].into_iter().enumerate() {
            let (modifiers, key) = self.keys[i];
            self.hold[i] = if key == 0 {
                Hold::Off
            } else if unsafe { RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT, key) }.is_ok() {
                Hold::Ours
            } else {
                Hold::Shared
            };
        }
        if self.hold.contains(&Hold::Shared) {
            self.watching = watch_keyboard(hwnd, true);
            if !self.watching {
                self.hold.iter_mut().filter(|h| **h == Hold::Shared).for_each(|h| *h = Hold::Refused);
            }
        }
    }

    pub fn release(&mut self, hwnd: HWND) {
        for id in [SAVE, RECORD] {
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
        }
        if core::mem::take(&mut self.watching) {
            watch_keyboard(hwnd, false);
        }
        self.hold = Default::default();
        self.down = None;
    }

    /// The hotkeys that aren't entirely ours.
    pub fn with(&self, hold: Hold) -> Vec<Keys> {
        self.keys.iter().zip(self.hold).filter(|(_, h)| *h == hold).map(|(k, _)| *k).collect()
    }

    /// For WM_INPUT: the hotkey that was just pressed, if any.
    pub fn on_raw_input(&mut self, lparam: LPARAM) -> Option<i32> {
        let (vk, up) = read_key(lparam)?;
        self.on_key(vk, up, clock::now(), held_modifiers)
    }

    fn on_key(&mut self, vk: u32, up: bool, now: i64, held: impl FnOnce() -> u32) -> Option<i32> {
        if up {
            if self.down.is_some_and(|(key, _)| key == vk) {
                self.down = None;
            }
            return None;
        }
        // A release can go unheard, say when an app running as administrator
        // comes to the front, so an old press doesn't count as still held.
        let repeat = self.down.is_some_and(|(key, at)| key == vk && now - at < REPEATS_WITHIN);
        self.down = Some((vk, now));
        if repeat || !self.keys.iter().any(|k| k.1 == vk) {
            return None;
        }
        let pressed = (held(), vk);
        let i = (0..2).find(|&i| self.hold[i] == Hold::Shared && self.keys[i] == pressed)?;
        Some([SAVE, RECORD][i])
    }
}

fn watch_keyboard(hwnd: HWND, on: bool) -> bool {
    let device = RAWINPUTDEVICE {
        usUsagePage: 1, // generic desktop controls
        usUsage: 6,     // keyboard
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE } as RAWINPUTDEVICE_FLAGS,
        hwndTarget: if on { hwnd } else { HWND::default() },
    };
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }.is_ok()
}

/// The key a WM_INPUT is about, and whether it went up.
fn read_key(lparam: LPARAM) -> Option<(u32, bool)> {
    let mut input = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let key = unsafe {
        let n = GetRawInputData(
            HRAWINPUT(lparam.0 as _),
            RID_INPUT,
            Some(&mut input as *mut RAWINPUT as _),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if n == u32::MAX || n == 0 || input.header.dwType != RIM_TYPEKEYBOARD.0 {
            return None;
        }
        input.data.keyboard
    };
    let flags = key.Flags as u32;
    let num_lock = unsafe { GetKeyState(VK_NUMLOCK.0 as i32) } & 1 != 0;
    Some((as_hotkey(key.VKey as u32, flags & RI_KEY_E0 != 0, num_lock), flags & RI_KEY_BREAK != 0))
}

/// Raw input calls the number pad's keys Home, Up and so on, whether Num Lock
/// is on or not. The real ones have the "extended" mark.
fn as_hotkey(vk: u32, extended: bool, num_lock: bool) -> u32 {
    if extended || !num_lock {
        return vk;
    }
    match vk {
        0x2d => 0x60, // Insert, 0
        0x23 => 0x61, // End, 1
        0x28 => 0x62, // Down, 2
        0x22 => 0x63, // Page Down, 3
        0x25 => 0x64, // Left, 4
        0x0c => 0x65, // Clear, 5
        0x27 => 0x66, // Right, 6
        0x24 => 0x67, // Home, 7
        0x26 => 0x68, // Up, 8
        0x21 => 0x69, // Page Up, 9
        0x2e => 0x6e, // Delete, the decimal point
        _ => vk,
    }
}

fn held_modifiers() -> u32 {
    [(VK_MENU, MOD_ALT), (VK_CONTROL, MOD_CONTROL), (VK_SHIFT, MOD_SHIFT), (VK_LWIN, MOD_WIN), (VK_RWIN, MOD_WIN)]
        .into_iter()
        .filter(|(vk, _)| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0)
        .fold(0, |all, (_, flag)| all | flag.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BACKSLASH: u32 = 0xdc;
    const CTRL: u32 = MOD_CONTROL.0;

    fn shared() -> Hotkeys {
        Hotkeys { keys: [(CTRL, BACKSLASH), (0, 0x78)], hold: [Hold::Shared, Hold::Ours], ..Default::default() }
    }

    #[test]
    fn a_shared_hotkey_works_once_per_press() {
        let mut h = shared();
        let ms = SECOND / 1000;
        assert_eq!(h.on_key(BACKSLASH, false, 0, || CTRL), Some(SAVE));
        // Held down: repeats.
        assert_eq!(h.on_key(BACKSLASH, false, 1000 * ms, || CTRL), None);
        assert_eq!(h.on_key(BACKSLASH, false, 1033 * ms, || CTRL), None);
        assert_eq!(h.on_key(BACKSLASH, true, 1050 * ms, || CTRL), None);
        assert_eq!(h.on_key(BACKSLASH, false, 1100 * ms, || CTRL), Some(SAVE));
        // The release went missing; much later it's a new press.
        assert_eq!(h.on_key(BACKSLASH, false, 9000 * ms, || CTRL), Some(SAVE));
    }

    #[test]
    fn modifiers_have_to_match() {
        let mut h = shared();
        for held in [0, MOD_ALT.0, CTRL | MOD_SHIFT.0] {
            assert_eq!(h.on_key(BACKSLASH, false, 0, || held), None);
            h.on_key(BACKSLASH, true, 0, || held);
        }
        // Windows sends this one itself.
        assert_eq!(h.on_key(0x78, false, 0, || 0), None);
        assert_eq!(h.with(Hold::Shared), [(CTRL, BACKSLASH)]);
    }

    #[test]
    fn the_number_pad_is_told_apart() {
        assert_eq!(as_hotkey(0x24, false, true), 0x67);
        assert_eq!(as_hotkey(0x24, false, false), 0x24);
        assert_eq!(as_hotkey(0x24, true, true), 0x24);
        assert_eq!(as_hotkey(BACKSLASH, false, true), BACKSLASH);
    }

    /// Two windows after the same shortcut, as when another app has it.
    #[test]
    fn a_taken_hotkey_is_shared() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::w;
        let window = || unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_OVERLAPPED, 0, 0, 0, 0, None, None, None, None).unwrap()
        };
        let (other, ours) = (window(), window());
        // A combination nothing else would have.
        let key = 0x86; // F23
        let modifiers = MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0;
        unsafe { RegisterHotKey(Some(other), 1, HOT_KEY_MODIFIERS(modifiers), key).unwrap() };
        let cfg = Config { hotkey_modifiers: modifiers, hotkey_key: key, record_hotkey_key: 0, ..Default::default() };
        let mut h = Hotkeys::default();
        h.take(ours, &cfg);
        assert_eq!(h.hold, [Hold::Shared, Hold::Off]);
        unsafe { UnregisterHotKey(Some(other), 1).unwrap() };
        h.take(ours, &cfg);
        assert_eq!(h.hold, [Hold::Ours, Hold::Off]);
        assert!(!h.watching);
        h.release(ours);
        unsafe {
            let _ = DestroyWindow(other);
            let _ = DestroyWindow(ours);
        }
    }
}
