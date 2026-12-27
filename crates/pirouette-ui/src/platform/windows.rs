//! Windows OS integration for pirouette-ui: single-instance mutex, reduced motion,
//! Shell open/reveal/Recycle Bin, CF_HDROP clipboard copy, and IPC to pirouette.exe.
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, GlobalFree, HANDLE, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentThreadId, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    DROPFILES, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    SHFILEOPSTRUCTW, SHFileOperationW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, FindWindowW, GetWindowThreadProcessId, HC_ACTION, HHOOK, IsIconic, PostMessageW, RegisterWindowMessageW,
    SPI_GETCLIENTAREAANIMATION, SW_RESTORE, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetForegroundWindow, SetWindowsHookExW, ShowWindow, SystemParametersInfoW, UnhookWindowsHookEx, WH_KEYBOARD,
    WM_CLOSE,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::hotkey::{self, Press};

pub const HAS_RECYCLE_BIN: bool = true;

static INSTANCE_MUTEX: OnceLock<usize> = OnceLock::new();

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn path_wide_nul(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

fn clean_abs_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    let s = abs.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        abs
    }
}

pub fn single_instance() -> bool {
    unsafe {
        let Ok(handle) = CreateMutexW(None, true, w!("Local\\Pirouette.UI.SingleInstance")) else {
            return true;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return false;
        }
        let _ = INSTANCE_MUTEX.set(handle.0 as usize);
        true
    }
}

/// Bring the window that's already open to the front.
pub fn show_running_window() {
    unsafe {
        // GPUI's window class; the recorder has a hidden window by this name too.
        let Ok(hwnd) = FindWindowW(w!("Zed::Window"), w!("Pirouette")) else { return };
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn reduced_motion() -> bool {
    unsafe {
        let mut animations_enabled: i32 = 1;
        let ok = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut animations_enabled as *mut i32 as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        ok.is_ok() && animations_enabled == 0
    }
}

pub fn open_default(path: &Path) -> Result<(), String> {
    let wpath = path_wide_nul(&clean_abs_path(path));
    let h = unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(wpath.as_ptr()), None, None, SW_SHOWNORMAL)
    };
    if (h.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed ({})", h.0 as isize))
    }
}

pub fn reveal(path: &Path) -> Result<(), String> {
    let abs = clean_abs_path(path);
    Command::new("explorer.exe")
        .arg(format!("/select,{}", abs.display()))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Ok(true) = moved to the Recycle Bin, Ok(false) = deleted for good.
pub fn trash(path: &Path) -> Result<bool, String> {
    let abs = clean_abs_path(path);
    let mut from: Vec<u16> = abs.as_os_str().encode_wide().collect();
    from.push(0);
    from.push(0); // SHFileOperationW requires double-NUL termination.
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code == 0 && !op.fAnyOperationsAborted.as_bool() {
        Ok(true)
    } else {
        Err(format!("SHFileOperationW failed ({code})"))
    }
}

pub fn copy_file(path: &Path) -> Result<(), String> {
    let abs = clean_abs_path(path);
    let mut wide: Vec<u16> = abs.as_os_str().encode_wide().collect();
    wide.push(0);
    wide.push(0); // CF_HDROP list is double-NUL terminated.

    let header_bytes = size_of::<DROPFILES>();
    let total_bytes = header_bytes + wide.len() * size_of::<u16>();

    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes)
            .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return Err("GlobalLock failed".into());
        }
        let header = ptr as *mut DROPFILES;
        (*header).pFiles = header_bytes as u32;
        (*header).fWide = BOOL(1);
        let dst = (ptr as *mut u8).add(header_bytes) as *mut u16;
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);

        if let Err(e) = OpenClipboard(None) {
            let _ = GlobalFree(Some(hmem));
            return Err(format!("OpenClipboard failed: {e}"));
        }
        let _ = EmptyClipboard();
        let set = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hmem.0)));
        let _ = CloseClipboard();
        match set {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = GlobalFree(Some(hmem));
                Err(format!("SetClipboardData failed: {e}"))
            }
        }
    }
}

fn post_recorder(msg_name: &str, wparam: usize) -> bool {
    let wide = to_wide_nul(msg_name);
    unsafe {
        let Ok(hwnd) = FindWindowW(w!("Pirouette.Recorder"), None) else {
            return false;
        };
        if hwnd.is_invalid() {
            return false;
        }
        let msg = RegisterWindowMessageW(PCWSTR(wide.as_ptr()));
        msg != 0 && PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(0)).is_ok()
    }
}

/// The recorder's hidden window exists as long as it runs.
pub fn recorder_running() -> bool {
    unsafe { FindWindowW(w!("Pirouette.Recorder"), None) }.is_ok_and(|h| !h.is_invalid())
}

pub fn notify_reload() {
    let _ = post_recorder("Pirouette.ReloadConfig", 0);
}

/// Windows sends the recorder's hotkeys to nobody else, so it lets go of them
/// while a new one is being recorded.
pub fn pause_hotkeys(pause: bool) {
    let _ = post_recorder("Pirouette.PauseHotkeys", pause as usize);
}

/// Signalled by a second `--ui --settings` launch.
fn settings_event() -> Option<HANDLE> {
    unsafe { CreateEventW(None, false, false, w!("Local\\Pirouette.UI.ShowSettings")) }.ok()
}

/// Have the window that's already open show its settings.
pub fn ask_for_settings() {
    if let Some(event) = settings_event() {
        unsafe {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

/// Run `f` whenever another launch asks for the settings.
pub fn on_ask_for_settings(f: impl Fn() + Send + 'static) {
    let _ = std::thread::Builder::new().name("ask".into()).spawn(move || {
        let Some(event) = settings_event() else { return };
        // WAIT_OBJECT_0. Sleeps until then, and ends with the process.
        while unsafe { WaitForSingleObject(event, INFINITE) }.0 == 0 {
            f();
        }
    });
}

type KeyHook = (HHOOK, Box<dyn Fn(Press)>);

thread_local! {
    static KEY_HOOK: RefCell<Option<KeyHook>> = const { RefCell::new(None) };
}

/// Send every key press in this window to `f` instead, until `release_keys`.
/// The window's own events leave out some keys and don't have Windows' codes
/// for them. Only this thread's keys: nothing typed elsewhere is seen.
pub fn grab_keys(f: impl Fn(Press) + 'static) {
    release_keys();
    if let Ok(hook) = unsafe { SetWindowsHookExW(WH_KEYBOARD, Some(on_key), None, GetCurrentThreadId()) } {
        KEY_HOOK.with(|k| *k.borrow_mut() = Some((hook, Box::new(f))));
    }
}

pub fn release_keys() {
    if let Some((hook, _)) = KEY_HOOK.with(|k| k.borrow_mut().take()) {
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } < 0;
    let mut held = 0;
    for (on, flag) in [
        (down(VK_MENU), hotkey::ALT),
        (down(VK_CONTROL), hotkey::CONTROL),
        (down(VK_SHIFT), hotkey::SHIFT),
        (down(VK_LWIN) || down(VK_RWIN), hotkey::WIN),
    ] {
        if on {
            held |= flag;
        }
    }
    // The top bit says whether the key is going up.
    let press = Press { vk: wparam.0 as u32, held, up: lparam.0 as u32 >> 31 == 1 };
    KEY_HOOK.with(|k| {
        if let Ok(k) = k.try_borrow()
            && let Some((_, f)) = k.as_ref()
        {
            f(press);
        }
    });
    LRESULT(1) // taken
}

pub const CAN_UPDATE: bool = true;

/// Windows' own curl, by full path: a bare name would look beside the exe
/// (often the Downloads folder) first.
pub fn curl() -> Command {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut c = Command::new(PathBuf::from(root).join(r"System32\curl.exe"));
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash.
    c
}

/// Ask a running recorder to quit, as closing it from the tray would (a
/// recording in progress is finished first), and wait until it has.
/// Ok(true) = there was one.
fn close_recorder() -> Result<bool, String> {
    const STUCK: &str = "Quit Pirouette from the tray and start it again to finish";
    unsafe {
        let Ok(hwnd) = FindWindowW(w!("Pirouette.Recorder"), None) else {
            return Ok(false);
        };
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let process = OpenProcess(PROCESS_SYNCHRONIZE, false, pid).map_err(|_| STUCK)?;
        let asked = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok();
        // WAIT_OBJECT_0: the process is gone, and its single-instance mutex with it.
        let gone = asked && WaitForSingleObject(process, 30_000).0 == 0;
        let _ = CloseHandle(process);
        if gone { Ok(true) } else { Err(STUCK.into()) }
    }
}

/// Start the freshly installed `exe` in place of what is running now. The
/// caller quits this window afterwards.
pub fn restart(exe: &Path) -> Result<(), String> {
    let had_recorder = close_recorder()?;
    // Let go of the one-window mutex, or the new window would refuse to open.
    if let Some(&handle) = INSTANCE_MUTEX.get() {
        unsafe {
            let _ = CloseHandle(HANDLE(handle as *mut c_void));
        }
    }
    // The recorder opens the window itself.
    let args: &[&str] = if had_recorder { &[] } else { &["--ui"] };
    Command::new(exe).args(args).spawn().map(|_| ()).map_err(|e| e.to_string())
}
