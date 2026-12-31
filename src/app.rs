//! The tray app: hidden window, tray icon, global hotkeys, clip saving,
//! recordings and screenshots.

use crate::prelude::*;

use alloc::sync::Arc;
use core::cell::{Cell, RefCell};

use crate::rt::Mutex;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::config::Config;
use crate::games::GameWatch;
use crate::hotkeys::{self, Hold, Hotkeys, WM_HEARD};
use crate::memory::MemoryLog;
use crate::pipeline::Pipeline;
use crate::record::{self, Recording};
use crate::ring::Ring;
use crate::rt::{self, UiCell, fs, path};
use crate::shot::{self, Shot, What};
use crate::spill::{self, Spill};
use crate::status::{StatusFile, WAITING};
use crate::trouble::{self, Trouble};
use crate::util::{copy_wide, hotkey_name, wide};
use crate::{admin, clock, icon, log, mux, pick, settings, theme, util};

const WM_TRAY: u32 = WM_APP + 1;
const WM_CLIP_SAVED: u32 = WM_APP + 2;
const WM_RECORDING_SAVED: u32 = WM_APP + 4;
// WM_APP + 5 is WM_HEARD.
const WM_SHOT_SAVED: u32 = WM_APP + 6;
/// The hidden top-level window; the Pirouette window finds it by this class.
pub const WINDOW_CLASS: PCWSTR = w!("Pirouette.Recorder");

/// Registered messages other processes post to the window: a second launch,
/// or the Pirouette window after it edited config.toml.
pub fn show_settings_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("Pirouette.ShowSettings")) }
}

pub fn reload_config_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("Pirouette.ReloadConfig")) }
}

/// The window is waiting for a new hotkey (wparam 1) or done with that (0).
/// Windows gives a registered hotkey to nobody else, so without this, pressing
/// the current one would save a clip instead of reaching the window.
fn pause_hotkeys_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("Pirouette.PauseHotkeys")) }
}

const TIMER_STATUS: usize = 1;
/// Brings paused hotkeys back should the window never do it.
const TIMER_HOTKEYS: usize = 2;
const HOTKEY_PAUSE_MS: u32 = 20_000;

const CMD_SAVE: usize = 100;
const CMD_OPEN_FOLDER: usize = 101;
const CMD_SETTINGS: usize = 102;
const CMD_QUIT: usize = 103;
const CMD_RECORD: usize = 104;
const CMD_OPEN_PIROUETTE: usize = 105;
const CMD_SHOT: usize = 106;

/// How long the tray menu takes to fade away, in ms.
const MENU_FADES: u32 = 300;

/// What a click on the notification brings up.
#[derive(Clone, Copy, Default)]
enum Opens {
    #[default]
    Folder,
    Window,
    Settings,
}

type TrayState = (usize, String, Vec<Trouble>, Option<bool>);

struct TrayIcons {
    ok: HICON,
    error: HICON,
    recording: HICON,
}

impl TrayIcons {
    /// A dark tile that reads on light and dark taskbars alike. Errors fade
    /// it; recording adds a red dot.
    fn new() -> Self {
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) as u32;
        Self {
            ok: util::icon_from_rgba(size, &icon::tray(size, 1.0)),
            error: util::icon_from_rgba(size, &icon::tray(size, 0.4)),
            recording: util::icon_from_rgba(size, &icon::tray_recording(size)),
        }
    }
}

impl Drop for TrayIcons {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.ok);
            let _ = DestroyIcon(self.error);
            let _ = DestroyIcon(self.recording);
        }
    }
}

struct App {
    hwnd: HWND,
    cfg: Config,
    ring: Arc<Mutex<Ring>>,
    /// Dropped before the pipeline, so a recording gets everything up to the
    /// moment it's stopped.
    recording: Option<Recording>,
    /// None while waiting for a game.
    pipeline: Option<Pipeline>,
    games: GameWatch,
    memory: MemoryLog,
    spill: Spill,
    icons: TrayIcons,
    showing_error: bool,
    /// What the tray icon last showed: icon, status, audio problem and
    /// recording state.
    tray_shown: Option<TrayState>,
    /// When the pointer last refreshed the tooltip.
    hover_refreshed: i64,
    /// The current audio problem has already been announced.
    audio_warned: bool,
    /// What a click on the notification shown last does.
    toast_opens: Cell<Opens>,
    taskbar_created: u32,
    msg_show_settings: u32,
    msg_reload_config: u32,
    msg_pause_hotkeys: u32,
    status_file: StatusFile,
    hotkeys: Hotkeys,
    helper: admin::Link,
    front: admin::Front,
    /// Apps running as administrator that were noted, and whether the user was
    /// told that a hotkey may not work in them.
    admin_apps: Vec<(String, bool)>,
    /// What the helper sends: it's ready, a hotkey was heard.
    msgs_helper: (u32, u32),
    /// The clip, recording or screenshot saved last.
    last_saved: Option<String>,
}

static APP: UiCell<RefCell<Option<App>>> = UiCell::new(RefCell::new(None));

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.borrow_mut().as_mut().map(f))
}

pub fn current_config() -> Config {
    with_app(|a| a.cfg.clone()).unwrap_or_default()
}

pub fn run(first_run: bool) {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: WINDOW_CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        // A real (hidden) top-level window rather than a message-only one, so we
        // receive the TaskbarCreated broadcast when Explorer restarts.
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            WINDOW_CLASS,
            w!("Pirouette"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap();

        let mut cfg = Config::load();
        if crate::audio::app_capture_supported() && cfg.turn_on_detection() {
            log!("this version finds apps by itself, turning on separate tracks");
            if let Err(e) = cfg.save() {
                log!("couldn't save config: {e}");
            }
        }
        // The startup entry used to be called Bufferless: the one below replaces it.
        if util::remove_legacy_autostart() {
            log!("removed the old Bufferless startup entry");
        }
        if cfg.start_with_windows {
            // Re-point the startup entry at this exe in case it was moved or
            // replaced by a newer build somewhere else.
            util::write_autostart();
        }
        if first_run {
            let _ = cfg.save();
        }
        theme::set_menu_theme(theme::is_dark(cfg.theme));
        spill::clean_up();
        let ring = Arc::new(Mutex::new(Ring::new(cfg.replay_seconds, cfg.spare_seconds())));
        let app = App {
            hwnd,
            ring,
            recording: None,
            pipeline: None,
            games: GameWatch::default(),
            memory: MemoryLog::default(),
            spill: Spill::default(),
            icons: TrayIcons::new(),
            showing_error: false,
            tray_shown: None,
            hover_refreshed: 0,
            audio_warned: false,
            toast_opens: Cell::default(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            msg_show_settings: show_settings_message(),
            msg_reload_config: reload_config_message(),
            msg_pause_hotkeys: pause_hotkeys_message(),
            status_file: StatusFile::default(),
            hotkeys: Hotkeys::default(),
            helper: admin::Link::default(),
            front: admin::Front::default(),
            admin_apps: Vec::new(),
            msgs_helper: admin::to_recorder(),
            last_saved: None,
            cfg,
        };
        // Run as administrator, this still hears a window that isn't.
        for msg in [app.msg_show_settings, app.msg_reload_config, app.msg_pause_hotkeys] {
            admin::allow_from_below(hwnd, msg);
        }
        APP.with(|a| *a.borrow_mut() = Some(app));

        with_app(|a| {
            if a.cfg.admin_games {
                a.helper.start();
            }
            a.start_or_stop_capture();
            a.add_tray_icon();
            a.write_status();
            a.register_hotkeys(false);
            if first_run && a.hotkeys.with(Hold::Refused).is_empty() {
                a.notify(
                    "Pirouette is running",
                    &format!(
                        "Press {} to save the last {} seconds. Close the window and Pirouette keeps running in the tray.",
                        hotkey_name(a.cfg.hotkey_modifiers, a.cfg.hotkey_key),
                        a.cfg.replay_seconds
                    ),
                );
            }
        });
        SetTimer(Some(hwnd), TIMER_STATUS, 2000, None);
        // Launched by hand, the window comes up; started by Windows, only the
        // tray icon, unless the user wants the window then too.
        let by_hand = crate::HAS_WINDOW && !util::launched_at_login();
        if by_hand || with_app(|a| a.cfg.open_window_on_start).unwrap_or(false) {
            open_pirouette();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if let Some(dlg) = settings::window() {
                if IsDialogMessageW(dlg, &msg).as_bool() {
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Dropping the app finishes any recording, then stops the pipeline
        // and joins its threads.
        if let Some(mut app) = APP.with(|a| a.borrow_mut().take()) {
            app.remove_tray_icon();
            app.status_file.remove();
            if app.recording.is_some() {
                log!("finishing the recording before quitting");
            }
        }
    }
}

impl App {
    fn tray_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() }
    }

    fn current_icon(&self) -> HICON {
        if self.recording.is_some() {
            self.icons.recording
        } else if self.showing_error {
            self.icons.error
        } else {
            self.icons.ok
        }
    }

    fn add_tray_icon(&self) {
        let mut nid = self.tray_data();
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = self.current_icon();
        copy_wide(&mut nid.szTip, &self.tooltip());
        nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
        }
    }

    fn remove_tray_icon(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray_data());
        }
    }

    /// What capture is doing.
    fn status(&self) -> String {
        self.pipeline.as_ref().map_or_else(|| WAITING.into(), |p| p.status())
    }

    fn capture_wanted(&mut self) -> bool {
        !self.cfg.only_in_games || self.recording.is_some() || self.games.playing()
    }

    /// Capture runs all the time or, if the user prefers, only while a game
    /// is open. Without it there's no buffer, so it takes no memory.
    fn start_or_stop_capture(&mut self) {
        let wanted = self.capture_wanted();
        if wanted == self.pipeline.is_some() {
            return;
        }
        if wanted {
            self.start_capture();
        } else {
            log!("no game open, capture stopped");
            self.pipeline = None; // joins the threads first
            self.ring.lock().reset();
        }
    }

    fn start_capture(&mut self) {
        self.pipeline = Some(Pipeline::start(&self.cfg, self.ring.clone()));
    }

    fn on_status_timer(&mut self) {
        self.start_or_stop_capture();
        self.check_admin_games();
        self.update_tray(false);
        let ring = &self.ring;
        self.spill.tick(ring);
        self.memory.tick(self.cfg.log_memory, || {
            let ring = ring.lock();
            (ring.bytes(), ring.disk_bytes())
        });
    }

    /// A game that runs as administrator keeps hotkeys from us that belong to
    /// another app too. Better to say so than to have them do nothing.
    fn check_admin_games(&mut self) {
        if self.helper.is_overdue() {
            log!("the administrator listener didn't start");
            self.notify(
                "Hotkeys may not work in some games",
                "The part that listens in games running as administrator didn't start. Turn that setting off and on again.",
            );
            self.toast_opens.set(Opens::Settings);
        }
        let Some(app) = self.front.look() else { return };
        let i = self.admin_apps.iter().position(|(known, _)| known == app).unwrap_or_else(|| {
            log!("{app} runs as administrator");
            self.admin_apps.push((app.to_string(), false));
            self.admin_apps.len() - 1
        });
        // With the setting on, the helper is there or on its way. And only
        // games matter: nobody clips an installer.
        if self.admin_apps[i].1 || self.cfg.admin_games || !fullscreen_app_running() {
            return;
        }
        let shared = self.names_of(Hold::Shared);
        if shared.is_empty() {
            return;
        }
        self.admin_apps[i].1 = true;
        let app = &self.admin_apps[i].0;
        log!("{shared} may not work in {app}: another app has it too");
        let fix = if crate::HAS_WINDOW {
            "Click here to have it work in games that run as administrator."
        } else {
            "Pick another hotkey in Settings."
        };
        self.notify(
            &format!("{shared} may not work here"),
            &format!("{app} runs as administrator, and another app uses {shared} too. {fix}"),
        );
        self.toast_opens.set(Opens::Settings);
    }

    fn audio_problem(&self) -> Vec<Trouble> {
        self.pipeline.as_ref().map(|p| p.audio_problem()).unwrap_or_default()
    }

    fn tooltip(&self) -> String {
        let status = self.status();
        let (buffered, bytes, disk) = {
            let ring = self.ring.lock();
            (ring.seconds(), ring.bytes(), ring.disk_bytes())
        };
        // The ring keeps a few extra seconds so clips can start on a keyframe,
        // but a clip is never longer than the replay length.
        let buffered = buffered.min(self.cfg.replay_seconds);
        let audio = self.audio_problem();
        let buffer = if self.pipeline.is_some() {
            let disk = if disk > 0 { format!(" + {} MB on disk", disk / 1_000_000) } else { String::new() };
            format!("{buffered}s of {}s buffered ({} MB{disk})", self.cfg.replay_seconds, bytes / 1_000_000)
        } else {
            "The replay buffer starts when you open one".into()
        };
        // The tooltip is cut at 127 characters, so with an audio warning
        // the title makes room for it.
        let mut tip = if audio.is_empty() {
            format!("Pirouette\n{status}\n{buffer}")
        } else {
            format!("{status}\n{}\n{buffer}", trouble::line(&audio))
        };
        if let Some(r) = &self.recording {
            let s = r.seconds();
            tip = format!("{tip}\nRecording to a file: {}:{:02}", s / 60, s % 60);
        }
        tip
    }

    fn refresh_tray(&mut self) {
        self.update_tray(true);
    }

    /// The pointer is over the icon: bring the numbers up to date.
    fn on_tray_hover(&mut self) {
        let now = clock::now();
        if now - self.hover_refreshed >= clock::SECOND {
            self.hover_refreshed = now;
            self.refresh_tray();
        }
    }

    /// Without `force` (the timer), Explorer is only bothered when something
    /// other than the buffer numbers changed.
    fn update_tray(&mut self, force: bool) {
        let status = self.status();
        let audio = self.audio_problem();
        self.showing_error = status.contains("error") || !audio.is_empty();
        if audio.is_empty() {
            self.audio_warned = false;
        } else if !self.audio_warned {
            self.audio_warned = true;
            let what = if crate::HAS_WINDOW { "Click here, then on the warning sign, to see how to fix it." } else { "" };
            self.notify("Pirouette can't record audio", &format!("{}\n{what}", trouble::line(&audio)));
            self.toast_opens.set(Opens::Window);
        }
        let recording = self.recording.as_ref().map(|r| r.stopping());
        let state = (self.current_icon().0 as usize, status, audio, recording);
        if force || self.tray_shown.as_ref() != Some(&state) {
            let mut nid = self.tray_data();
            nid.uFlags = NIF_ICON | NIF_TIP | NIF_SHOWTIP;
            nid.hIcon = self.current_icon();
            copy_wide(&mut nid.szTip, &self.tooltip());
            // If Explorer was too busy to take it, the timer tries again.
            let shown = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool();
            self.tray_shown = shown.then_some(state);
        }
        self.write_status();
    }

    /// Refresh status.txt for the Pirouette window (only writes on change).
    fn write_status(&mut self) {
        let video = self.status();
        let audio = self.audio_problem();
        self.status_file.update(&video, &audio, self.cfg.replay_seconds);
    }

    fn notify(&self, title: &str, text: &str) {
        self.toast(title, text, NIIF_NONE | NIIF_NOSOUND);
    }

    fn toast(&self, title: &str, text: &str, flags: NOTIFY_ICON_INFOTIP_FLAGS) {
        self.toast_opens.set(Opens::Folder);
        let mut nid = self.tray_data();
        nid.uFlags = NIF_INFO;
        copy_wide(&mut nid.szInfoTitle, title);
        copy_wide(&mut nid.szInfo, text);
        nid.dwInfoFlags = flags;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Notifications for things going as planned, which can be turned off.
    /// Problems are always shown.
    fn notify_success(&self, title: &str, text: &str) {
        if self.cfg.notifications {
            self.notify_unless_playing(title, text, self.cfg.save_sound);
        }
    }

    /// `heard`: a sound says it too.
    fn notify_unless_playing(&self, title: &str, text: &str, heard: bool) {
        // A pop-up over a borderless game can cost it smoothness for a few
        // seconds, so leave it out when the sound already says it worked.
        if heard && fullscreen_app_running() {
            return;
        }
        self.toast(title, text, NIIF_NONE | NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME);
    }

    fn pause_hotkeys(&mut self, pause: bool) {
        unsafe {
            if pause {
                self.hotkeys.release(self.hwnd);
                SetTimer(Some(self.hwnd), TIMER_HOTKEYS, HOTKEY_PAUSE_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_HOTKEYS);
                self.hotkeys.take(self.hwnd, &self.cfg);
                self.helper.tell(&hotkeys::chosen(&self.cfg));
            }
        }
    }

    /// `chosen`: the user just picked them, so say what's worth knowing.
    fn register_hotkeys(&mut self, chosen: bool) {
        self.hotkeys.take(self.hwnd, &self.cfg);
        self.helper.tell(&hotkeys::chosen(&self.cfg));
        let (ours, shared, refused) = (self.names_of(Hold::Ours), self.names_of(Hold::Shared), self.names_of(Hold::Refused));
        if !ours.is_empty() {
            log!("hotkey {ours} is set");
        }
        if !shared.is_empty() {
            log!("hotkey {shared} belongs to another app too, listening for it");
            if chosen {
                self.notify(
                    "Hotkey set",
                    &format!("Another app uses {shared} too. It works here, but that app will react to it as well."),
                );
            }
        }
        if !refused.is_empty() {
            log!("hotkey {refused} is taken");
            self.notify(
                "Hotkey unavailable",
                &format!("Another app already uses {refused}. Pick a different one in Settings."),
            );
        }
    }

    /// "Alt+F10 and Alt+F9": the hotkeys held that way.
    fn names_of(&self, hold: Hold) -> String {
        let keys = self.hotkeys.with(hold).into_iter().map(|(modifiers, key)| hotkey_name(modifiers, key));
        keys.collect::<Vec<_>>().join(" and ")
    }

    /// `way`: how it was heard first, for the log.
    fn on_hotkey(&mut self, id: i32, way: &str) {
        if !self.hotkeys.is_new(id, unsafe { GetMessageTime() } as u32) {
            return;
        }
        log!("{} hotkey pressed, heard through {way}", hotkeys::name(id));
        match id {
            hotkeys::SAVE => self.save_clip(),
            hotkeys::RECORD => self.toggle_recording(),
            hotkeys::SHOT_SCREEN => self.take_shot(What::Screen, 0),
            hotkeys::SHOT_WINDOW => self.take_shot(What::Window, 0),
            // Pressed again, it closes: a way out when the keyboard stayed
            // with the game.
            _ if pick::cancel() => {}
            _ => self.take_shot(What::Pick, 0),
        }
    }

    /// `delay`: see `Shot::start`.
    fn take_shot(&self, what: What, delay: u32) {
        let hwnd = self.hwnd.0 as usize;
        let tap = self.pipeline.as_ref().map(|p| p.tap.clone());
        Shot::new(what, &self.cfg).start(tap, delay, move |result| post_result(hwnd, WM_SHOT_SAVED, result));
    }

    fn on_shot_saved(&mut self, result: Result<shot::Saved, String>) {
        match result {
            Ok(saved) => {
                let sound = self.cfg.shot_sound;
                if sound {
                    util::play_saved_sound(&self.cfg.save_sound_file);
                }
                if self.cfg.shot_notifications {
                    let size = format!("{} \u{d7} {}", saved.width, saved.height);
                    if let Some(path) = &saved.path {
                        let copied = if saved.copied { ", copied too" } else { "" };
                        self.notify_unless_playing("Screenshot saved", &format!("{} ({size}{copied})", path::file_name(path)), sound);
                    } else {
                        self.notify_unless_playing("Screenshot copied", &format!("{size}, ready to paste"), sound);
                    }
                }
                if saved.path.is_some() {
                    self.last_saved = saved.path;
                }
            }
            Err(e) => {
                util::play_error_sound();
                self.notify("Couldn't take the screenshot", &e);
            }
        }
    }

    fn save_clip(&mut self) {
        // The clip ends at the key press.
        let end = clock::now();
        if !self.ring.lock().has_video() {
            util::play_error_sound();
            let why = if self.pipeline.is_some() {
                "The replay buffer is still empty."
            } else {
                "Pirouette is waiting for a game, as set in Settings. The replay buffer starts when you open one."
            };
            self.notify("Nothing to save yet", why);
            return;
        }
        let folder = self.cfg.save_folder.clone();
        let stem = format!("{} {}", util::foreground_app_name(), util::timestamp());
        let hwnd = self.hwnd.0 as usize;
        let (ring, seconds) = (self.ring.clone(), self.cfg.replay_seconds);
        rt::thread::spawn("save", move || {
            record::wait_for_sound(&ring, end);
            let start = clock::now();
            let clip = ring.lock().snapshot(seconds, end);
            // Only now, so the lock isn't held by a thread that can be starved.
            rt::thread::lower_priority();
            let result = clip
                .ok_or_else(|| "The replay buffer was cleared before it could be saved.".to_string())
                .and_then(|clip| {
                    fs::create_dir_all(&folder)
                        .and_then(|_| {
                            // Two saves within the same second shouldn't overwrite each other.
                            let path = record::unused_path(&folder, &stem);
                            mux::write_mp4(&path, &clip)
                                // Don't leave a broken file behind.
                                .inspect_err(|_| fs::remove(&path))
                                .map(|size| (path, size))
                        })
                        .map_err(|e| e.to_string())
                });
            match &result {
                Ok((p, size)) => log!("saved {p} ({size} bytes) in {} ms", (clock::now() - start) / 10_000),
                Err(e) => log!("save failed: {e}"),
            }
            post_result(hwnd, WM_CLIP_SAVED, result);
        });
    }

    fn play_saved_sound(&self) {
        if self.cfg.save_sound {
            util::play_saved_sound(&self.cfg.save_sound_file);
        }
    }

    fn on_clip_saved(&mut self, result: Result<(String, u64), String>) {
        match result {
            Ok((path, size)) => {
                self.play_saved_sound();
                self.notify_success("Clip saved", &format!("{} ({})", path::file_name(&path), megabytes(size)));
                self.last_saved = Some(path);
            }
            Err(e) => {
                util::play_error_sound();
                self.notify("Couldn't save clip", &e);
            }
        }
    }

    fn toggle_recording(&mut self) {
        match &self.recording {
            Some(r) if r.stopping() => {} // still finishing the file
            Some(r) => {
                log!("recording stopping");
                r.stop();
            }
            None => self.start_recording(),
        }
        self.refresh_tray();
    }

    fn start_recording(&mut self) {
        let folder = self.cfg.save_folder.clone();
        if let Err(e) = fs::create_dir_all(&folder) {
            util::play_error_sound();
            self.notify("Couldn't start recording", &e.to_string());
            return;
        }
        let stem = format!("{} {}", util::foreground_app_name(), util::timestamp());
        let path = record::unused_path(&folder, &stem);
        let hwnd = self.hwnd.0 as usize;
        // Asked for by hand, it needs no game.
        if self.pipeline.is_none() {
            self.start_capture();
        }
        self.recording =
            Some(Recording::start(self.ring.clone(), path, move |outcome| post_result(hwnd, WM_RECORDING_SAVED, outcome)));
        if self.cfg.save_sound {
            util::play_recording_sound();
        }
        let key = hotkey_name(self.cfg.record_hotkey_modifiers, self.cfg.record_hotkey_key);
        let how = if self.cfg.record_hotkey_key != 0 { format!("Press {key} again") } else { "Use the tray menu".into() };
        self.notify_success("Recording", &format!("{how} to stop and save it."));
    }

    fn on_recording_saved(&mut self, outcome: record::Outcome) {
        // The thread is done, so this doesn't block.
        self.recording = None;
        match outcome {
            Ok(saved) => {
                self.play_saved_sound();
                let (m, s) = (saved.seconds / 60, saved.seconds % 60);
                let summary = format!("{} ({m}:{s:02}, {})", path::file_name(&saved.path), megabytes(saved.size));
                if saved.cut_short {
                    // Always worth knowing about, even with notifications off.
                    self.notify("Recording stopped", &format!("The display or capture settings changed. {summary}"));
                } else {
                    self.notify_success("Recording saved", &summary);
                }
                self.last_saved = Some(saved.path);
            }
            Err(e) => {
                util::play_error_sound();
                self.notify("Couldn't save the recording", &e);
            }
        }
        self.refresh_tray();
    }
}

fn fullscreen_app_running() -> bool {
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN)
}

/// "12.3 MB". Integer math on purpose: float formatting costs ~5 KB in the
/// small build.
fn megabytes(bytes: u64) -> String {
    let tenths = (bytes + 50_000) / 100_000;
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

/// Hand a result from a worker thread to the UI thread.
fn post_result<T: 'static>(hwnd: usize, msg: u32, result: T) {
    let boxed = Box::into_raw(Box::new(result));
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as _)), msg, WPARAM(0), LPARAM(boxed as isize));
    }
}

/// Open the clips folder, optionally with a file selected. Called without the
/// app borrowed, since ShellExecute can pump messages.
fn open_folder(folder: &str, select: Option<&String>) {
    let _ = fs::create_dir_all(folder);
    let (file, params) = match select {
        Some(p) => (wide("explorer.exe"), wide(&format!("/select,\"{p}\""))),
        None => (wide(folder), vec![0]),
    };
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(file.as_ptr()), PCWSTR(params.as_ptr()), None, SW_SHOWNORMAL);
    }
}

impl App {
    /// Apply new settings; `save` writes them to config.toml (not wanted when
    /// they were just read from there).
    fn apply(&mut self, new: Config, save: bool) {
        let old = core::mem::replace(&mut self.cfg, new);
        if save {
            if let Err(e) = self.cfg.save() {
                log!("couldn't save config: {e}");
            }
        }
        if old.capture_settings_differ(&self.cfg) && self.pipeline.is_some() {
            log!("capture settings changed, restarting pipeline");
            // The recording keeps what it has so far and ends there.
            if let Some(r) = &self.recording {
                r.stop();
            }
            self.pipeline = None; // joins the old threads first
            self.ring.lock().clear();
        } else {
            let length = |c: &Config| (c.replay_seconds, c.spare_seconds(), c.memory_limit());
            if length(&old) != length(&self.cfg) {
                let mut ring = self.ring.lock();
                ring.set_keep(self.cfg.replay_seconds, self.cfg.spare_seconds());
                ring.set_memory_limit(self.cfg.memory_limit());
            }
        }
        self.start_or_stop_capture();
        if hotkeys::chosen(&old) != hotkeys::chosen(&self.cfg) {
            self.register_hotkeys(true);
        }
        if old.start_with_windows != self.cfg.start_with_windows && !util::set_autostart(self.cfg.start_with_windows) {
            log!("couldn't change the Windows startup entry");
        }
        if old.admin_games != self.cfg.admin_games {
            if self.cfg.admin_games { self.helper.start() } else { self.helper.stop() }
        }
        if old.theme != self.cfg.theme {
            theme::set_menu_theme(theme::is_dark(self.cfg.theme));
        }
        self.refresh_tray();
    }
}

/// Called by the settings window when the user hits Save.
pub fn apply_config(cfg: Config) {
    with_app(|a| a.apply(cfg, true));
}

/// Another program (the Pirouette window) changed config.toml: apply it the way
/// Save in the settings window does, except for writing the file back.
fn reload_config() {
    let Some(new) = Config::try_load() else {
        log!("config reload skipped: config.toml is missing or empty");
        return;
    };
    with_app(|a| {
        if new == a.cfg {
            a.refresh_tray();
        } else {
            log!("config.toml changed, applying it");
            a.apply(new, false);
        }
    });
}

/// Open the settings: a page of the window, or the built-in dialog in a build
/// without one.
fn open_settings() {
    if crate::HAS_WINDOW { open_window("--ui --settings") } else { settings::open(current_config()) }
}

fn open_pirouette() {
    open_window("--ui");
}

/// Launch the Pirouette window: this same exe with `--ui`, in its own
/// process. Falls back to the built-in settings window if that fails. Called
/// without the app borrowed, since ShellExecute can pump messages.
fn open_window(args: &str) {
    let exe = path::current_exe();
    let (file, args, dir) = (wide(&exe), wide(args), wide(path::sibling(&exe, "").trim_end_matches('\\')));
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR(args.as_ptr()),
            PCWSTR(dir.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        return;
    }
    let problem = "Couldn't open the Pirouette window";
    log!("open pirouette: {problem}");
    settings::open(current_config());
    with_app(|a| a.notify("Pirouette", problem));
}

fn handle_command(cmd: usize) {
    match cmd {
        CMD_OPEN_PIROUETTE => open_pirouette(),
        CMD_SAVE => {
            with_app(|a| a.save_clip());
        }
        CMD_RECORD => {
            with_app(|a| a.toggle_recording());
        }
        CMD_SHOT => {
            with_app(|a| a.take_shot(What::Pick, MENU_FADES));
        }
        CMD_OPEN_FOLDER => {
            if let Some(folder) = with_app(|a| a.cfg.save_folder.clone()) {
                open_folder(&folder, None);
            }
        }
        CMD_SETTINGS => open_settings(),
        CMD_QUIT => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            with_app(|a| a.on_hotkey(wparam.0 as i32, "Windows"));
            LRESULT(0)
        }
        WM_HEARD => {
            with_app(|a| a.on_hotkey(wparam.0 as i32, if lparam.0 == 1 { "the keyboard hook" } else { "raw input" }));
            LRESULT(0)
        }
        WM_TRAY => {
            // NOTIFYICON_VERSION_4: the event is in the low word of lparam.
            match (lparam.0 & 0xffff) as u32 {
                WM_CONTEXTMENU => {
                    // The menu runs a modal loop that dispatches messages back
                    // into this wndproc, so the app must not be borrowed meanwhile.
                    if let Some((hwnd, cfg, recording)) =
                        with_app(|a| (a.hwnd, a.cfg.clone(), a.recording.as_ref().map(|r| r.stopping())))
                    {
                        handle_command(show_menu(hwnd, &cfg, recording));
                    }
                }
                WM_LBUTTONDBLCLK => open_pirouette(),
                WM_MOUSEMOVE => {
                    with_app(|a| a.on_tray_hover());
                }
                NIN_BALLOONUSERCLICK => {
                    let with = with_app(|a| (a.toast_opens.get(), a.cfg.save_folder.clone(), a.last_saved.clone()));
                    match with {
                        Some((Opens::Folder, folder, clip)) => open_folder(&folder, clip.as_ref()),
                        Some((Opens::Window, ..)) => open_pirouette(),
                        Some((Opens::Settings, ..)) => open_settings(),
                        None => {}
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLIP_SAVED => {
            let result = unsafe { Box::from_raw(lparam.0 as *mut Result<(String, u64), String>) };
            with_app(|a| a.on_clip_saved(*result));
            LRESULT(0)
        }
        WM_RECORDING_SAVED => {
            let outcome = unsafe { Box::from_raw(lparam.0 as *mut record::Outcome) };
            with_app(|a| a.on_recording_saved(*outcome));
            LRESULT(0)
        }
        WM_SHOT_SAVED => {
            let result = unsafe { Box::from_raw(lparam.0 as *mut Result<shot::Saved, String>) };
            with_app(|a| a.on_shot_saved(*result));
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_STATUS => {
            with_app(|a| a.on_status_timer());
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_HOTKEYS => {
            with_app(|a| a.pause_hotkeys(false));
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // Light/dark switches arrive as "ImmersiveColorSet"; just redraw.
            with_app(|a| {
                a.icons = TrayIcons::new();
                theme::set_menu_theme(theme::is_dark(a.cfg.theme));
                a.refresh_tray();
            });
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => {
            // The rest are registered messages, whose numbers aren't constants.
            let (ready, heard) = with_app(|a| a.msgs_helper).unwrap_or_default();
            if msg == ready && msg != 0 {
                with_app(|a| {
                    a.helper.is_ready(wparam.0);
                    a.helper.tell(&hotkeys::chosen(&a.cfg));
                });
                return LRESULT(0);
            }
            if msg == heard && msg != 0 {
                with_app(|a| a.on_hotkey(wparam.0 as i32, "the administrator listener"));
                return LRESULT(0);
            }
            let (taskbar, show, reload, pause) = with_app(|a| {
                (
                    msg == a.taskbar_created,
                    msg == a.msg_show_settings,
                    msg == a.msg_reload_config,
                    msg == a.msg_pause_hotkeys,
                )
            })
            .unwrap_or_default();
            if taskbar && msg != 0 {
                with_app(|a| a.add_tray_icon());
            } else if show {
                open_settings();
            } else if reload {
                reload_config();
            } else if pause {
                with_app(|a| a.pause_hotkeys(wparam.0 != 0));
            } else {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            LRESULT(0)
        }
    }
}

/// `recording`: None when idle, Some(stopping) while recording.
fn show_menu(hwnd: HWND, cfg: &Config, recording: Option<bool>) -> usize {
    unsafe {
        let menu = CreatePopupMenu().unwrap();
        let with_key = |label: &str, modifiers: u32, key: u32| {
            if key == 0 { label.to_string() } else { format!("{label}\t{}", hotkey_name(modifiers, key)) }
        };
        let save_label = with_key("Save clip", cfg.hotkey_modifiers, cfg.hotkey_key);
        let (record_label, record_flags) = match recording {
            None => (with_key("Start recording", cfg.record_hotkey_modifiers, cfg.record_hotkey_key), MF_STRING),
            Some(false) => (with_key("Stop recording", cfg.record_hotkey_modifiers, cfg.record_hotkey_key), MF_STRING),
            Some(true) => ("Saving recording...".to_string(), MF_STRING | MF_GRAYED),
        };
        let shot_label = with_key("Take a screenshot", cfg.shot_pick_modifiers, cfg.shot_pick_key);
        let items = [
            (CMD_OPEN_PIROUETTE, "Open Pirouette", MF_STRING),
            (CMD_SAVE, save_label.as_str(), MF_STRING),
            (CMD_RECORD, record_label.as_str(), record_flags),
            (CMD_SHOT, shot_label.as_str(), MF_STRING),
            (CMD_OPEN_FOLDER, "Open clips folder", MF_STRING),
            (CMD_SETTINGS, "Settings...", MF_STRING),
            (0, "", MF_SEPARATOR),
            (CMD_QUIT, "Quit", MF_STRING),
        ];
        for (id, label, flags) in items {
            if id == CMD_SHOT && !cfg.screenshots {
                continue;
            }
            if id == 0 {
                let _ = AppendMenuW(menu, flags, 0, None);
            } else {
                let text = wide(label);
                let _ = AppendMenuW(menu, flags, id, PCWSTR(text.as_ptr()));
            }
        }
        let _ = SetMenuDefaultItem(menu, CMD_OPEN_PIROUETTE as u32, 0);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Required so the menu closes when clicking elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        cmd.0 as usize
    }
}

