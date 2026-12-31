//! The global hotkeys. They have to work whatever other apps do with the
//! same keys, so there are three ways to hear a press, and the first one counts:
//!
//! 1. Windows' own hotkeys. It gives a shortcut to one app only, whoever asked
//!    first, but it works even while an app running as administrator is in front.
//! 2. Raw input: a copy of every key press, no matter whose hotkey it is. No
//!    key waits for it.
//! 3. A keyboard hook, for apps that swallow a key with a hook of their own
//!    before Windows gets to 1 and 2. The hook set last is asked first, so ours
//!    is set the moment the hotkey's modifiers are held, and gone once they
//!    aren't. Keys do wait for a hook, so it's never there for normal typing or
//!    playing, and it runs on a thread that does nothing else.
//!
//! While an app running as administrator is in front, 2 and 3 hear nothing. For
//! those there's a helper with the same listener and more rights: see admin.rs.

use crate::prelude::*;

use alloc::sync::Arc;
use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, GetCurrentThreadId, INFINITE, SetEvent, SetThreadPriority,
    THREAD_PRIORITY_TIME_CRITICAL, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, HC_ACTION, HHOOK, HWND_MESSAGE,
    KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_UP, MSG, PostMessageW, PostThreadMessageW, RI_KEY_BREAK, RI_KEY_E0,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_INPUT, WM_QUIT,
};
use windows::core::w;

use crate::clock::{self, SECOND};
use crate::config::Config;
use crate::log;
use crate::rt::{UiCell, thread};

pub const SAVE: i32 = 1;
pub const RECORD: i32 = 2;
pub const SHOT_SCREEN: i32 = 3;
pub const SHOT_WINDOW: i32 = 4;
pub const SHOT_PICK: i32 = 5;

const COUNT: usize = 5;
/// Two set to the same keys: the first one gets them.
const ALL: [i32; COUNT] = [SAVE, RECORD, SHOT_SCREEN, SHOT_WINDOW, SHOT_PICK];

/// For the log.
pub fn name(id: i32) -> &'static str {
    match id {
        SAVE => "save",
        RECORD => "record",
        SHOT_SCREEN => "full screen shot",
        SHOT_WINDOW => "window shot",
        _ => "pick",
    }
}

/// The keys of each, in the order of `ALL`.
pub fn chosen(cfg: &Config) -> [Keys; COUNT] {
    let shot = |modifiers, key| if cfg.screenshots { (modifiers, key) } else { (0, 0) };
    [
        (cfg.hotkey_modifiers, cfg.hotkey_key),
        (cfg.record_hotkey_modifiers, cfg.record_hotkey_key),
        shot(cfg.shot_screen_modifiers, cfg.shot_screen_key),
        shot(cfg.shot_window_modifiers, cfg.shot_window_key),
        shot(cfg.shot_pick_modifiers, cfg.shot_pick_key),
    ]
}

/// Posted to the app's window when the listening thread hears a hotkey:
/// which one (wparam), and whether the hook did (lparam 1) or raw input (0).
pub const WM_HEARD: u32 = WM_APP + 5;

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

/// The same press, heard in two ways, arrives this close together (ms). Another
/// app's hook may hold a key up for a while before Windows gets it.
const SAME_PRESS: u32 = 500;

#[derive(Default)]
pub struct Hotkeys {
    keys: [Keys; COUNT],
    hold: [Hold; COUNT],
    /// When each was last pressed, by its message's time.
    pressed: [Option<u32>; COUNT],
    listener: Option<Listener>,
}

impl Hotkeys {
    /// Ask Windows for the hotkeys, and listen for them as well.
    pub fn take(&mut self, hwnd: HWND, cfg: &Config) {
        self.release(hwnd);
        self.keys = chosen(cfg);
        if self.keys.iter().all(|k| k.1 == 0) {
            return;
        }
        self.listener = Listener::start(hwnd, self.keys.to_vec());
        if self.listener.is_none() {
            log!("couldn't listen to the keyboard, so another app can keep a hotkey from working");
        }
        for (i, id) in ALL.into_iter().enumerate() {
            let (modifiers, key) = self.keys[i];
            let twice = self.keys[..i].contains(&self.keys[i]);
            self.hold[i] = if key == 0 || twice {
                Hold::Off
            } else if unsafe { RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT, key) }.is_ok() {
                Hold::Ours
            } else if self.listener.is_some() {
                Hold::Shared
            } else {
                Hold::Refused
            };
        }
    }

    pub fn release(&mut self, hwnd: HWND) {
        for id in ALL {
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
        }
        self.listener = None;
        self.hold = Default::default();
    }

    /// The hotkeys held that way.
    pub fn with(&self, hold: Hold) -> Vec<Keys> {
        self.keys.iter().zip(self.hold).filter(|(_, h)| *h == hold).map(|(k, _)| *k).collect()
    }

    /// For WM_HOTKEY and WM_HEARD: whether this is a new press, rather than one
    /// that was already heard another way. `time` is the message's, in ms.
    pub fn is_new(&mut self, id: i32, time: u32) -> bool {
        let Some(i) = ALL.iter().position(|k| *k == id) else { return false };
        // Let go of since, with the message already on its way.
        if self.hold[i] == Hold::Off {
            return false;
        }
        // Either can carry the earlier time.
        if self.pressed[i].is_some_and(|t| (time.wrapping_sub(t) as i32).unsigned_abs() < SAME_PRESS) {
            return false;
        }
        self.pressed[i] = Some(time);
        true
    }
}

/// The thread behind raw input and the hook. Ends when dropped.
pub struct Listener {
    thread: Option<thread::JoinHandle>,
    id: u32,
}

impl Listener {
    /// `app` gets a WM_HEARD for each press, with the key's place in `keys`,
    /// counted from 1. For ours, that's what `ALL` has.
    pub fn start(app: HWND, keys: Vec<Keys>) -> Option<Self> {
        let listening = Arc::new(AtomicBool::new(false));
        let id = Arc::new(AtomicU32::new(0));
        let ready = unsafe { CreateEventW(None, true, false, None) }.ok()?;
        let (app, event) = (app.0 as usize, ready.0 as usize);
        let thread = thread::spawn("hotkeys", {
            let (listening, id) = (listening.clone(), id.clone());
            move || {
                listen(HWND(app as _), keys, |ok| {
                    id.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
                    listening.store(ok, Ordering::Release);
                    let _ = unsafe { SetEvent(HANDLE(event as _)) };
                })
            }
        });
        unsafe {
            WaitForSingleObject(ready, INFINITE);
            let _ = CloseHandle(ready);
        }
        let ok = listening.load(Ordering::Acquire);
        // Without raw input the thread has ended by itself.
        ok.then(|| Self { thread: Some(thread), id: id.load(Ordering::Relaxed) })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let asked = unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok();
        if let Some(thread) = self.thread.take().filter(|_| asked) {
            thread.join();
        }
    }
}

fn listen(app: HWND, keys: Vec<Keys>, ready: impl FnOnce(bool)) {
    // Keys wait for the hook, so nothing may keep it from running, a busy game
    // included. It only ever has a few microseconds of work.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    let window = unsafe {
        let (class, none) = (w!("STATIC"), w!(""));
        CreateWindowExW(WINDOW_EX_STYLE(0), class, none, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)
    };
    let window = window.unwrap_or_default();
    if window.is_invalid() || !watch_keyboard(window, true) {
        if !window.is_invalid() {
            let _ = unsafe { DestroyWindow(window) };
        }
        return ready(false);
    }
    EAR.with(|e| *e.borrow_mut() = Some(Ear { app, keys: keys.clone(), down: None }));
    ready(true);

    let mut hook: Option<HHOOK> = None;
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_INPUT
            && let Some(key) = read_key(msg.lParam)
        {
            hear(key, false);
            match (wants_hook(&keys, held_after(key)), hook) {
                (true, None) => {
                    let set = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_hook), None, 0) };
                    hook = set.inspect_err(|e| log!("no keyboard hook: {e}")).ok();
                }
                (false, Some(h)) => {
                    let _ = unsafe { UnhookWindowsHookEx(h) };
                    hook = None;
                }
                _ => {}
            }
        }
        // Windows cleans up after WM_INPUT in here.
        unsafe { DispatchMessageW(&msg) };
    }

    if let Some(h) = hook {
        let _ = unsafe { UnhookWindowsHookEx(h) };
    }
    watch_keyboard(window, false);
    let _ = unsafe { DestroyWindow(window) };
    EAR.with(|e| *e.borrow_mut() = None);
}

/// A key press or release, from raw input or the hook.
#[derive(Clone, Copy)]
struct Key {
    vk: u32,
    /// Has a twin on the number pad, and isn't that one.
    extended: bool,
    up: bool,
}

struct Ear {
    app: HWND,
    keys: Vec<Keys>,
    /// The key that last went down, and when that was last heard of.
    down: Option<(u32, i64)>,
}

/// Only the listening thread touches it; Windows runs the hook there too.
static EAR: UiCell<RefCell<Option<Ear>>> = UiCell::new(RefCell::new(None));

fn hear(key: Key, hook: bool) {
    EAR.with(|e| {
        let Ok(mut ear) = e.try_borrow_mut() else { return };
        let Some(ear) = ear.as_mut() else { return };
        if let Some(id) = ear.on_key(key, clock::now(), held_modifiers) {
            let _ = unsafe { PostMessageW(Some(ear.app), WM_HEARD, WPARAM(id as usize), LPARAM(hook as isize)) };
        }
    });
}

unsafe extern "system" fn on_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let (up, extended) = (key.flags.contains(LLKHF_UP), key.flags.contains(LLKHF_EXTENDED));
        hear(Key { vk: key.vkCode, extended, up }, true);
    }
    // Only listening: every other app still gets the key.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

impl Ear {
    /// The hotkey that was just pressed, if any.
    fn on_key(&mut self, key: Key, now: i64, held: impl FnOnce() -> u32) -> Option<i32> {
        let vk = self.number_pad(key);
        if key.up {
            if self.down.is_some_and(|(key, _)| key == vk) {
                self.down = None;
            }
            return None;
        }
        // A release can go unheard, say when an app running as administrator
        // comes to the front, so an old press doesn't count as still held.
        let repeat = self.down.is_some_and(|(key, at)| key == vk && now - at < REPEATS_WITHIN);
        self.down = Some((vk, now));
        if vk == 0 || repeat || !self.keys.iter().any(|k| k.1 == vk) {
            return None;
        }
        let held = held();
        // Shift is often held in a game, to run, and shouldn't get in the way.
        let find = |held| self.keys.iter().position(|k| *k == (held, vk));
        let i = find(held).or_else(|| find(held & !MOD_SHIFT.0))?;
        Some(i as i32 + 1)
    }

    /// Raw input calls the number pad's keys Home, Up and so on, whether Num
    /// Lock is on or not. The real ones have the "extended" mark.
    fn number_pad(&self, Key { vk, extended, .. }: Key) -> u32 {
        let number = match vk {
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
            _ => return vk,
        };
        if !extended && self.keys.iter().any(|k| k.1 == number) { number } else { vk }
    }
}

/// Whether everything a hotkey needs held is, so its key may be next.
fn wants_hook(keys: &[Keys], held: u32) -> bool {
    keys.iter().any(|(modifiers, key)| *key != 0 && *modifiers != 0 && held & modifiers == *modifiers)
}

/// The modifiers held once `key` has gone down or up: Windows may not have
/// counted it yet.
fn held_after(key: Key) -> u32 {
    let flag = match key.vk {
        0x10 | 0xa0 | 0xa1 => MOD_SHIFT.0,
        0x11 | 0xa2 | 0xa3 => MOD_CONTROL.0,
        0x12 | 0xa4 | 0xa5 => MOD_ALT.0,
        0x5b | 0x5c => MOD_WIN.0,
        _ => 0,
    };
    if key.up { held_modifiers() & !flag } else { held_modifiers() | flag }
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

/// The key a WM_INPUT is about.
fn read_key(lparam: LPARAM) -> Option<Key> {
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
    Some(Key { vk: key.VKey as u32, extended: flags & RI_KEY_E0 != 0, up: flags & RI_KEY_BREAK != 0 })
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
    use std::io::Write;
    use std::time::{Duration, Instant};

    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const BACKSLASH: u32 = 0xdc;
    const CTRL: u32 = MOD_CONTROL.0;
    const SHIFT: u32 = MOD_SHIFT.0;
    const MS: i64 = SECOND / 1000;

    // Raw input goes to one window per process, and which keys are heard
    // depends on the window in front, so these tests take turns with those
    // that open windows.
    use crate::pick::tests::DESKTOP as KEYBOARD;

    /// The first two hotkeys, without the ones for screenshots.
    fn ear(two: [Keys; 2]) -> Ear {
        Ear { app: HWND::default(), keys: two.to_vec(), down: None }
    }

    fn down(vk: u32) -> Key {
        Key { vk, extended: false, up: false }
    }

    fn up(vk: u32) -> Key {
        Key { up: true, ..down(vk) }
    }

    #[test]
    fn a_hotkey_works_once_per_press() {
        let mut e = ear([(CTRL, BACKSLASH), (0, 0x78)]);
        assert_eq!(e.on_key(down(BACKSLASH), 0, || CTRL), Some(SAVE));
        // The hook heard it first, now raw input does.
        assert_eq!(e.on_key(down(BACKSLASH), MS, || CTRL), None);
        // Held down: repeats.
        assert_eq!(e.on_key(down(BACKSLASH), 1000 * MS, || CTRL), None);
        assert_eq!(e.on_key(down(BACKSLASH), 1033 * MS, || CTRL), None);
        assert_eq!(e.on_key(up(BACKSLASH), 1050 * MS, || CTRL), None);
        assert_eq!(e.on_key(down(BACKSLASH), 1100 * MS, || CTRL), Some(SAVE));
        // The release went missing; much later it's a new press.
        assert_eq!(e.on_key(down(BACKSLASH), 9000 * MS, || CTRL), Some(SAVE));
        assert_eq!(e.on_key(down(0x78), 9100 * MS, || 0), Some(RECORD));
    }

    #[test]
    fn modifiers_have_to_match_except_shift() {
        let mut e = ear([(CTRL, BACKSLASH), (0, 0)]);
        let press = |e: &mut Ear, held| {
            let heard = e.on_key(down(BACKSLASH), 0, || held);
            e.on_key(up(BACKSLASH), 0, || held);
            heard
        };
        for held in [0, SHIFT, MOD_ALT.0, CTRL | MOD_ALT.0] {
            assert_eq!(press(&mut e, held), None);
        }
        assert_eq!(press(&mut e, CTRL | SHIFT), Some(SAVE));
        // Unless that's the other one.
        e.keys[1] = (CTRL | SHIFT, BACKSLASH);
        assert_eq!(press(&mut e, CTRL | SHIFT), Some(RECORD));
        assert_eq!(press(&mut e, CTRL), Some(SAVE));
        // No hotkey isn't one with key 0.
        assert_eq!(ear([(0, 0), (0, 0)]).on_key(down(0), 0, || 0), None);
    }

    #[test]
    fn screenshot_hotkeys_can_be_off() {
        let mut cfg = Config::default();
        let alt = MOD_ALT.0;
        assert_eq!(chosen(&cfg)[2..], [(alt, 0x7a), (alt, 0x7b), (CTRL | alt, 0x7a)]);
        let mut e = ear([(0, 0); 2]);
        e.keys = chosen(&cfg).to_vec();
        assert_eq!(e.on_key(down(0x7a), 0, || alt), Some(SHOT_SCREEN));
        e.on_key(up(0x7a), 0, || alt);
        assert_eq!(e.on_key(down(0x7a), 0, || CTRL | alt), Some(SHOT_PICK));
        assert_eq!(e.on_key(down(0x7b), 0, || alt), Some(SHOT_WINDOW));
        assert_eq!(ALL, [1, 2, 3, 4, 5]); // counted from 1, for the listener
        cfg.screenshots = false;
        assert_eq!(chosen(&cfg)[2..], [(0, 0); 3]);
        assert_ne!(chosen(&cfg)[0].1, 0);
    }

    #[test]
    fn the_same_press_counts_once() {
        let mut h = Hotkeys::default();
        h.hold[0] = Hold::Ours;
        assert!(h.is_new(SAVE, 1000));
        assert!(!h.is_new(SAVE, 1003));
        assert!(!h.is_new(SAVE, 998));
        assert!(h.is_new(SAVE, 1600));
        // Windows' clock starts over after 49 days.
        assert!(h.is_new(SAVE, u32::MAX));
        assert!(!h.is_new(SAVE, 5));
        assert!(!h.is_new(RECORD, 1000));
    }

    #[test]
    fn the_number_pad_is_told_apart() {
        let seven = ear([(0, 0x67), (0, 0)]);
        assert_eq!(seven.number_pad(down(0x24)), 0x67);
        assert_eq!(seven.number_pad(Key { extended: true, ..down(0x24) }), 0x24);
        assert_eq!(seven.number_pad(down(BACKSLASH)), BACKSLASH);
        assert_eq!(ear([(0, 0x24), (0, 0)]).number_pad(down(0x24)), 0x24);
    }

    #[test]
    fn the_hook_waits_for_all_modifiers() {
        let keys = [(MOD_ALT.0, 0x79), (CTRL | MOD_ALT.0, 0x78)];
        assert!(!wants_hook(&keys, 0));
        assert!(!wants_hook(&keys, CTRL));
        assert!(wants_hook(&keys, MOD_ALT.0));
        assert!(wants_hook(&[(CTRL, BACKSLASH), (0, 0)], CTRL | SHIFT));
        // A key by itself never needs one, nor does no hotkey.
        assert!(!wants_hook(&[(0, 0x78), (CTRL, 0)], CTRL));
    }

    fn window() -> HWND {
        let (class, none) = (w!("STATIC"), w!(""));
        unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), class, none, WS_OVERLAPPED, 0, 0, 0, 0, None, None, None, None).unwrap() }
    }

    fn config(modifiers: u32, key: u32) -> Config {
        Config { hotkey_modifiers: modifiers, hotkey_key: key, record_hotkey_key: 0, screenshots: false, ..Default::default() }
    }

    /// Two windows after the same shortcut, as when another app has it.
    #[test]
    fn a_taken_hotkey_is_shared() {
        let _one = KEYBOARD.lock().unwrap_or_else(|e| e.into_inner());
        let (other, ours) = (window(), window());
        // A combination nothing else would have.
        let key = 0x86; // F23
        let modifiers = MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0;
        unsafe { RegisterHotKey(Some(other), 1, HOT_KEY_MODIFIERS(modifiers), key).unwrap() };
        let mut h = Hotkeys::default();
        h.take(ours, &config(modifiers, key));
        assert_eq!(h.hold[..2], [Hold::Shared, Hold::Off]);
        unsafe { UnregisterHotKey(Some(other), 1).unwrap() };
        h.take(ours, &config(modifiers, key));
        assert_eq!(h.hold[..2], [Hold::Ours, Hold::Off]);
        assert!(h.listener.is_some());
        h.release(ours);
        assert!(h.listener.is_none());
        h.take(ours, &config(0, 0));
        assert!(h.listener.is_none());
        unsafe {
            let _ = DestroyWindow(other);
            let _ = DestroyWindow(ours);
        }
    }

    fn in_front(hwnd: HWND) -> bool {
        unsafe { GetForegroundWindow() == hwnd }
    }

    fn send(vk: u32, up: bool) -> bool {
        let flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
        let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(vk as u16), dwFlags: flags, ..Default::default() };
        let input = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } };
        unsafe { SendInput(&[input], size_of::<INPUT>() as i32) == 1 }
    }

    fn pause() {
        std::thread::sleep(Duration::from_millis(150));
    }

    /// Whether key presses made up here arrive: not without a desktop.
    fn can_type() -> bool {
        const F24: u32 = 0x87;
        let sent = send(F24, false);
        pause();
        let arrived = unsafe { GetAsyncKeyState(F24 as i32) } < 0;
        send(F24, true);
        if !(sent && arrived) {
            // Straight to stderr, as the test runner hides eprintln!.
            let _ = writeln!(std::io::stderr(), "SKIPPED: no key presses can be made here");
        }
        sent && arrived
    }

    /// Press Ctrl+key, and return what the hotkeys made of it: the presses, and
    /// for every message whether it came from Windows, raw input or the hook.
    fn press(h: &mut Hotkeys, key: u32) -> (usize, Vec<&'static str>) {
        for (vk, up) in [(0x11, false), (key, false), (key, true), (0x11, true)] {
            assert!(send(vk, up));
            pause();
        }
        let (mut presses, mut ways) = (0, Vec::new());
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                let way = match msg.message {
                    WM_HOTKEY => "windows",
                    WM_HEARD if msg.lParam.0 == 1 => "hook",
                    WM_HEARD => "raw input",
                    _ => {
                        // WM_PAINT comes back until it's dealt with.
                        unsafe { DispatchMessageW(&msg) };
                        continue;
                    }
                };
                ways.push(way);
                presses += h.is_new(msg.wParam.0 as i32, msg.time) as usize;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        (presses, ways)
    }

    /// The real thing: another app has the hotkey, or swallows its key before
    /// Windows gets to see it, and it still works, once per press.
    #[test]
    fn other_apps_cant_keep_a_hotkey_from_working() {
        const KEY: u32 = 0x86; // F23
        unsafe extern "system" fn swallow(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            if code == HC_ACTION as i32 && key.vkCode == KEY {
                return LRESULT(1);
            }
            unsafe { CallNextHookEx(None, code, wparam, lparam) }
        }
        let _one = KEYBOARD.lock().unwrap_or_else(|e| e.into_inner());
        if !can_type() {
            return;
        }
        let (other, ours) = (window(), window());
        // With an app in front that has more rights than this one, only Windows'
        // own hotkeys work. So this is in front itself.
        let front = unsafe {
            let (class, style) = (w!("STATIC"), WS_POPUP | WS_VISIBLE);
            CreateWindowExW(WS_EX_TOPMOST, class, w!(""), style, 0, 0, 200, 100, None, None, None, None).unwrap()
        };
        let _ = unsafe { SetForegroundWindow(front) };
        let mut h = Hotkeys::default();
        let mut report = format!("{} in front; ", if in_front(front) { "we're" } else { "something else is" });

        h.take(ours, &config(CTRL, KEY));
        assert_eq!(h.hold[0], Hold::Ours);
        let nobody = press(&mut h, KEY);
        report += &format!("ours: {nobody:?}; ");

        h.release(ours);
        unsafe { RegisterHotKey(Some(other), 7, MOD_CONTROL, KEY).unwrap() };
        h.take(ours, &config(CTRL, KEY));
        assert_eq!(h.hold[0], Hold::Shared);
        // The other app's own WM_HOTKEY (7) comes along here, and isn't ours.
        let registered = press(&mut h, KEY);
        report += &format!("registered elsewhere: {registered:?}; ");
        unsafe { UnregisterHotKey(Some(other), 7).unwrap() };

        h.take(ours, &config(CTRL, KEY));
        let (tell, told) = std::sync::mpsc::channel();
        let app = std::thread::spawn(move || unsafe {
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(swallow), None, 0).unwrap();
            tell.send(GetCurrentThreadId()).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
            UnhookWindowsHookEx(hook).unwrap();
        });
        let id = told.recv().unwrap();
        let swallowed = press(&mut h, KEY);
        report += &format!("swallowed: {swallowed:?}");
        unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)).unwrap() };
        app.join().unwrap();

        h.release(ours);
        report += if in_front(front) { "; still" } else { "; no longer" };
        unsafe {
            let _ = DestroyWindow(front);
            let _ = DestroyWindow(other);
            let _ = DestroyWindow(ours);
        }
        let _ = writeln!(std::io::stderr(), "hotkeys heard: {report}");
        assert_eq!((nobody.0, registered.0, swallowed.0), (1, 1, 1), "{report}");
        assert!(swallowed.1.contains(&"hook"), "{report}");
    }
}
