//! Hotkeys in games that run as administrator.
//!
//! While one of those is in front, Windows keeps key presses from every normal
//! app. Its own hotkeys still work, but only for the one app that has them. So
//! a small helper listens as administrator, and tells the recorder when one of
//! its hotkeys is pressed. Everything else stays without those rights: the
//! recorder, the window, updates, and all files that are written.
//!
//! The helper is this exe started with `--keys`, from a copy in Program Files
//! that other programs can't change. Task Scheduler starts it, so Windows asks
//! for permission only once, when it's set up. It ends when the recorder does.
//!
//! The two talk in window messages with keys and numbers in them, so a copy
//! that's older than the recorder works just as well.

use crate::prelude::*;

use core::cell::RefCell;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_CANCELLED, GetLastError, HANDLE, HLOCAL, HWND, LPARAM,
    LRESULT, LocalFree, WPARAM,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CopyFileW, MOVEFILE_DELAY_UNTIL_REBOOT, MOVEFILE_REPLACE_EXISTING, MoveFileExW,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetTickCount};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_WIN};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HRESULT, PCWSTR, PWSTR, w};

use crate::clock::{self, SECOND};
use crate::hotkeys::{Keys, Listener, WM_HEARD};
use crate::rt::{self, OnceLock, Result, UiCell, fs, path, thread};
use crate::util::wide;
use crate::{app, log, util};

/// `pirouette.exe --keys` listens, `--keys-setup <user>` puts it in place.
const LISTEN: &str = "--keys";
const SET_UP: &str = "--keys-setup";

/// The task, the folder in Program Files and the exe in it.
const NAME: &str = "Pirouette Keys";
const CLASS: PCWSTR = w!("Pirouette.Keys");

/// More than there are hotkeys.
const MOST_KEYS: usize = 16;
/// How often the helper looks for the recorder, in ms, and how many times in a
/// row it isn't there before the helper ends too. A restart takes a moment.
const LOOK_EVERY: u32 = 2000;
const LOOKS: u32 = 5;
/// The helper is usually there within a second or two.
const STARTS_WITHIN: i64 = 20 * SECOND;

/// The helper's exit codes when setting up.
const DONE: u32 = 0;
const FAILED: u32 = 1;
const OTHER_USER: u32 = 2;
const NO_RIGHTS: u32 = 3;

struct Messages {
    /// Helper to recorder: here I am (wparam is my window), which keys?
    ready: u32,
    /// Recorder to helper: wparam 0 starts a list of lparam keys. Then one for
    /// each, wparam counting from 1, lparam modifiers << 16 | key.
    key: u32,
    /// Helper to recorder: hotkey number wparam was pressed.
    heard: u32,
    /// To the helper: take yourself off this PC.
    remove: u32,
}

fn messages() -> &'static Messages {
    static MESSAGES: OnceLock<Messages> = OnceLock::new();
    let named = |name: PCWSTR| unsafe { RegisterWindowMessageW(name) };
    MESSAGES.get_or_init(|| Messages {
        ready: named(w!("Pirouette.Keys.Ready")),
        key: named(w!("Pirouette.Keys.Key")),
        heard: named(w!("Pirouette.Keys.Heard")),
        remove: named(w!("Pirouette.Keys.Remove")),
    })
}

fn post(to: HWND, msg: u32, wparam: usize, lparam: isize) -> bool {
    msg != 0 && unsafe { PostMessageW(Some(to), msg, WPARAM(wparam), LPARAM(lparam)) }.is_ok()
}

fn find(class: PCWSTR) -> Option<HWND> {
    unsafe { FindWindowW(class, None) }.ok().filter(|h| !h.is_invalid())
}

/// Have a window take a message from programs with fewer rights than its own.
pub fn allow_from_below(hwnd: HWND, msg: u32) {
    let _ = unsafe { ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None) };
}

// ---------------------------------------------------------------------------
// Who has which rights

/// What Windows says about a process: itself, or why not.
fn token(process: HANDLE) -> Result<HANDLE> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token)? };
    Ok(token)
}

fn is_elevated(process: HANDLE) -> Result<bool> {
    let token = token(process)?;
    let (mut elevation, mut len) = (TOKEN_ELEVATION::default(), 0);
    let size = size_of::<TOKEN_ELEVATION>() as u32;
    unsafe {
        let got = GetTokenInformation(token, TokenElevation, Some(&mut elevation as *mut _ as _), size, &mut len);
        let _ = CloseHandle(token);
        got?;
    }
    Ok(elevation.TokenIsElevated != 0)
}

/// Whether this process runs as administrator.
pub fn are_we() -> bool {
    static WE: OnceLock<bool> = OnceLock::new();
    *WE.get_or_init(|| is_elevated(unsafe { GetCurrentProcess() }).unwrap_or(false))
}

/// Whether a process runs as administrator, as seen from one that doesn't.
pub fn is_admin(pid: u32) -> bool {
    let denied = HRESULT::from(ERROR_ACCESS_DENIED);
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let elevated = is_elevated(process);
        let _ = CloseHandle(process);
        // Only processes with more rights keep this from us.
        elevated.unwrap_or_else(|e| e.code() == denied)
    }
}

/// The user this process runs as, like "S-1-5-21-…".
fn user() -> Option<String> {
    unsafe {
        let token = token(GetCurrentProcess()).ok()?;
        let mut len = 0u32;
        // Fails, and says how much room it needs.
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        // u64s, for the alignment.
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let got = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as _), len, &mut len);
        let _ = CloseHandle(token);
        got.ok()?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0 as _)));
        sid
    }
}

// ---------------------------------------------------------------------------
// Files and the task

/// By the folder's id: a variable like %ProgramFiles% can be changed by anyone.
fn folder() -> Option<String> {
    unsafe {
        let found = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let programs = found.to_string().ok();
        CoTaskMemFree(Some(found.0 as _));
        programs.map(|p| path::join(&p, NAME))
    }
}

fn exe_in(folder: &str) -> String {
    path::join(folder, &format!("{NAME}.exe"))
}

/// Run a program without showing it, and wait for how it ended.
fn run(verb: PCWSTR, file: &str, args: &str, for_ms: u32) -> Result<u32> {
    let (file, args) = (wide(file), wide(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info)?;
        if info.hProcess.is_invalid() {
            return Err(rt::error("it didn't start"));
        }
        let ended = WaitForSingleObject(info.hProcess, for_ms).0 == 0;
        let mut code = 0;
        let got = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        got?;
        if ended { Ok(code) } else { Err(rt::error("it didn't end")) }
    }
}

/// Windows' own tool for tasks, by its full path.
fn task(args: &str) -> Result<()> {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let tool = path::join(&String::from_utf16_lossy(&buf[..n.min(buf.len())]), "schtasks.exe");
    match run(w!("open"), &tool, args, 30_000)? {
        0 => Ok(()),
        code => Err(rt::error(&format!("schtasks ended with {code}"))),
    }
}

fn start_task() -> Result<()> {
    task(&format!("/run /tn \"{NAME}\""))
}

/// What Task Scheduler needs to know. Only administrators may change the task;
/// `user` may start it.
fn task_file(exe: &str, user: &str) -> String {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Lets Pirouette's hotkeys work in games that run as administrator. Turn it off in Pirouette's settings.</Description>
    <SecurityDescriptor>D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;{user})</SecurityDescriptor>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{LISTEN}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// Delete a file, or if it's an exe that's running, get it out of the way and
/// have Windows delete it at the next start.
fn discard(file: &str) {
    fs::remove(file);
    if !fs::exists(file) {
        return;
    }
    let aside = format!("{file}.{}.old", unsafe { GetTickCount() });
    let (from, to) = (wide(file), wide(&aside));
    unsafe {
        if MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVEFILE_REPLACE_EXISTING).is_ok() {
            let _ = MoveFileExW(PCWSTR(to.as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT);
        }
    }
}

/// Wait for a window to be there, or to be gone.
fn wait_for(class: PCWSTR, there: bool, for_ms: u32) -> Option<HWND> {
    for _ in 0..for_ms / 50 {
        if find(class).is_some() == there {
            break;
        }
        thread::sleep_ms(50);
    }
    find(class)
}

/// Put the helper in place. Runs as administrator.
fn set_up(for_user: &str) -> u32 {
    if !are_we() {
        return NO_RIGHTS;
    }
    // Someone else's password gives someone else's rights, which are no use in
    // this user's games.
    let Some(user) = user().filter(|u| u == for_user) else { return OTHER_USER };
    if let Some(old) = find(CLASS) {
        post(old, WM_CLOSE, 0, 0);
        wait_for(CLASS, false, 3000);
    }
    let put = || -> Result<()> {
        let folder = folder().ok_or_else(|| rt::error("no Program Files"))?;
        fs::create_dir_all(&folder)?;
        let exe = exe_in(&folder);
        discard(&exe);
        let (from, to) = (wide(&path::current_exe()), wide(&exe));
        unsafe { CopyFileW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), true)? };
        let xml = path::join(&folder, "task.xml");
        let text = format!("\u{feff}{}", task_file(&exe, &user));
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        fs::write(&xml, &bytes)?;
        let made = task(&format!("/create /tn \"{NAME}\" /xml \"{xml}\" /f"));
        fs::remove(&xml);
        made
    };
    if put().is_ok() {
        return DONE;
    }
    take_away();
    FAILED
}

/// Undo `set_up`. The helper does this itself: it has the rights already, so
/// Windows doesn't have to ask again.
fn take_away() {
    let _ = task(&format!("/delete /tn \"{NAME}\" /f"));
    if let Some(folder) = folder() {
        discard(&exe_in(&folder));
        let folder = wide(&folder);
        // Only when it's empty, so not if this was turned on again until then.
        let _ = unsafe { MoveFileExW(PCWSTR(folder.as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT) };
    }
}

// ---------------------------------------------------------------------------
// The helper

/// Whether a key may be listened for. Any program can send the helper keys, and
/// it mustn't become a way to read what someone types into an app that's
/// protected from that. So: none that are used for typing.
fn is_allowed((modifiers, key): Keys) -> bool {
    let with_modifier = modifiers & (MOD_CONTROL.0 | MOD_ALT.0 | MOD_WIN.0) != 0;
    // F1 to F24, Print Screen, Pause, Scroll Lock, Insert and the like.
    let never_typed = matches!(key, 0x70..=0x87 | 0x13 | 0x21..=0x24 | 0x2c..=0x2e | 0x91 | 0xa6..=0xb7);
    key != 0 && (with_modifier || never_typed)
}

/// The keys as they come in, one message at a time.
#[derive(Default)]
struct List {
    keys: Vec<Keys>,
    /// How many there will be.
    count: usize,
}

impl List {
    /// The whole list, once it's complete.
    fn add(&mut self, wparam: usize, lparam: isize) -> Option<Vec<Keys>> {
        if wparam == 0 {
            *self = Self { keys: Vec::new(), count: (lparam.max(0) as usize).min(MOST_KEYS) };
        } else if wparam == self.keys.len() + 1 && wparam <= self.count {
            let keys = ((lparam >> 16) as u32 & 0xffff, lparam as u32 & 0xffff);
            // It keeps its place, as they're told apart by number.
            self.keys.push(if is_allowed(keys) { keys } else { (0, 0) });
        } else {
            return None;
        }
        (self.keys.len() == self.count).then(|| self.keys.clone())
    }
}

#[derive(Default)]
struct Helper {
    recorder: Option<HWND>,
    /// How often in a row there was none.
    missing: u32,
    list: List,
    listener: Option<Listener>,
}

static HELPER: UiCell<RefCell<Option<Helper>>> = UiCell::new(RefCell::new(None));

impl Helper {
    fn look_for_recorder(&mut self, hwnd: HWND) {
        let found = find(app::WINDOW_CLASS);
        self.missing = if found.is_some() { 0 } else { self.missing + 1 };
        if found != self.recorder {
            self.recorder = found;
            self.listener = None;
            if let Some(recorder) = found {
                post(recorder, messages().ready, hwnd.0 as usize, 0);
            }
        }
        if self.missing >= LOOKS {
            unsafe { PostQuitMessage(0) };
        }
    }

    fn on_message(&mut self, hwnd: HWND, msg: u32, wparam: usize, lparam: isize) {
        match msg {
            WM_TIMER => self.look_for_recorder(hwnd),
            WM_HEARD => {
                if let Some(recorder) = self.recorder {
                    post(recorder, messages().heard, wparam, lparam);
                }
            }
            _ => {
                if let Some(keys) = self.list.add(wparam, lparam) {
                    self.listener = None; // there's only room for one
                    if keys.iter().any(|k| k.1 != 0) {
                        self.listener = Listener::start(hwnd, keys);
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let known = messages();
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
    } else if msg == WM_TIMER || msg == WM_HEARD || (msg == known.key && msg != 0) {
        HELPER.with(|h| {
            if let Ok(mut h) = h.try_borrow_mut()
                && let Some(h) = h.as_mut()
            {
                h.on_message(hwnd, msg, wparam.0, lparam.0);
            }
        });
    } else if msg == known.remove && msg != 0 {
        take_away();
        unsafe { PostQuitMessage(0) };
    } else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    LRESULT(0)
}

/// Listen for the recorder's hotkeys until it's gone. Writes no files and reads
/// none: whatever a normal program can change has no business in here.
fn listen() -> u32 {
    let Ok(_one) = (unsafe { CreateMutexW(None, true, w!("Local\\Pirouette.Keys")) }) else { return FAILED };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return DONE;
    }
    let made = unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default().into();
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance, lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&class);
        let (style, none) = (WINDOW_EX_STYLE(0), w!("Pirouette Keys"));
        CreateWindowExW(style, CLASS, none, WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(instance), None)
    };
    let Ok(hwnd) = made else { return FAILED };
    allow_from_below(hwnd, messages().key);
    allow_from_below(hwnd, messages().remove);
    HELPER.with(|h| {
        let mut helper = Helper::default();
        helper.look_for_recorder(hwnd);
        *h.borrow_mut() = Some(helper);
    });
    unsafe {
        SetTimer(Some(hwnd), 1, LOOK_EVERY, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    }
    HELPER.with(|h| h.borrow_mut().take());
    DONE
}

/// Do what the command line asks for, if it's one of these two things. Returns
/// the exit code.
pub fn handle_command_line(line: &str) -> Option<u32> {
    let mut words = line.split_whitespace().skip_while(|w| ![LISTEN, SET_UP].contains(w));
    match words.next()? {
        LISTEN => Some(listen()),
        _ => Some(set_up(words.next().unwrap_or_default())),
    }
}

// ---------------------------------------------------------------------------
// The window's side: turning it on and off

/// Put the helper in place or take it away. Waits for the user to answer
/// Windows' question. The error is for them.
#[allow(dead_code)] // builds without the window have no switch for it
pub fn set(on: bool) -> core::result::Result<(), String> {
    if !on {
        // It can only take itself away while it runs. If it can't be started,
        // there's nothing to take away.
        let helper = find(CLASS).or_else(|| start_task().ok().and_then(|()| wait_for(CLASS, true, 5000)));
        if let Some(helper) = helper {
            post(helper, messages().remove, 0, 0);
            if wait_for(CLASS, false, 15_000).is_some() {
                return Err("Couldn't turn it off. Try again after a restart".into());
            }
        }
        return Ok(());
    }
    let user = user().ok_or("Windows didn't say who is signed in")?;
    // As long as it takes someone to answer.
    match run(w!("runas"), &path::current_exe(), &format!("{SET_UP} {user}"), 10 * 60_000) {
        Ok(DONE) => Ok(()),
        Ok(OTHER_USER) => Err("This only works if your own Windows account is an administrator".into()),
        Ok(NO_RIGHTS) => Err("Windows didn't give Pirouette permission".into()),
        Ok(_) => Err("Couldn't put the listener in place".into()),
        Err(e) if e.code() == HRESULT::from(ERROR_CANCELLED) => Err("Windows needs your permission for this".into()),
        Err(e) => Err(format!("Couldn't ask Windows for permission: {}", e.message())),
    }
}

// ---------------------------------------------------------------------------
// The recorder's side

/// What the recorder knows about its helper.
#[derive(Default)]
pub struct Link {
    helper: Option<HWND>,
    /// Since when it's expected to turn up.
    expected: Option<i64>,
}

impl Link {
    pub fn start(&mut self) {
        if are_we() {
            return log!("running as administrator already, so hotkeys need no help");
        }
        self.expected = Some(clock::now());
        thread::spawn("start helper", || {
            if let Err(e) = start_task() {
                log!("couldn't start the administrator listener: {}", e.message());
            }
        });
    }

    /// The setting was turned off. The window has taken care of this already,
    /// unless it was changed by hand.
    pub fn stop(&mut self) {
        self.expected = None;
        if let Some(helper) = self.helper.take() {
            post(helper, messages().remove, 0, 0);
        }
    }

    pub fn is_ready(&mut self, helper: usize) {
        log!("the administrator listener is ready");
        self.helper = Some(HWND(helper as _));
        self.expected = None;
    }

    /// Tell it which keys to listen for. It names them by their place, from 1.
    pub fn tell(&self, keys: &[Keys]) {
        let Some(helper) = self.helper else { return };
        let msg = messages().key;
        post(helper, msg, 0, keys.len() as isize);
        for (i, (modifiers, key)) in keys.iter().enumerate() {
            post(helper, msg, i + 1, (modifiers << 16 | key) as isize);
        }
    }

    /// True once, if it should have been here by now.
    pub fn is_overdue(&mut self) -> bool {
        self.expected.take_if(|since| clock::now() - *since > STARTS_WITHIN).is_some()
    }
}

/// The messages the recorder gets from it: (ready, heard).
pub fn to_recorder() -> (u32, u32) {
    (messages().ready, messages().heard)
}

/// The app in front, if it runs as administrator and this doesn't.
#[derive(Default)]
pub struct Front {
    pid: u32,
    app: Option<String>,
}

impl Front {
    /// Cheap enough for every two seconds: it only looks closer at a new one.
    pub fn look(&mut self) -> Option<&str> {
        let mut pid = 0;
        let front = unsafe { GetForegroundWindow() };
        unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
        if pid != self.pid {
            self.pid = pid;
            self.app = (pid != 0 && !are_we() && is_admin(pid)).then(|| util::app_name(front));
        }
        self.app.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: u32 = MOD_CONTROL.0;
    const SHIFT: u32 = 4;

    #[test]
    fn keys_for_typing_are_refused() {
        // Ctrl+\, Alt+F10, F9, Print Screen, Ctrl+Shift+A.
        for keys in [(CTRL, 0xdc), (MOD_ALT.0, 0x79), (0, 0x78), (0, 0x2c), (CTRL | SHIFT, 0x41)] {
            assert!(is_allowed(keys), "{keys:x?}");
        }
        // Nothing, A, Shift+A, 5 on the number pad, space, Enter, Backspace.
        for keys in [(CTRL, 0), (0, 0x41), (SHIFT, 0x41), (0, 0x65), (0, 0x20), (0, 0x0d), (0, 0x08)] {
            assert!(!is_allowed(keys), "{keys:x?}");
        }
    }

    #[test]
    fn keys_arrive_one_by_one() {
        let mut list = List::default();
        let packed = |(modifiers, key): Keys| (modifiers << 16 | key) as isize;
        assert_eq!(list.add(1, packed((CTRL, 0xdc))), None);
        assert_eq!(list.add(0, 3), None);
        assert_eq!(list.add(1, packed((CTRL, 0xdc))), None);
        // Twice, or out of order.
        assert_eq!(list.add(1, packed((CTRL, 0xdc))), None);
        assert_eq!(list.add(3, packed((CTRL, 0xdc))), None);
        // One that's refused keeps its place.
        assert_eq!(list.add(2, packed((0, 0x41))), None);
        assert_eq!(list.add(3, packed((0, 0x78))), Some(vec![(CTRL, 0xdc), (0, 0), (0, 0x78)]));
        assert_eq!(list.add(4, packed((0, 0x79))), None);
        // A new list, and an empty one.
        assert_eq!(list.add(0, 0), Some(vec![]));
        list.add(0, isize::MAX);
        assert_eq!(list.count, MOST_KEYS);
        list.add(0, -1);
        assert_eq!(list.count, 0);
    }

    #[test]
    fn only_its_own_command_lines_are_handled() {
        for line in [r#""C:\p\Pirouette.exe""#, r#""C:\p\Pirouette.exe" --autostart"#, "p.exe --ui --settings", "p.exe --keysx"] {
            assert_eq!(handle_command_line(line), None);
        }
        // For a user that isn't this one.
        let code = handle_command_line("p.exe --keys-setup S-1-0-0").unwrap();
        assert_eq!(code, if are_we() { OTHER_USER } else { NO_RIGHTS });
    }

    #[test]
    fn windows_says_who_we_are() {
        assert!(user().unwrap().starts_with("S-1-5-"));
        assert_eq!(is_admin(std::process::id()), are_we());
        assert!(!is_admin(0));
        assert!(folder().unwrap().ends_with(NAME));
        assert!(task_file(r"C:\a & b\x.exe", "S-1").contains(r"<Command>C:\a &amp; b\x.exe</Command>"));
    }
}
