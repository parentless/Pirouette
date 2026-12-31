//! Windows OS integration for pirouette-ui: single-instance mutex, reduced motion,
//! Shell open/reveal/Recycle Bin, CF_HDROP clipboard copy, and IPC to pirouette.exe.
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, GlobalFree, HANDLE, HLOCAL, LPARAM, LRESULT, LocalFree, WPARAM,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::GetVolumePathNameW;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetCurrentProcessId, INFINITE, OpenProcess, OpenProcessToken,
    PROCESS_SYNCHRONIZE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::Shell::{
    DROPFILES, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    SHCNE_UPDATEDIR, SHCNF_PATHW, SHChangeNotify, SHFILEOPSTRUCTW, SHFileOperationW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, FindWindowW, GetForegroundWindow, GetWindowThreadProcessId, HC_ACTION, HHOOK, IsIconic,
    KBDLLHOOKSTRUCT, LLKHF_UP, PostMessageW, RegisterWindowMessageW,
    SPI_GETCLIENTAREAANIMATION, SW_RESTORE, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetForegroundWindow, SetWindowsHookExW, ShowWindow, SystemParametersInfoW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WM_CLOSE,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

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
            // The answer when the one that's open runs as administrator.
            return GetLastError() != ERROR_ACCESS_DENIED;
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

/// Open one of Windows' own settings pages: a "ms-settings:" address, or a
/// program with its arguments.
pub fn open_system(file: &str, args: &str) -> Result<(), String> {
    let (wfile, wargs) = (to_wide_nul(file), to_wide_nul(args));
    let h = unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(wfile.as_ptr()), PCWSTR(wargs.as_ptr()), None, SW_SHOWNORMAL)
    };
    if (h.0 as isize) > 32 { Ok(()) } else { Err(format!("couldn't open {file} ({})", h.0 as isize)) }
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

/// Who is logged in, the way Windows names their part of the Recycle Bin:
/// "S-1-5-21-…".
fn user_sid() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut len = 0u32;
        // Fails, and says how much room it needs.
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        // u64s, for the alignment.
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let got = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len);
        let _ = CloseHandle(token);
        got.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

/// The folder where Windows puts what this user deletes from `folder`. Every
/// drive has its own. It may not exist (yet).
pub fn recycle_bin(folder: &Path) -> Option<PathBuf> {
    static SID: OnceLock<Option<String>> = OnceLock::new();
    let sid = SID.get_or_init(user_sid).as_ref()?;
    let wide = path_wide_nul(&clean_abs_path(folder));
    let mut root = vec![0u16; wide.len().max(260)];
    unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut root) }.ok()?;
    let end = root.iter().position(|&c| c == 0)?;
    let root = String::from_utf16(&root[..end]).ok()?;
    Some(Path::new(&root).join("$Recycle.Bin").join(sid))
}

/// Have open Explorer windows, and the icon on the desktop, look again.
pub fn recycle_bin_changed(bin: &Path) {
    let wide = path_wide_nul(bin);
    unsafe { SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, Some(wide.as_ptr().cast()), None) };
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

/// The modifier keys, left and right, with their flags.
const MODIFIERS: [(VIRTUAL_KEY, u32); 8] = [
    (VK_LMENU, hotkey::ALT),
    (VK_RMENU, hotkey::ALT),
    (VK_LCONTROL, hotkey::CONTROL),
    (VK_RCONTROL, hotkey::CONTROL),
    (VK_LSHIFT, hotkey::SHIFT),
    (VK_RSHIFT, hotkey::SHIFT),
    (VK_LWIN, hotkey::WIN),
    (VK_RWIN, hotkey::WIN),
];

struct Grab {
    hook: HHOOK,
    f: Box<dyn Fn(Press)>,
    /// Which of `MODIFIERS` are down. Windows doesn't count a key it never got
    /// to see, so its own idea of what's held is no use here.
    held: Cell<[bool; 8]>,
    /// Modifiers kept from everyone else, whose release has to be too.
    taken: Cell<[bool; 8]>,
}

thread_local! {
    static GRAB: RefCell<Option<Grab>> = const { RefCell::new(None) };
}

/// Send every key press meant for this window to `f` instead, until
/// `release_keys`.
///
/// This has to come before Windows looks at its list of hotkeys: a shortcut
/// some other app has registered (1Password takes Ctrl+\) is given to that app
/// and never reaches a window, so choosing it would seem to do nothing. Keys
/// pressed while another window is in front are passed on unread.
pub fn grab_keys(f: impl Fn(Press) + 'static) {
    release_keys();
    if let Ok(hook) = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0) } {
        let held = MODIFIERS.map(|(vk, _)| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0);
        GRAB.with(|g| *g.borrow_mut() = Some(Grab { hook, f: Box::new(f), held: Cell::new(held), taken: Default::default() }));
    }
}

pub fn release_keys() {
    if let Some(grab) = GRAB.with(|g| g.borrow_mut().take()) {
        unsafe {
            let _ = UnhookWindowsHookEx(grab.hook);
        }
    }
}

fn in_front() -> bool {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

impl Grab {
    /// Whether the key was taken.
    fn key(&self, vk: u32, up: bool) -> bool {
        let front = in_front();
        let mut taken = false;
        if let Some(i) = MODIFIERS.iter().position(|(m, _)| m.0 as u32 == vk) {
            let (mut all_held, mut all_taken) = (self.held.get(), self.taken.get());
            if !up && !all_held[i] {
                all_taken[i] = front;
            }
            // Someone who saw it go down has to see it come up, or it would
            // seem stuck to them; and the other way round.
            taken = all_taken[i];
            all_held[i] = !up;
            all_taken[i] &= !up;
            self.held.set(all_held);
            self.taken.set(all_taken);
        }
        if front {
            let held = MODIFIERS.iter().zip(self.held.get()).filter(|(_, on)| *on).fold(0, |all, ((_, flag), _)| all | flag);
            (self.f)(Press { vk, held, up });
        }
        taken || (front && !up)
    }
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let up = key.flags.contains(LLKHF_UP);
        let taken = GRAB.with(|g| g.try_borrow().is_ok_and(|g| g.as_ref().is_some_and(|g| g.key(key.vkCode, up))));
        if taken {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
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

#[cfg(test)]
mod tests {
    use super::*;
    use pirouette_core::recycled::{Deleted, Known, scan};

    /// With the real Recycle Bin: what Windows writes there is what's read,
    /// and what's done to it is what Windows would do.
    #[test]
    fn a_clip_goes_through_the_recycle_bin() {
        let folder = std::env::temp_dir().join(format!("Pirouette Bin Tëst {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let bin = recycle_bin(&folder).expect("no Recycle Bin");
        let (clip, name) = (folder.join("cs2 2026-12-28 21-14-03.mp4"), "cs2 2026-12-28 21-14-03.mp4");
        let mut known = Known::default();
        let mut find = || -> Vec<Deleted> { scan(&bin, &folder, &mut known) };
        std::fs::write(&clip, b"not really a clip").unwrap();
        assert!(find().is_empty());

        trash(&clip).unwrap();
        assert!(!clip.exists());
        let list = find();
        let seen: Vec<_> = std::fs::read_dir(&bin).into_iter().flatten().flatten().map(|e| e.file_name()).collect();
        assert_eq!(list.len(), 1, "in {}: {seen:?}", bin.display());
        let one = &list[0];
        assert_eq!((one.clip.file_name.as_str(), one.clip.game.as_str(), one.clip.size), (name, "cs2", 17));
        assert_eq!(one.original, clip);
        let age = one.at.elapsed().unwrap_or_default();
        assert!(age.as_secs() < 60, "{age:?}");

        assert_eq!(one.restore().unwrap(), clip);
        recycle_bin_changed(&bin);
        assert_eq!(std::fs::read(&clip).unwrap(), b"not really a clip");
        assert!(find().is_empty());

        trash(&clip).unwrap();
        let list = find();
        assert_eq!(list.len(), 1);
        list[0].erase().unwrap();
        recycle_bin_changed(&bin);
        assert!(find().is_empty() && !list[0].clip.path.exists() && !clip.exists());
        println!("recycle bin test: {} works", bin.display());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
