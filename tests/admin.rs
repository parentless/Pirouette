//! The real exe, run as a normal app while a window that runs as administrator
//! is in front: which hotkeys does it hear? Without its helper, only those that
//! no other app has. With it, all of them.
//!
//! This puts the helper in Program Files and takes it away again, and uses the
//! real settings folder, so it only runs on the build server.
#![cfg(windows)]

use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SDDL_REVISION_1,
};
use windows::Win32::Security::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PWSTR, w};

const EXE: &str = env!("CARGO_BIN_EXE_pirouette");
const TASK: &str = "Pirouette Keys";
const F22: u32 = 0x85;
const F23: u32 = 0x86;

/// Straight to stderr, as the test runner hides eprintln!.
fn say(text: &str) {
    let _ = writeln!(std::io::stderr(), "administrator test: {text}");
}

fn until(for_ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(for_ms);
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    done()
}

fn our_token() -> HANDLE {
    let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token).unwrap() };
    token
}

fn user(token: HANDLE) -> String {
    unsafe {
        let (mut buf, mut len) = ([0u64; 32], 0);
        GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), 256, &mut len).unwrap();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid, &mut text).unwrap();
        text.to_string().unwrap()
    }
}

fn is_elevated(token: HANDLE) -> bool {
    let (mut e, mut len) = (TOKEN_ELEVATION::default(), 0);
    unsafe { GetTokenInformation(token, TokenElevation, Some(&mut e as *mut _ as *mut c_void), 4, &mut len).unwrap() };
    e.TokenIsElevated != 0
}

/// Start the recorder the way it runs on everyone's PC: without the rights this
/// test has. Returns its process.
fn start_as_normal_app(user: &str) -> HANDLE {
    unsafe {
        let mut token = HANDLE::default();
        CreateRestrictedToken(our_token(), LUA_TOKEN, None, None, None, &mut token).unwrap();
        // Medium, like everything that isn't started as administrator.
        let mut medium = PSID::default();
        ConvertStringSidToSidW(w!("S-1-16-8192"), &mut medium).unwrap();
        let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: medium, Attributes: 0x20 } };
        let size = size_of_val(&label) as u32 + GetLengthSid(medium);
        SetTokenInformation(token, TokenIntegrityLevel, &label as *const _ as _, size).unwrap();
        // What it makes would only be for administrators otherwise.
        let mut access = PSECURITY_DESCRIPTOR::default();
        let text = HSTRING::from(format!("D:(A;;GA;;;{user})(A;;GA;;;SY)(A;;GA;;;BA)"));
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&text, SDDL_REVISION_1, &mut access, None).unwrap();
        let (mut there, mut list, mut by_default) = (BOOL(0), std::ptr::null_mut(), BOOL(0));
        GetSecurityDescriptorDacl(access, &mut there, &mut list, &mut by_default).unwrap();
        let list = TOKEN_DEFAULT_DACL { DefaultDacl: list };
        SetTokenInformation(token, TokenDefaultDacl, &list as *const _ as _, size_of_val(&list) as u32).unwrap();

        // As Windows starts it at sign-in: no window.
        let mut line: Vec<u16> = format!("\"{EXE}\" --autostart\0").encode_utf16().collect();
        let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut started = PROCESS_INFORMATION::default();
        let line = Some(PWSTR(line.as_mut_ptr()));
        CreateProcessAsUserW(
            Some(token), None, line, None, None, false, PROCESS_CREATION_FLAGS(0), None, None, &start, &mut started,
        )
        .unwrap();
        let _ = CloseHandle(started.hThread);
        started.hProcess
    }
}

/// A window of this process, which runs as administrator, in front. It also has
/// Ctrl+F22 for a hotkey.
fn open_admin_window() -> HWND {
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let style = WS_POPUP | WS_VISIBLE;
        let hwnd =
            CreateWindowExW(WS_EX_TOPMOST, w!("STATIC"), w!("game"), style, 0, 0, 400, 300, None, None, None, None).unwrap();
        RegisterHotKey(Some(hwnd), 1, MOD_CONTROL, F22).unwrap();
        tell.send(hwnd.0 as usize).unwrap();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    });
    HWND(told.recv().unwrap() as _)
}

fn send(vk: u32, up: bool) {
    let flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(vk as u16), dwFlags: flags, ..Default::default() };
    let input = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } };
    assert_eq!(unsafe { SendInput(&[input], size_of::<INPUT>() as i32) }, 1);
    std::thread::sleep(Duration::from_millis(150));
}

fn write_config(folder: &Path, key: u32, admin_games: bool) {
    let text = format!(
        "save_folder = '{}'\nhotkey_modifiers = 2\nhotkey_key = {key}\nrecord_hotkey_key = 0\nscreenshots = false\n\
         save_sound = false\nseparate_audio_tracks = false\nadmin_games = {admin_games}\n",
        folder.join("clips").display()
    );
    std::fs::write(folder.join("config.toml"), text).unwrap();
}

struct Recorder {
    folder: PathBuf,
    front: HWND,
    process: HANDLE,
}

impl Drop for Recorder {
    /// Also when something went wrong, so it isn't in the other tests' way.
    fn drop(&mut self) {
        if let Some(hwnd) = window(w!("Pirouette.Recorder")) {
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        unsafe {
            if WaitForSingleObject(self.process, 20_000).0 != 0 {
                let _ = TerminateProcess(self.process, 1);
            }
            let mut code = 0;
            let _ = GetExitCodeProcess(self.process, &mut code);
            say(&format!("the recorder ended with {code:#x}. Its log:\n{}", self.log()));
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl Recorder {
    fn configure(&self, key: u32, admin_games: bool) {
        write_config(&self.folder, key, admin_games);
        let hwnd = window(w!("Pirouette.Recorder")).expect("the recorder is gone");
        unsafe {
            let reload = RegisterWindowMessageW(w!("Pirouette.ReloadConfig"));
            PostMessageW(Some(hwnd), reload, WPARAM(0), LPARAM(0)).unwrap();
        }
    }

    fn log(&self) -> String {
        std::fs::read(self.folder.join("pirouette.log")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
    }

    fn logs(&self, text: &str, for_ms: u64) -> bool {
        until(for_ms, || self.log().contains(text))
    }

    /// Press Ctrl+key with the window in front. How was it heard, if at all?
    fn press(&self, key: u32) -> Option<String> {
        const HEARD: &str = "save hotkey pressed, heard through ";
        unsafe {
            let _ = SetForegroundWindow(self.front);
        }
        assert!(until(3000, || unsafe { GetForegroundWindow() } == self.front), "the window isn't in front");
        let before = self.log().matches(HEARD).count();
        for (vk, up) in [(0x11, false), (key, false), (key, true), (0x11, true)] {
            send(vk, up);
        }
        until(1500, || self.log().matches(HEARD).count() > before);
        let log = self.log();
        let new: Vec<_> = log.split(HEARD).skip(1 + before).map(|l| l.lines().next().unwrap_or_default().to_string()).collect();
        assert!(new.len() < 2, "one press counted as {new:?}");
        new.into_iter().next()
    }
}

fn window(class: windows::core::PCWSTR) -> Option<HWND> {
    unsafe { FindWindowW(class, None) }.ok()
}

fn has_task() -> bool {
    Command::new("schtasks.exe").args(["/query", "/tn", TASK]).output().unwrap().status.success()
}

#[test]
fn hotkeys_work_in_front_of_an_administrator() {
    let token = our_token();
    if std::env::var_os("CI").is_none() || !is_elevated(token) {
        return say("SKIPPED: only on the build server, as administrator");
    }
    let user = user(token);
    // The recorder asks Windows for it, so it can't be sent elsewhere.
    let folder = Path::new(&std::env::var_os("APPDATA").unwrap()).join("pirouette");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    write_config(&folder, F23, false);
    let r = Recorder { folder, front: open_admin_window(), process: start_as_normal_app(&user) };
    let helper = Path::new(&std::env::var_os("ProgramFiles").unwrap()).join(TASK).join(format!("{TASK}.exe"));

    assert!(r.logs("hotkey Ctrl+F23 is set", 30_000), "it didn't start");
    let alone = r.press(F23);

    r.configure(F22, false);
    assert!(r.logs("hotkey Ctrl+F22 belongs to another app too", 10_000));
    let shared = r.press(F22);

    // What the switch in the settings does, but for Windows' question.
    let ended = Command::new(EXE).args(["--keys-setup", &user]).status().unwrap();
    assert!(ended.success(), "setting up: {ended}");
    assert!(has_task() && helper.exists());
    r.configure(F22, true);
    assert!(r.logs("the administrator listener is ready", 30_000));
    std::thread::sleep(Duration::from_millis(500));
    let helped = r.press(F22);
    let again = r.press(F22);

    // Turned off, it takes itself away.
    r.configure(F22, false);
    let gone = until(20_000, || window(w!("Pirouette.Keys")).is_none() && !has_task() && !helper.exists());

    say(&format!("only ours: {alone:?}; shared: {shared:?}; shared, with the helper: {helped:?}, {again:?}; gone: {gone}"));
    assert!(!r.log().contains("running as administrator already"));
    assert_eq!(alone.as_deref(), Some("Windows"));
    assert_eq!(shared, None, "it was heard without the helper, so what is the helper for?");
    assert_eq!((helped.as_deref(), again.as_deref()), (Some("the administrator listener"), Some("the administrator listener")));
    assert!(gone);
}
