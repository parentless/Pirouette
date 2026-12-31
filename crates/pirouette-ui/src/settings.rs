//! Everything the Settings page can change. Changes are written to config.toml
//! right away, and the recorder is told to read it again.
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use gpui::{App, Bounds, Context, KeyDownEvent, PathPromptOptions, Pixels, ScrollHandle, SharedString};
use pirouette_core::settings::{COMPRESS_SIZES, format_list};

use crate::anim::Tween;
use crate::app::{PirouetteApp, Tab};
use crate::backend;
use crate::hotkey::{self, Press, Step};
use crate::jobs::{self, Tx};
use crate::msg::Msg;
use crate::platform;
use crate::recorder::Hevc;
use crate::shots::KINDS;
use crate::view_settings::Part;

/// A setting (or action) that opens a list to pick from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pick {
    Replay,
    Display,
    Resolution,
    Fps,
    Bitrate,
    Output,
    Microphone,
    Volume,
    CompressSize,
    /// Not a setting: adds a track for an app that has sound open.
    App,
}

pub struct Choice {
    pub label: SharedString,
    pub note: &'static str,
    pub on: bool,
}

/// The list that's open.
pub struct OpenPick {
    pub pick: Pick,
    pub ver: u64,
    /// The choice the arrow keys are on.
    pub sel: Option<usize>,
    pub scroll: ScrollHandle,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hotkey {
    Save,
    Record,
    ShotScreen,
    ShotWindow,
    ShotPick,
}

/// Waiting for a new hotkey.
pub struct Recording {
    pub hotkey: Hotkey,
    pub held: u32,
    ver: u64,
}

/// Shorter than the recorder's own limit on doing without its hotkeys.
const HOTKEY_WAIT: Duration = Duration::from_secs(15);

impl Pick {
    /// The key in config.toml and the usual values, for numbers.
    fn numbers(self) -> Option<(&'static str, &'static [u32])> {
        Some(match self {
            Pick::Replay => ("replay_seconds", &[15, 30, 60, 90, 120, 180, 300, 600, 1200]),
            Pick::Resolution => ("resolution", &[0, 1440, 1080, 900, 720]),
            Pick::Fps => ("fps", &[30, 60, 90, 120, 144, 165, 240, 360]),
            Pick::Bitrate => ("bitrate_mbps", &[5, 8, 10, 12, 15, 20, 25, 30, 35, 40, 50, 60, 80, 100, 120, 150]),
            Pick::Volume => ("microphone_volume", &[25, 50, 75, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400]),
            Pick::CompressSize => ("compress_mb", &COMPRESS_SIZES),
            Pick::Display | Pick::Output | Pick::Microphone | Pick::App => return None,
        })
    }

    pub fn describe(self, v: u32) -> (String, &'static str) {
        match self {
            Pick::Replay => (length(v), ""),
            Pick::Resolution if v == 0 => ("Same as display".into(), ""),
            Pick::Resolution => (format!("{v}p"), ""),
            Pick::Fps => (format!("{v} fps"), ""),
            Pick::Bitrate => (format!("{v} Mbps"), ""),
            Pick::Volume => (format!("{v}%"), ""),
            Pick::CompressSize => {
                let note = match v {
                    20 => "Discord, free",
                    50 => "Nitro Basic",
                    _ => "",
                };
                (format!("{v} MB"), note)
            }
            Pick::Display | Pick::Output | Pick::Microphone | Pick::App => (String::new(), ""),
        }
    }
}

impl Hotkey {
    pub const ALL: [Hotkey; 5] = [Hotkey::Save, Hotkey::Record, Hotkey::ShotScreen, Hotkey::ShotWindow, Hotkey::ShotPick];

    /// As the settings call it.
    pub fn name(self) -> &'static str {
        match self {
            Hotkey::Save => "Save clip",
            Hotkey::Record => "Record",
            Hotkey::ShotScreen => "Full screen",
            Hotkey::ShotWindow => "Window",
            Hotkey::ShotPick => "Pick",
        }
    }

    fn keys(self) -> (&'static str, &'static str) {
        match self {
            Hotkey::Save => ("hotkey_modifiers", "hotkey_key"),
            Hotkey::Record => ("record_hotkey_modifiers", "record_hotkey_key"),
            Hotkey::ShotScreen => ("shot_screen_modifiers", "shot_screen_key"),
            Hotkey::ShotWindow => ("shot_window_modifiers", "shot_window_key"),
            Hotkey::ShotPick => ("shot_pick_modifiers", "shot_pick_key"),
        }
    }
}

/// "45 seconds", "1.5 minutes".
fn length(secs: u32) -> String {
    match secs {
        60 => "1 minute".into(),
        _ if secs < 60 || !secs.is_multiple_of(30) => format!("{secs} seconds"),
        _ if secs.is_multiple_of(60) => format!("{} minutes", secs / 60),
        _ => format!("{}.5 minutes", secs / 60),
    }
}

/// The usual values, plus the current one if it was set by hand.
fn with_current(values: &[u32], current: u32) -> Vec<u32> {
    let mut v = values.to_vec();
    if !v.contains(&current) {
        // Resolutions run downwards, from "same as display".
        let falling = v.len() > 2 && v[1] > v[2];
        let at = if falling { v.iter().skip(1).position(|&x| x < current).map(|i| i + 1) } else { v.iter().position(|&x| x > current) };
        v.insert(at.unwrap_or(v.len()), current);
    }
    v
}

/// (name, apps) of an app track, "Name: app.exe, other.exe".
pub fn track_parts(track: &str) -> (&str, &str) {
    let (name, apps) = track.split_once(':').unwrap_or(("", track));
    (name.trim(), apps.trim())
}

/// Whether one of the apps of a track is among those `running` (lowercase exe
/// names). The recorder's way of reading a track, see `AppTrack` there.
pub fn track_is_open(track: &str, running: &HashSet<String>) -> bool {
    let apps = track_parts(track).1.split(',').map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty());
    apps.map(|a| if a.ends_with(".exe") { a } else { a + ".exe" }).any(|a| running.contains(&a))
}

/// A typed app track made complete: "discord" is "discord: discord.exe".
fn tidy_track(text: &str) -> Option<String> {
    let (name, apps) = track_parts(text);
    let apps: Vec<String> = apps
        .split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|a| if a.to_lowercase().ends_with(".exe") { a.to_string() } else { format!("{a}.exe") })
        .collect();
    let first = apps.first()?;
    let name = if name.is_empty() { &first[..first.len() - 4] } else { name };
    Some(format!("{name}: {}", apps.join(", ")))
}

/// Writes settings in the order they were changed.
pub fn start_saver(tx: &Tx) -> Sender<Vec<(&'static str, String)>> {
    let (saver, changes) = std::sync::mpsc::channel::<Vec<(&'static str, String)>>();
    jobs::spawn(tx, "settings", move |tx| {
        while let Ok(mut batch) = changes.recv() {
            // Applying them together restarts the recorder's capture only once.
            while let Ok(more) = changes.try_recv() {
                batch.extend(more);
            }
            match backend::save_keys(&batch) {
                Ok(()) => platform::notify_reload(),
                Err(e) => jobs::toast(tx, format!("Couldn't save settings: {e}"), true),
            }
        }
    });
    saver
}

impl PirouetteApp {
    pub fn show_settings(&mut self, cx: &mut Context<Self>) {
        if !self.leave_editor(cx) {
            return;
        }
        self.close_menu(false, cx);
        self.close_drawer(cx);
        self.go_hover.clear();
        self.tab = Tab::Settings;
        self.ask_devices();
        cx.notify();
    }

    /// The settings, at their Audio tab.
    pub fn show_audio_settings(&mut self, cx: &mut Context<Self>) {
        self.show_settings(cx);
        self.show_part(Part::Audio, cx);
    }

    /// Displays and audio devices come and go, so ask each time they're shown.
    pub fn ask_devices(&self) {
        self.ask_running();
        jobs::spawn(&self.tx, "devices", |tx| {
            let devices = backend::devices();
            let _ = tx.send(Msg::Devices(devices.clone()));
            let _ = tx.send(Msg::Hevc(backend::hevc(&devices)));
        });
    }

    pub fn save(&self, changes: Vec<(&'static str, String)>) {
        let _ = self.saver.send(changes);
    }

    /// The recorder's file may have changed while this window was in the
    /// background.
    pub fn reload_config(&mut self) {
        if backend::is_demo() {
            return; // nothing is saved there
        }
        let new = backend::load_config();
        if new != self.config {
            self.config = new;
            self.slides.clear();
            self.unpick_deleted();
            self.fill_drawer();
        }
    }

    /// Where the switch or segmented control of a setting is, easing towards
    /// where it belongs.
    pub fn slide(&mut self, key: &'static str, now: Instant) -> f32 {
        let to = match key {
            "gpu_priority" => ["low", "normal", "high"].iter().position(|v| *v == self.config.gpu_priority).unwrap_or(1) as f32,
            "theme" => ["system", "light", "dark"].iter().position(|v| *v == self.config.theme).unwrap_or(0) as f32,
            "video_format" => (self.config.video_format == "hevc") as u8 as f32,
            "shot_format" => (self.config.shot_format == "jpg") as u8 as f32,
            // Not settings: the switch in the sidebar, and the filter on the
            // page with the screenshots.
            "side" => (self.side == Tab::Shots) as u8 as f32,
            "shot_kind" => KINDS.iter().position(|(kind, _)| *kind == self.shots.kind).unwrap_or(0) as f32,
            _ => self.config.flag(key).is_some_and(|on| *on) as u8 as f32,
        };
        let slide = self.slides.entry(key).or_insert_with(|| Tween::at(to));
        if slide.target() != to {
            slide.retarget(now, to, Duration::from_millis(210));
        }
        slide.value(now)
    }

    pub fn toggle_setting(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let Some(on) = self.config.flag(key).map(|v| !*v) else { return };
        if key == "admin_games" {
            return self.ask_for_admin_games(on);
        }
        if key == "start_with_windows" && !backend::set_autostart(on) {
            self.say("Windows didn't let Pirouette change its startup entry", true, cx);
            return;
        }
        if let Some(v) = self.config.flag(key) {
            *v = on;
        }
        let mut changes = vec![(key, on.to_string())];
        if key == "save_sound" {
            // Without a setting of its own, screenshots would follow.
            changes.push(("shot_sound", self.config.shot_sound.to_string()));
        }
        if key == "shot_save" && !on {
            // Or they'd go nowhere.
            self.config.shot_copy = true;
            changes.push(("shot_copy", "true".into()));
        }
        self.save(changes);
        self.ask_running();
        cx.notify();
    }

    /// The switch moves once Windows has said yes.
    fn ask_for_admin_games(&mut self, on: bool) {
        if std::mem::replace(&mut self.admin_asking, true) {
            return;
        }
        jobs::spawn(&self.tx, "admin games", move |tx| {
            let _ = tx.send(Msg::AdminGames(backend::set_admin_games(on).map(|()| on)));
        });
    }

    pub fn on_admin_games(&mut self, result: Result<bool, String>, cx: &mut Context<Self>) {
        self.admin_asking = false;
        match result {
            Ok(on) => {
                self.config.admin_games = on;
                self.save(vec![("admin_games", on.to_string())]);
            }
            Err(why) => self.say(why, true, cx),
        }
        cx.notify();
    }

    /// `gpu_priority`, `theme`, `accent`, `video_format` or `shot_format`.
    pub fn set_word(&mut self, key: &'static str, value: &str, cx: &mut Context<Self>) {
        let field = match key {
            "theme" => &mut self.config.theme,
            "accent" => &mut self.config.accent,
            "video_format" => &mut self.config.video_format,
            "shot_format" => &mut self.config.shot_format,
            _ => &mut self.config.gpu_priority,
        };
        if field != value {
            *field = value.into();
            self.save(vec![(key, value.into())]);
            cx.notify();
        }
    }

    /// HEVC only when it works, so nobody ends up with clips they can't watch.
    pub fn set_format(&mut self, format: &'static str, cx: &mut Context<Self>) {
        let why = match self.hevc {
            _ if format == "h264" => None,
            Hevc::Works => None,
            Hevc::Unknown => Some("Still checking whether this PC can do HEVC"),
            Hevc::NoEncoder => Some("Your graphics card can't record HEVC"),
            Hevc::NoDecoder => Some("Windows can't play HEVC yet. Add the extension first."),
        };
        match why {
            Some(why) => self.say(why, false, cx),
            None => self.set_word("video_format", format, cx),
        }
    }

    pub fn get_hevc(&mut self, cx: &mut Context<Self>) {
        // "HEVC Video Extensions" by Microsoft.
        if let Err(e) = platform::open_system("ms-windows-store://pdp/?ProductId=9NMZLZ57R3T7", "") {
            self.say(format!("Couldn't open the Microsoft Store: {e}"), true, cx);
        }
    }

    // --------------------------------------------------------------- lists

    fn number(&self, key: &str) -> u32 {
        self.config.clone().number(key).map_or(0, |(v, _)| *v)
    }

    /// (id, name) of what an audio device setting can be, the default first.
    /// A device that isn't there keeps its place, so it can be left as it is.
    fn audio_choices(&self, pick: Pick) -> (Vec<(String, String)>, &str) {
        let (list, current, default) = match pick {
            Pick::Output => (&self.devices.outputs, self.config.system_audio_device.as_str(), "Default output"),
            _ => (&self.devices.microphones, self.config.microphone_device.as_str(), "Default microphone"),
        };
        let mut v = vec![(String::new(), default.to_string())];
        v.extend(list.iter().cloned());
        if !v.iter().any(|(id, _)| id == current) {
            v.push((current.to_string(), "Not connected right now".into()));
        }
        (v, current)
    }

    pub fn choices(&self, pick: Pick) -> Vec<Choice> {
        if let Some((key, values)) = pick.numbers() {
            let current = self.number(key);
            return with_current(values, current)
                .into_iter()
                .map(|v| {
                    let (label, note) = pick.describe(v);
                    Choice { label: label.into(), note, on: v == current }
                })
                .collect();
        }
        let plain = |label: String, on: bool| Choice { label: label.into(), note: "", on };
        match pick {
            Pick::Output | Pick::Microphone => {
                let (list, current) = self.audio_choices(pick);
                list.into_iter().map(|(id, name)| plain(name, id == current)).collect()
            }
            Pick::App => self.apps.iter().map(|exe| plain(exe.clone(), false)).collect(),
            _ => {
                let current = self.config.monitor as usize;
                let known = self.devices.displays.len();
                (0..known.max(current + 1))
                    // Of the displays that aren't there, only the chosen one.
                    .filter(|&i| i < known || i == current)
                    .map(|i| plain(self.devices.displays.get(i).cloned().unwrap_or(format!("Display {}", i + 1)), i == current))
                    .collect()
            }
        }
    }

    /// What a setting is now, for its button.
    pub fn picked(&self, pick: Pick) -> SharedString {
        self.choices(pick).into_iter().find(|c| c.on).map_or("".into(), |c| c.label)
    }

    pub fn open_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        self.stop_recording_hotkey();
        let ver = self.next_id();
        let sel = self.choices(pick).iter().position(|c| c.on);
        let scroll = ScrollHandle::new();
        if let Some(i) = sel {
            scroll.scroll_to_item(i);
        }
        self.pick = Some(OpenPick { pick, ver, sel, scroll });
        cx.notify();
    }

    pub fn close_pick(&mut self, cx: &mut Context<Self>) {
        self.pick = None;
        cx.notify();
    }

    pub fn choose(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(OpenPick { pick, .. }) = self.pick.take() else { return };
        cx.notify();
        if let Some((key, values)) = pick.numbers() {
            let current = self.number(key);
            let Some(&v) = with_current(values, current).get(i).filter(|v| **v != current) else { return };
            if let Some((field, _)) = self.config.number(key) {
                *field = v;
            }
            self.save(vec![(key, v.to_string())]);
            return;
        }
        match pick {
            Pick::Output | Pick::Microphone => {
                let (list, current) = self.audio_choices(pick);
                let Some((id, _)) = list.get(i).filter(|(id, _)| id != current).cloned() else { return };
                let (key, field) = if pick == Pick::Output {
                    ("system_audio_device", &mut self.config.system_audio_device)
                } else {
                    ("microphone_device", &mut self.config.microphone_device)
                };
                *field = id.clone();
                self.save(vec![(key, id)]);
            }
            Pick::App => {
                if let Some(exe) = self.apps.get(i).cloned() {
                    self.add_track(&exe, cx);
                }
            }
            _ => {
                if i as u32 != self.config.monitor {
                    self.config.monitor = i as u32;
                    self.save(vec![("monitor", i.to_string())]);
                }
            }
        }
    }

    pub fn pick_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(open) = self.pick.as_ref() else { return };
        let (n, sel) = (self.choices(open.pick).len(), open.sel);
        let to = match key {
            "escape" => return self.close_pick(cx),
            "enter" | "space" => return sel.map_or((), |i| self.choose(i, cx)),
            "down" => sel.map_or(0, |i| (i + 1).min(n.saturating_sub(1))),
            "up" => sel.map_or(n.saturating_sub(1), |i| i.saturating_sub(1)),
            "home" => 0,
            "end" => n.saturating_sub(1),
            _ => return,
        };
        if let Some(open) = self.pick.as_mut() {
            open.sel = Some(to);
            open.scroll.scroll_to_item(to);
        }
        cx.notify();
    }

    // ---------------------------------------------------------- app tracks

    /// Ask which apps have sound open; the answer opens the list.
    pub fn ask_apps(&self) {
        jobs::spawn(&self.tx, "apps", |tx| {
            let _ = tx.send(Msg::Apps(backend::apps_with_audio()));
        });
    }

    pub fn on_apps(&mut self, apps: Vec<String>, cx: &mut Context<Self>) {
        if self.tab != Tab::Settings || self.editing() {
            return;
        }
        if apps.is_empty() {
            self.say("No apps are playing sound right now. You can type one instead.", false, cx);
            return;
        }
        self.apps = apps;
        self.open_pick(Pick::App, cx);
    }

    /// The list of app tracks is on screen and has something in it.
    fn shows_tracks(&self) -> bool {
        let at_audio = self.tab == Tab::Settings && !self.editing() && self.part == Part::Audio;
        at_audio && self.config.separate_audio_tracks && !self.config.app_tracks.is_empty()
    }

    /// Ask what's running, if that matters for what's on screen.
    pub fn ask_running(&self) {
        if self.shows_tracks() {
            jobs::spawn(&self.tx, "running", |tx| {
                let _ = tx.send(Msg::Running(backend::running_apps()));
            });
        }
    }

    /// Returns whether an app track's app was opened or closed.
    pub fn on_running(&mut self, now: HashSet<String>) -> bool {
        let before = self.running.replace(now);
        let now = self.running.as_ref().unwrap();
        let changed = |t: &String| before.as_ref().is_none_or(|b| track_is_open(t, b)) != track_is_open(t, now);
        self.shows_tracks() && self.config.app_tracks.iter().any(changed)
    }

    /// Whether `text` made a new track.
    pub fn add_track(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(track) = tidy_track(text) else {
            self.say("Type an app's file name, like discord.exe", true, cx);
            return false;
        };
        let apps = track_parts(&track).1.to_lowercase();
        if self.config.app_tracks.iter().any(|t| track_parts(t).1.to_lowercase() == apps) {
            self.say("That app already has a track", true, cx);
            return false;
        }
        self.config.app_tracks.push(track);
        self.save_tracks(cx);
        true
    }

    pub fn remove_track(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.config.app_tracks.len() {
            self.config.app_tracks.remove(i);
            self.save_tracks(cx);
        }
    }

    fn save_tracks(&mut self, cx: &mut Context<Self>) {
        self.save(vec![("app_tracks", format_list(&self.config.app_tracks))]);
        self.ask_running();
        cx.notify();
    }

    // --------------------------------------------------------------- files

    /// Let the user pick a folder or a file, then run `then` with it.
    fn browse(&mut self, folder: bool, cx: &mut Context<Self>, then: fn(&mut Self, &Path, &mut Context<Self>)) {
        self.stop_recording_hotkey();
        let picked = cx.prompt_for_paths(PathPromptOptions { files: !folder, directories: folder, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            let Ok(result) = picked.await else { return };
            let _ = this.update(cx, |app, cx| match result {
                Ok(paths) => {
                    if let Some(path) = paths.and_then(|p| p.into_iter().next()) {
                        then(app, &path, cx);
                    }
                }
                Err(e) => app.say(format!("Couldn't open the file picker: {e}"), true, cx),
            });
        })
        .detach();
    }

    pub fn browse_folder(&mut self, cx: &mut Context<Self>) {
        self.browse(true, cx, |app, path, cx| {
            if app.config.save_folder == path {
                return;
            }
            app.config.save_folder = path.into();
            app.save(vec![("save_folder", path.to_string_lossy().into_owned())]);
            app.scan_again();
            cx.notify();
        });
    }

    pub fn browse_shot_folder(&mut self, cx: &mut Context<Self>) {
        self.browse(true, cx, |app, path, cx| {
            if app.config.shot_folder == path {
                return;
            }
            app.config.shot_folder = path.into();
            app.save(vec![("shot_folder", path.to_string_lossy().into_owned())]);
            app.scan_again();
            cx.notify();
        });
    }

    pub fn browse_sound(&mut self, cx: &mut Context<Self>) {
        self.browse(false, cx, |app, path, cx| {
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
                app.set_sound(path.to_string_lossy().into_owned(), cx);
            } else {
                app.say("Only .wav sounds work", true, cx);
            }
        });
    }

    /// Empty for the built-in chime. Plays it, so it's clear what it sounds like.
    pub fn set_sound(&mut self, file: String, cx: &mut Context<Self>) {
        self.config.save_sound_file = file.clone();
        self.save(vec![("save_sound_file", file.clone())]);
        jobs::spawn(&self.tx, "sound", move |_| backend::play_sound(&file));
        cx.notify();
    }

    // ------------------------------------------------------------- hotkeys

    pub fn hotkey(&self, which: Hotkey) -> (u32, u32) {
        let (modifiers, key) = which.keys();
        (self.number(modifiers), self.number(key))
    }

    /// What a hotkey's button says.
    pub fn hotkey_label(&self, which: Hotkey) -> String {
        match self.recording.as_ref().filter(|r| r.hotkey == which) {
            None => {
                let (modifiers, key) = self.hotkey(which);
                backend::hotkey_name(modifiers, key)
            }
            Some(r) if r.held == 0 => "Press keys…".into(),
            Some(r) => {
                // The name with some letter, without the letter.
                let mut name = backend::hotkey_name(r.held, 'A' as u32);
                name.pop();
                name
            }
        }
    }

    pub fn record_hotkey(&mut self, which: Hotkey, cx: &mut Context<Self>) {
        let again = self.recording.as_ref().is_some_and(|r| r.hotkey == which);
        self.stop_recording_hotkey();
        cx.notify();
        if again {
            return;
        }
        let ver = self.next_id();
        self.recording = Some(Recording { hotkey: which, held: 0, ver });
        platform::pause_hotkeys(true);
        let tx = self.tx.clone();
        platform::grab_keys(move |press| {
            let _ = tx.send(Msg::Key(press));
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOTKEY_WAIT).await;
            let _ = this.update(cx, |app, cx| {
                if app.recording.as_ref().is_some_and(|r| r.ver == ver) {
                    app.stop_recording_hotkey();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn stop_recording_hotkey(&mut self) {
        if self.recording.take().is_some() {
            platform::release_keys();
            platform::pause_hotkeys(false);
        }
    }

    /// Where the keys can't be taken straight from Windows.
    pub fn hotkey_from_window(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        let held = [(m.alt, hotkey::ALT), (m.control, hotkey::CONTROL), (m.shift, hotkey::SHIFT), (m.platform, hotkey::WIN)]
            .iter()
            .map(|(on, flag)| *on as u32 * flag)
            .sum();
        if let Some(vk) = hotkey::code(&ev.keystroke.key) {
            self.on_hotkey_press(Press { vk, held, up: false }, cx);
        }
    }

    pub fn on_hotkey_press(&mut self, press: Press, cx: &mut Context<Self>) {
        let Some(which) = self.recording.as_ref().map(|r| r.hotkey) else { return };
        let (modifiers, key) = match hotkey::step(press) {
            None => return,
            Some(Step::Held(held)) => {
                if let Some(r) = self.recording.as_mut() {
                    r.held = held;
                }
                cx.notify();
                return;
            }
            Some(Step::Cancel) => {
                self.stop_recording_hotkey();
                cx.notify();
                return;
            }
            Some(Step::Clear) => (0, 0),
            Some(Step::Set(modifiers, key)) => (modifiers, key),
        };
        if key != 0 && hotkey::blocks_typing(modifiers, key) {
            self.say("Add Ctrl or Alt: on its own, that key would stop working everywhere else", true, cx);
            return;
        }
        let taken = Hotkey::ALL.into_iter().find(|&other| other != which && self.hotkey(other) == (modifiers, key));
        if let Some(other) = taken.filter(|_| key != 0) {
            self.say(format!("“{}” already uses that", other.name()), true, cx);
            return;
        }
        let names = which.keys();
        for (name, v) in [(names.0, modifiers), (names.1, key)] {
            if let Some((field, _)) = self.config.number(name) {
                *field = v;
            }
        }
        self.stop_recording_hotkey();
        self.save(vec![(names.0, modifiers.to_string()), (names.1, key.to_string())]);
        cx.notify();
    }
}

/// Where a list of `height` goes for a button at `b`: under it, or above when
/// there's no room, and always inside the window. Returns (x, y, height).
pub fn list_place(b: Bounds<Pixels>, width: f32, height: f32, view: (f32, f32)) -> (f32, f32, f32) {
    const GAP: f32 = 4.0;
    const EDGE: f32 = 8.0;
    let (top, bottom, right) = (f32::from(b.top()), f32::from(b.bottom()), f32::from(b.right()));
    let x = (right - width).min(view.0 - width - EDGE).max(EDGE);
    let (above, below): (Range<f32>, Range<f32>) = (EDGE..top - GAP, bottom + GAP..view.1 - EDGE);
    let room = |r: &Range<f32>| r.end - r.start;
    if height <= room(&below) || room(&below) >= room(&above) {
        (x, below.start, height.min(room(&below)))
    } else {
        let height = height.min(room(&above));
        (x, above.end - height, height)
    }
}

/// For the page: forget where the buttons of lists were.
pub fn measured(app: &PirouetteApp, pick: Pick) -> impl Fn(Bounds<Pixels>, &mut gpui::Window, &mut App) + 'static {
    let places = app.pick_places.clone();
    move |bounds, _, _| {
        places.borrow_mut().insert(pick, bounds);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn a_track_is_open_with_any_of_its_apps() {
        let running: HashSet<String> = ["discord.exe", "explorer.exe"].map(String::from).into();
        for open in ["Discord.exe", "discord", "Voice: ts3client.exe, Discord", "Voice: ts3client , discord.EXE,"] {
            assert!(track_is_open(open, &running), "{open}");
        }
        for closed in ["cs2.exe", "Discord: cs2.exe", "Voice: disc", "Voice:", ""] {
            assert!(!track_is_open(closed, &running), "{closed}");
        }
    }

    #[test]
    fn lengths_read_well() {
        let all: Vec<String> = [15, 60, 75, 90, 120, 1200].into_iter().map(length).collect();
        assert_eq!(all, ["15 seconds", "1 minute", "75 seconds", "1.5 minutes", "2 minutes", "20 minutes"]);
    }

    #[test]
    fn values_set_by_hand_stay_on_the_list() {
        assert_eq!(with_current(&[30, 60, 90], 60), [30, 60, 90]);
        assert_eq!(with_current(&[30, 60, 90], 75), [30, 60, 75, 90]);
        assert_eq!(with_current(&[30, 60, 90], 500), [30, 60, 90, 500]);
        assert_eq!(with_current(&[0, 1440, 1080, 720], 1200), [0, 1440, 1200, 1080, 720]);
        assert_eq!(with_current(&[0, 1440, 1080, 720], 480), [0, 1440, 1080, 720, 480]);
    }

    #[test]
    fn typed_tracks_are_completed() {
        assert_eq!(tidy_track(" discord ").unwrap(), "discord: discord.exe");
        assert_eq!(tidy_track("Voice: Discord.EXE, ts3client ,").unwrap(), "Voice: Discord.EXE, ts3client.exe");
        assert_eq!(tidy_track("Music:"), None);
        assert_eq!(tidy_track("  "), None);
        assert_eq!(track_parts("Voice: a.exe, b.exe"), ("Voice", "a.exe, b.exe"));
    }

    #[test]
    fn lists_stay_inside_the_window() {
        let button = |x: f32, y: f32| Bounds::new(point(px(x), px(y)), size(px(180.), px(30.)));
        assert_eq!(list_place(button(500., 100.), 220., 300., (800., 600.)), (460., 134., 300.));
        // No room below: above, ending just over the button.
        assert_eq!(list_place(button(500., 500.), 220., 300., (800., 600.)), (460., 196., 300.));
        // No room either way: the larger side, and it scrolls.
        assert_eq!(list_place(button(0., 250.), 220., 900., (300., 500.)), (8., 8., 238.));
    }
}
