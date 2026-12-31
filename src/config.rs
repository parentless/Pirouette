use crate::mux::Codec;
use crate::prelude::*;
use crate::rt::{self, fs, path};

use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, VK_F9, VK_F10, VK_F11, VK_F12};
use windows::Win32::UI::Shell::{
    FOLDERID_Pictures, FOLDERID_RoamingAppData, FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Theme {
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    pub fn name(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }
}

/// How hard capture competes with the game for the GPU.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GpuPriority {
    Low,
    Normal,
    High,
}

impl GpuPriority {
    pub const ALL: [GpuPriority; 3] = [GpuPriority::Low, GpuPriority::Normal, GpuPriority::High];

    pub fn name(self) -> &'static str {
        match self {
            GpuPriority::Low => "low",
            GpuPriority::Normal => "normal",
            GpuPriority::High => "high",
        }
    }

    /// The value for `IDXGIDevice::SetGPUThreadPriority` (-7..=7).
    pub fn thread_priority(self) -> i32 {
        match self {
            GpuPriority::Low => -3,
            GpuPriority::Normal => 0,
            GpuPriority::High => 7,
        }
    }
}

/// What screenshots are saved as.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ShotFormat {
    /// Every pixel as it was.
    Png,
    /// Much smaller.
    Jpg,
}

impl ShotFormat {
    pub const ALL: [ShotFormat; 2] = [ShotFormat::Png, ShotFormat::Jpg];

    /// Also the file extension.
    pub fn name(self) -> &'static str {
        match self {
            ShotFormat::Png => "png",
            ShotFormat::Jpg => "jpg",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    /// RegisterHotKey modifier flags (MOD_ALT, MOD_CONTROL, ...).
    pub hotkey_modifiers: u32,
    /// Virtual key code.
    pub hotkey_key: u32,
    /// Start/stop recording hotkey; key 0 = none.
    pub record_hotkey_modifiers: u32,
    pub record_hotkey_key: u32,
    pub replay_seconds: u32,
    pub monitor: u32,
    /// Output height in pixels, 0 = native.
    pub resolution: u32,
    pub fps: u32,
    pub video_format: Codec,
    /// What busy scenes get. Calm ones take less.
    pub bitrate_mbps: u32,
    /// The same bitrate all the time. config.toml only, off by default.
    pub steady_bitrate: bool,
    pub capture_cursor: bool,
    /// Record at the desktop resolution when a game switches the display to
    /// another mode, so stretched resolutions stay stretched.
    pub keep_stretched: bool,
    pub system_audio: bool,
    /// Output endpoint id, empty = default output.
    pub system_audio_device: String,
    pub microphone: bool,
    /// Endpoint id, empty = default microphone.
    pub microphone_device: String,
    pub microphone_volume: u32,
    /// Also give each audio source its own track after the mix.
    pub separate_audio_tracks: bool,
    /// With that, also a track for every app that makes sound.
    pub detect_apps: bool,
    /// Extra per-app tracks, each "Name: app.exe, other.exe".
    pub app_tracks: Vec<String>,
    pub save_folder: String,
    /// The size the window's "Compress" aims for. Only here so that saving
    /// the file from this side doesn't lose it.
    pub compress_mb: u32,
    pub save_sound: bool,
    /// A .wav file to play instead of the built-in chime; empty = chime.
    pub save_sound_file: String,
    /// Show a notification when a clip or recording is saved.
    pub notifications: bool,
    pub theme: Theme,
    /// The window's colour. Only here so that it isn't lost, like `compress_mb`.
    pub accent: String,
    pub start_with_windows: bool,
    /// Open the Pirouette window also when Windows starts the recorder. Off by
    /// default: only the tray icon then. Launched by hand, it always opens.
    pub open_window_on_start: bool,
    /// Hotkeys also work in games that run as administrator: see admin.rs.
    pub admin_games: bool,
    /// GPU scheduling priority of the capture device.
    pub gpu_priority: GpuPriority,
    /// Stay out of the game's way: lowest GPU priority and a gentler capture
    /// thread, at the risk of dropped frames in heavy games.
    pub low_impact: bool,
    /// Keep each captured frame until just before the next one is due, to spare
    /// the GPU copies in very fast games. config.toml only, off by default.
    pub hold_frames: bool,
    /// Log capture counters every 10 s. config.toml only.
    pub capture_stats: bool,
    /// Capture only while a game is open, so the buffer takes no memory
    /// the rest of the time.
    pub only_in_games: bool,
    /// How much of a long replay to hold in memory, the rest is on disk.
    /// config.toml only.
    pub replay_memory_mb: u32,
    /// Keep less footage beyond the replay length.
    pub tight_buffer: bool,
    /// Start with fewer encoder surfaces.
    pub less_video_memory: bool,
    /// Log how much memory the recorder really uses.
    pub log_memory: bool,
    /// For the window: play clips in the editor as good as they are.
    pub full_quality_playback: bool,
    /// Without this, none of the screenshot hotkeys is taken.
    pub screenshots: bool,
    /// The whole display. Key 0 = none, for these three too.
    pub shot_screen_modifiers: u32,
    pub shot_screen_key: u32,
    /// The window in front.
    pub shot_window_modifiers: u32,
    pub shot_window_key: u32,
    /// Freeze the screen and pick a part of it.
    pub shot_pick_modifiers: u32,
    pub shot_pick_key: u32,
    /// The picked box can still be moved and resized before it's saved.
    pub shot_resize: bool,
    pub shot_cursor: bool,
    /// Write screenshots to files. Off, they're only copied, whatever
    /// `shot_copy` says.
    pub shot_save: bool,
    /// Also put screenshots on the clipboard. When picking, that's as soon as the
    /// box is let go of.
    pub shot_copy: bool,
    pub shot_format: ShotFormat,
    pub shot_folder: String,
    /// Play the sound for clips when a screenshot is taken. Unless it's set, it's
    /// as for clips, which is how it was before this could be set.
    pub shot_sound: bool,
    /// Show a notification when a screenshot is saved.
    pub shot_notifications: bool,
}

fn known_folder(id: &windows::core::GUID) -> Option<String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s
    }
}

impl Default for Config {
    fn default() -> Self {
        let videos = known_folder(&FOLDERID_Videos).unwrap_or_else(|| ".".into());
        let pictures = known_folder(&FOLDERID_Pictures).unwrap_or_else(|| ".".into());
        Self {
            hotkey_modifiers: MOD_ALT.0,
            hotkey_key: VK_F10.0 as u32,
            // Ctrl+Alt: NVIDIA's overlay already owns Alt+F9 for its own recording.
            record_hotkey_modifiers: MOD_CONTROL.0 | MOD_ALT.0,
            record_hotkey_key: VK_F9.0 as u32,
            replay_seconds: 60,
            monitor: 0,
            resolution: 0,
            fps: 60,
            video_format: Codec::H264,
            bitrate_mbps: 20,
            steady_bitrate: false,
            capture_cursor: true,
            keep_stretched: true,
            system_audio: true,
            system_audio_device: String::new(),
            microphone: false,
            microphone_device: String::new(),
            microphone_volume: 100,
            separate_audio_tracks: true,
            detect_apps: true,
            app_tracks: Vec::new(),
            save_folder: path::join(&videos, "Pirouette"),
            compress_mb: 50,
            save_sound: true,
            save_sound_file: String::new(),
            notifications: true,
            theme: Theme::System,
            accent: "red".into(),
            start_with_windows: false,
            open_window_on_start: false,
            admin_games: false,
            gpu_priority: GpuPriority::Normal,
            low_impact: false,
            hold_frames: false,
            capture_stats: false,
            only_in_games: false,
            replay_memory_mb: 500,
            tight_buffer: false,
            less_video_memory: false,
            log_memory: false,
            full_quality_playback: false,
            screenshots: true,
            shot_screen_modifiers: MOD_ALT.0,
            shot_screen_key: VK_F11.0 as u32,
            shot_window_modifiers: MOD_ALT.0,
            shot_window_key: VK_F12.0 as u32,
            // Not with Shift, which is ignored when it's held in a game.
            shot_pick_modifiers: MOD_CONTROL.0 | MOD_ALT.0,
            shot_pick_key: VK_F11.0 as u32,
            shot_resize: true,
            shot_cursor: false,
            shot_save: true,
            shot_copy: true,
            shot_sound: true,
            shot_format: ShotFormat::Png,
            shot_folder: path::join(&pictures, "Pirouette"),
            shot_notifications: true,
        }
    }
}

impl Config {
    fn roaming() -> String {
        known_folder(&FOLDERID_RoamingAppData).unwrap_or_else(|| ".".into())
    }

    pub fn dir() -> String {
        path::join(&Self::roaming(), "pirouette")
    }

    /// Where the app was called Bufferless.
    fn legacy_dir() -> String {
        path::join(&Self::roaming(), "bufferless")
    }

    /// One-time import of the Bufferless settings. Leaves the old folder alone.
    /// Returns whether a config was copied.
    pub fn migrate_legacy() -> bool {
        let Some((from, to)) = legacy_config_to_copy(&Self::dir(), &Self::legacy_dir(), fs::exists) else {
            return false;
        };
        let _ = fs::create_dir_all(&Self::dir());
        fs::read(&from).and_then(|data| fs::write(&to, &data)).is_ok()
    }

    fn path() -> String {
        path::join(&Self::dir(), "config.toml")
    }

    pub fn load() -> Self {
        Self::try_load().unwrap_or_default()
    }

    /// The saved config, or None if the file is missing, unreadable or empty
    /// (e.g. caught while another program is rewriting it), so a reload never
    /// mistakes that for "reset everything to defaults".
    pub fn try_load() -> Option<Self> {
        let text = fs::read_to_string(&Self::path())?;
        if text.trim().is_empty() {
            return None;
        }
        let mut cfg = Self::default();
        cfg.parse(&text);
        cfg.sanitize();
        Some(cfg)
    }

    /// Whether these settings are from before Pirouette found apps by itself.
    /// Then "Separate tracks" was off unless someone turned it on, and without
    /// it nothing would be found. Turned on once; whoever turns it off again
    /// won't be asked twice, as saving writes the new setting too.
    pub fn turn_on_detection(&mut self) -> bool {
        let old = fs::read_to_string(&Self::path()).is_some_and(|text| is_from_before_detection(&text));
        self.separate_audio_tracks |= old;
        old
    }

    pub fn save(&self) -> rt::Result<()> {
        fs::create_dir_all(&Self::dir())?;
        fs::write(&Self::path(), self.to_toml().as_bytes())
    }

    /// Read `key = value` lines (the flat subset of TOML this file uses).
    /// Unknown keys and malformed values are ignored and keep their defaults.
    fn parse(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else { continue };
            let value = value.trim();
            let num = || value.parse::<u32>().ok();
            let flag = || match value {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
            let text = || parse_string(value);
            match key.trim() {
                "hotkey_modifiers" => set(&mut self.hotkey_modifiers, num()),
                "hotkey_key" => set(&mut self.hotkey_key, num()),
                "record_hotkey_modifiers" => set(&mut self.record_hotkey_modifiers, num()),
                "record_hotkey_key" => set(&mut self.record_hotkey_key, num()),
                "replay_seconds" => set(&mut self.replay_seconds, num()),
                "monitor" => set(&mut self.monitor, num()),
                "resolution" => set(&mut self.resolution, num()),
                "fps" => set(&mut self.fps, num()),
                "video_format" => {
                    set(&mut self.video_format, text().and_then(|t| Codec::ALL.into_iter().find(|v| v.name() == t)))
                }
                "bitrate_mbps" => set(&mut self.bitrate_mbps, num()),
                "steady_bitrate" => set(&mut self.steady_bitrate, flag()),
                "capture_cursor" => set(&mut self.capture_cursor, flag()),
                "keep_stretched" => set(&mut self.keep_stretched, flag()),
                "system_audio" => set(&mut self.system_audio, flag()),
                "system_audio_device" => set(&mut self.system_audio_device, text()),
                "microphone" => set(&mut self.microphone, flag()),
                "microphone_device" => set(&mut self.microphone_device, text()),
                "microphone_volume" => set(&mut self.microphone_volume, num()),
                "separate_audio_tracks" => set(&mut self.separate_audio_tracks, flag()),
                DETECT_APPS => set(&mut self.detect_apps, flag()),
                "app_tracks" => set(&mut self.app_tracks, parse_string_array(value)),
                "save_folder" => set(&mut self.save_folder, text()),
                "compress_mb" => set(&mut self.compress_mb, num()),
                "save_sound" => set(&mut self.save_sound, flag()),
                "save_sound_file" => set(&mut self.save_sound_file, text()),
                "notifications" => set(&mut self.notifications, flag()),
                "accent" => set(&mut self.accent, text()),
                "theme" => set(&mut self.theme, text().and_then(|t| Theme::ALL.into_iter().find(|v| v.name() == t))),
                "start_with_windows" => set(&mut self.start_with_windows, flag()),
                "open_window_on_start" => set(&mut self.open_window_on_start, flag()),
                "admin_games" => set(&mut self.admin_games, flag()),
                "gpu_priority" => set(
                    &mut self.gpu_priority,
                    text().and_then(|t| GpuPriority::ALL.into_iter().find(|v| v.name() == t)),
                ),
                "low_impact" => set(&mut self.low_impact, flag()),
                "hold_frames" => set(&mut self.hold_frames, flag()),
                "capture_stats" => set(&mut self.capture_stats, flag()),
                "only_in_games" => set(&mut self.only_in_games, flag()),
                "replay_memory_mb" => set(&mut self.replay_memory_mb, num()),
                "tight_buffer" => set(&mut self.tight_buffer, flag()),
                "less_video_memory" => set(&mut self.less_video_memory, flag()),
                "log_memory" => set(&mut self.log_memory, flag()),
                "full_quality_playback" => set(&mut self.full_quality_playback, flag()),
                "screenshots" => set(&mut self.screenshots, flag()),
                "shot_screen_modifiers" => set(&mut self.shot_screen_modifiers, num()),
                "shot_screen_key" => set(&mut self.shot_screen_key, num()),
                "shot_window_modifiers" => set(&mut self.shot_window_modifiers, num()),
                "shot_window_key" => set(&mut self.shot_window_key, num()),
                "shot_pick_modifiers" => set(&mut self.shot_pick_modifiers, num()),
                "shot_pick_key" => set(&mut self.shot_pick_key, num()),
                "shot_resize" => set(&mut self.shot_resize, flag()),
                "shot_cursor" => set(&mut self.shot_cursor, flag()),
                "shot_save" => set(&mut self.shot_save, flag()),
                "shot_copy" => set(&mut self.shot_copy, flag()),
                "shot_format" => {
                    set(&mut self.shot_format, text().and_then(|t| ShotFormat::ALL.into_iter().find(|v| v.name() == t)))
                }
                "shot_folder" => set(&mut self.shot_folder, text().filter(|t| !t.is_empty())),
                "shot_sound" => set(&mut self.shot_sound, flag()),
                "shot_notifications" => set(&mut self.shot_notifications, flag()),
                _ => {}
            }
        }
        if !text.lines().any(|line| line.trim_start().starts_with("shot_sound")) {
            self.shot_sound = self.save_sound;
        }
    }

    fn to_toml(&self) -> String {
        let s = |v: &str| format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""));
        let list = |v: &[String]| format!("[{}]", v.iter().map(|x| s(x)).collect::<Vec<_>>().join(", "));
        let mut out = String::new();
        let mut line = |key: &str, value: String| {
            out.push_str(key);
            out.push_str(" = ");
            out.push_str(&value);
            out.push('\n');
        };
        line("hotkey_modifiers", self.hotkey_modifiers.to_string());
        line("hotkey_key", self.hotkey_key.to_string());
        line("record_hotkey_modifiers", self.record_hotkey_modifiers.to_string());
        line("record_hotkey_key", self.record_hotkey_key.to_string());
        line("replay_seconds", self.replay_seconds.to_string());
        line("monitor", self.monitor.to_string());
        line("resolution", self.resolution.to_string());
        line("fps", self.fps.to_string());
        line("video_format", s(self.video_format.name()));
        line("bitrate_mbps", self.bitrate_mbps.to_string());
        line("steady_bitrate", self.steady_bitrate.to_string());
        line("capture_cursor", self.capture_cursor.to_string());
        line("keep_stretched", self.keep_stretched.to_string());
        line("system_audio", self.system_audio.to_string());
        line("system_audio_device", s(&self.system_audio_device));
        line("microphone", self.microphone.to_string());
        line("microphone_device", s(&self.microphone_device));
        line("microphone_volume", self.microphone_volume.to_string());
        line("separate_audio_tracks", self.separate_audio_tracks.to_string());
        line(DETECT_APPS, self.detect_apps.to_string());
        line("app_tracks", list(&self.app_tracks));
        line("save_folder", s(&self.save_folder));
        line("compress_mb", self.compress_mb.to_string());
        line("save_sound", self.save_sound.to_string());
        line("save_sound_file", s(&self.save_sound_file));
        line("notifications", self.notifications.to_string());
        line("theme", s(self.theme.name()));
        line("accent", s(&self.accent));
        line("start_with_windows", self.start_with_windows.to_string());
        line("open_window_on_start", self.open_window_on_start.to_string());
        line("admin_games", self.admin_games.to_string());
        line("gpu_priority", s(self.gpu_priority.name()));
        line("low_impact", self.low_impact.to_string());
        line("hold_frames", self.hold_frames.to_string());
        line("capture_stats", self.capture_stats.to_string());
        line("only_in_games", self.only_in_games.to_string());
        line("replay_memory_mb", self.replay_memory_mb.to_string());
        line("tight_buffer", self.tight_buffer.to_string());
        line("less_video_memory", self.less_video_memory.to_string());
        line("log_memory", self.log_memory.to_string());
        line("full_quality_playback", self.full_quality_playback.to_string());
        line("screenshots", self.screenshots.to_string());
        line("shot_screen_modifiers", self.shot_screen_modifiers.to_string());
        line("shot_screen_key", self.shot_screen_key.to_string());
        line("shot_window_modifiers", self.shot_window_modifiers.to_string());
        line("shot_window_key", self.shot_window_key.to_string());
        line("shot_pick_modifiers", self.shot_pick_modifiers.to_string());
        line("shot_pick_key", self.shot_pick_key.to_string());
        line("shot_resize", self.shot_resize.to_string());
        line("shot_cursor", self.shot_cursor.to_string());
        line("shot_save", self.shot_save.to_string());
        line("shot_copy", self.shot_copy.to_string());
        line("shot_format", s(self.shot_format.name()));
        line("shot_folder", s(&self.shot_folder));
        line("shot_sound", self.shot_sound.to_string());
        line("shot_notifications", self.shot_notifications.to_string());
        out
    }

    fn sanitize(&mut self) {
        self.replay_seconds = self.replay_seconds.clamp(5, 30 * 60);
        self.fps = self.fps.clamp(10, 360);
        self.bitrate_mbps = self.bitrate_mbps.clamp(1, 150);
        self.microphone_volume = self.microphone_volume.min(400);
        self.replay_memory_mb = self.replay_memory_mb.max(100);
    }

    /// Settings that require restarting the capture pipeline when changed.
    pub fn capture_settings_differ(&self, other: &Config) -> bool {
        let video = |c: &Config| {
            (c.monitor, c.resolution, c.fps, c.bitrate_mbps, c.capture_cursor, c.keep_stretched, c.gpu_priority, c.low_impact)
        };
        let tuning =
            |c: &Config| (c.video_format, c.steady_bitrate, c.hold_frames, c.capture_stats, c.less_video_memory);
        video(self) != video(other)
            || tuning(self) != tuning(other)
            || self.audio_config() != other.audio_config()
    }

    pub fn audio_config(&self) -> crate::audio::AudioConfig {
        crate::audio::AudioConfig {
            system: self.system_audio,
            system_device: self.system_audio_device.clone(),
            mic: self.microphone,
            mic_device: self.microphone_device.clone(),
            mic_volume: self.microphone_volume as f32 / 100.0,
            separate: self.separate_audio_tracks,
            detect: self.detect_apps,
            apps: self.app_tracks.iter().filter_map(|t| crate::audio::AppTrack::parse(t)).collect(),
        }
    }

    /// The GPU priority capture actually uses: low impact forces the lowest.
    pub fn effective_gpu_priority(&self) -> GpuPriority {
        if self.low_impact { GpuPriority::Low } else { self.gpu_priority }
    }

    /// Footage kept on top of the replay length, in seconds. A clip starts on a
    /// keyframe, and there's one every second, so one is enough; more only
    /// helps when the encoder is late with one.
    pub fn spare_seconds(&self) -> u32 {
        if self.tight_buffer { 1 } else { 3 }
    }

    /// The most the replay buffer takes, in memory and on disk, in MB.
    pub fn buffer_mb(&self) -> (u32, u32) {
        let tracks = self.audio_config().track_names().len() as u64;
        let bytes_per_sec = self.bitrate_mbps as u64 * 1_000_000 / 8 + tracks * crate::mux::AUDIO_BITRATE as u64 / 8;
        let total = (bytes_per_sec * (self.replay_seconds + self.spare_seconds()) as u64 / 1_000_000) as u32;
        // Everything recorded passes through the disk once the oldest part is
        // there, so not for the sake of a few MB.
        let memory = if total > self.replay_memory_mb / 4 * 5 { self.replay_memory_mb } else { total };
        (memory, total - memory)
    }

    /// The same for the ring: bytes to hold in memory, or None for all.
    pub fn memory_limit(&self) -> Option<usize> {
        let (memory, disk) = self.buffer_mb();
        (disk > 0).then_some(memory as usize * 1_000_000)
    }
}

/// The (from, to) paths of the Bufferless config to copy into the Pirouette
/// folder, or None when there's nothing to do: Pirouette already has a config,
/// or there is no old one.
fn legacy_config_to_copy(new_dir: &str, old_dir: &str, exists: impl Fn(&str) -> bool) -> Option<(String, String)> {
    let to = path::join(new_dir, "config.toml");
    let from = path::join(old_dir, "config.toml");
    (!exists(&to) && exists(&from)).then_some((from, to))
}

const DETECT_APPS: &str = "detect_apps";

fn is_from_before_detection(text: &str) -> bool {
    let has_it = |line: &str| line.split_once('=').is_some_and(|(key, _)| key.trim() == DETECT_APPS);
    !text.trim().is_empty() && !text.lines().any(has_it)
}

fn set<T>(field: &mut T, value: Option<T>) {
    if let Some(v) = value {
        *field = v;
    }
}

/// A TOML basic ("...") or literal ('...') string.
fn parse_string(value: &str) -> Option<String> {
    let (s, rest) = take_string(value)?;
    rest.trim().is_empty().then_some(s)
}

/// Parse a string at the start of `value`, returning it and what follows.
fn take_string(value: &str) -> Option<(String, &str)> {
    if let Some(inner) = value.strip_prefix('\'') {
        let end = inner.find('\'')?;
        return Some((inner[..end].to_string(), &inner[end + 1..]));
    }
    let inner = value.strip_prefix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &inner[i + 1..])),
            '\\' => match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            _ => out.push(c),
        }
    }
    None
}

/// A one-line TOML array of strings: `["a", 'b']`.
fn parse_string_array(value: &str) -> Option<Vec<String>> {
    let mut rest = value.strip_prefix('[')?.trim_start();
    let mut out = Vec::new();
    loop {
        if let Some(after) = rest.strip_prefix(']') {
            return after.trim().is_empty().then_some(out);
        }
        let (s, after) = take_string(rest)?;
        out.push(s);
        rest = after.trim_start();
        if let Some(after) = rest.strip_prefix(',') {
            rest = after.trim_start();
        } else if !rest.starts_with(']') {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let mut cfg = Config::default();
        cfg.save_folder = r#"C:\Users\x\Vids "quoted""#.into();
        cfg.microphone = true;
        cfg.capture_cursor = false;
        cfg.fps = 144;
        cfg.compress_mb = 20;
        cfg.theme = Theme::Dark;
        cfg.accent = "green".into();
        cfg.hold_frames = true;
        cfg.capture_stats = true;
        (cfg.video_format, cfg.steady_bitrate, cfg.replay_memory_mb) = (Codec::Hevc, true, 900);
        (cfg.only_in_games, cfg.tight_buffer, cfg.less_video_memory, cfg.log_memory) = (true, true, true, true);
        (cfg.full_quality_playback, cfg.admin_games) = (true, true);
        (cfg.shot_pick_modifiers, cfg.shot_window_key, cfg.shot_copy, cfg.shot_sound) = (4, 0x2c, false, false);
        cfg.shot_save = false;
        (cfg.shot_format, cfg.shot_folder) = (ShotFormat::Jpg, r"D:\My shots".into());
        (cfg.separate_audio_tracks, cfg.detect_apps) = (false, false);
        cfg.app_tracks = vec!["Discord: discord.exe".into(), r#"Odd "name": a.exe, b.exe"#.into()];
        let mut back = Config::default();
        back.parse(&cfg.to_toml());
        assert_eq!(back, cfg);
    }

    #[test]
    fn reads_files_written_by_the_toml_crate() {
        let mut cfg = Config::default();
        cfg.parse(
            r"hotkey_modifiers = 3
save_folder = 'C:\Users\you\Videos\Bufferless'
bogus = 1
fps = nope
",
        );
        assert_eq!(cfg.hotkey_modifiers, 3);
        assert_eq!(cfg.save_folder, r"C:\Users\you\Videos\Bufferless");
        assert_eq!(cfg.fps, Config::default().fps);
    }

    #[test]
    fn gpu_priority_and_low_impact() {
        let defaults = Config::default();
        assert_eq!(defaults.gpu_priority, GpuPriority::Normal);
        assert!(!defaults.low_impact);

        let mut cfg = Config::default();
        cfg.parse("gpu_priority = \"high\"\nlow_impact = true\n");
        assert_eq!(cfg.gpu_priority, GpuPriority::High);
        assert!(cfg.low_impact);
        let mut back = Config::default();
        back.parse(&cfg.to_toml());
        assert_eq!(back, cfg);

        // Bad values keep the defaults.
        let mut cfg = Config::default();
        cfg.parse("gpu_priority = \"turbo\"\nlow_impact = maybe\n");
        assert_eq!(cfg.gpu_priority, GpuPriority::Normal);
        assert!(!cfg.low_impact);
        cfg.parse("gpu_priority = 'low'\n");
        assert_eq!(cfg.gpu_priority, GpuPriority::Low);
    }

    #[test]
    fn gpu_priority_values() {
        assert_eq!(GpuPriority::Low.thread_priority(), -3);
        assert_eq!(GpuPriority::Normal.thread_priority(), 0);
        assert_eq!(GpuPriority::High.thread_priority(), 7);
        let mut cfg = Config::default();
        cfg.gpu_priority = GpuPriority::High;
        assert_eq!(cfg.effective_gpu_priority(), GpuPriority::High);
        cfg.low_impact = true;
        assert_eq!(cfg.effective_gpu_priority(), GpuPriority::Low);
    }

    #[test]
    fn older_settings_are_recognized() {
        assert!(is_from_before_detection("fps = 60\nseparate_audio_tracks = false\n"));
        assert!(!is_from_before_detection(&Config::default().to_toml()));
        assert!(!is_from_before_detection("  detect_apps=false"));
        assert!(is_from_before_detection("# detect_apps = true"));
        // Missing or caught while it's rewritten.
        assert!(!is_from_before_detection("\n"));
    }

    #[test]
    fn capture_changes_restart_the_pipeline() {
        let base = Config::default();
        let mut c = base.clone();
        c.gpu_priority = GpuPriority::Low;
        assert!(base.capture_settings_differ(&c));
        let mut c = base.clone();
        c.low_impact = true;
        assert!(base.capture_settings_differ(&c));
        let tuning: [fn(&mut Config); 5] = [
            |c| c.hold_frames = true,
            |c| c.capture_stats = true,
            |c| c.less_video_memory = true,
            |c| c.video_format = Codec::Hevc,
            |c| c.steady_bitrate = true,
        ];
        for set in tuning {
            let mut c = base.clone();
            set(&mut c);
            assert!(base.capture_settings_differ(&c));
        }
        // These don't cost the footage that's there.
        let light: [fn(&mut Config); 6] = [
            |c| c.full_quality_playback = true,
            |c| c.only_in_games = true,
            |c| c.tight_buffer = true,
            |c| c.log_memory = true,
            |c| c.replay_memory_mb = 900,
            |c| c.replay_seconds = 1200,
        ];
        for set in light {
            let mut c = base.clone();
            set(&mut c);
            assert!(!base.capture_settings_differ(&c));
        }
        let mut c = base.clone();
        c.theme = Theme::Dark;
        (c.shot_cursor, c.screenshots, c.shot_sound) = (true, false, false);
        assert!(!base.capture_settings_differ(&c));
    }

    #[test]
    fn only_long_replays_go_to_disk() {
        let with = |seconds, mbps| {
            let mut c = Config::default();
            (c.system_audio, c.replay_seconds, c.bitrate_mbps) = (false, seconds, mbps);
            c
        };
        assert_eq!(with(60, 20).buffer_mb(), (157, 0));
        assert_eq!(with(60, 20).memory_limit(), None);
        // A little over isn't worth the writing.
        assert_eq!(with(237, 20).buffer_mb(), (600, 0));
        assert_eq!(with(300, 20).buffer_mb(), (500, 257));
        assert_eq!(with(1200, 20).buffer_mb(), (500, 2507));
        assert_eq!(with(1200, 20).memory_limit(), Some(500_000_000));
        let mut all = with(1200, 20);
        all.replay_memory_mb = 1_000_000;
        assert_eq!(all.memory_limit(), None);
    }

    #[test]
    fn legacy_config_is_copied_once() {
        let exists = |files: &[&str]| {
            let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
            move |p: &str| files.iter().any(|f| f == p)
        };
        let (new_dir, old_dir) = (r"C:\roaming\pirouette", r"C:\roaming\bufferless");
        let old = r"C:\roaming\bufferless\config.toml";
        let new = r"C:\roaming\pirouette\config.toml";
        // Only the old one exists: copy it.
        assert_eq!(
            legacy_config_to_copy(new_dir, old_dir, exists(&[old])),
            Some((old.to_string(), new.to_string()))
        );
        // Pirouette already has one (even with the old one around): leave it.
        assert_eq!(legacy_config_to_copy(new_dir, old_dir, exists(&[old, new])), None);
        assert_eq!(legacy_config_to_copy(new_dir, old_dir, exists(&[new])), None);
        // Fresh install.
        assert_eq!(legacy_config_to_copy(new_dir, old_dir, exists(&[])), None);
    }

    #[test]
    fn window_does_not_open_at_sign_in_unless_asked() {
        let mut cfg = Config::default();
        assert!(!cfg.open_window_on_start);
        cfg.parse("open_window_on_start = true\n");
        assert!(cfg.open_window_on_start);
        // Written out and read back.
        let mut back = Config::default();
        back.parse(&cfg.to_toml());
        assert!(back.open_window_on_start);
    }

    #[test]
    fn migrated_config_keeps_the_old_save_folder() {
        let mut cfg = Config::default();
        cfg.parse("save_folder = 'D:\\Clips\\Bufferless'\nstart_with_windows = true\n");
        assert_eq!(cfg.save_folder, r"D:\Clips\Bufferless");
        assert!(cfg.start_with_windows);
    }

    #[test]
    fn parses_string_arrays() {
        let parsed = parse_string_array(r#"["a", 'b\c' ,"d\"e"]"#);
        assert_eq!(parsed, Some(vec!["a".into(), r"b\c".into(), "d\"e".into()]));
        assert_eq!(parse_string_array("[]"), Some(vec![]));
        assert_eq!(parse_string_array(r#"["a" "b"]"#), None);
        assert_eq!(parse_string_array(r#"["a""#), None);
    }

    /// The window reads and writes the same file with its own code.
    #[test]
    fn the_window_agrees_on_every_setting() {
        let dir = std::env::temp_dir().join(format!("pirouette-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let in_window = |cfg: &Config| {
            std::fs::write(dir.join("config.toml"), cfg.to_toml()).unwrap();
            pirouette_core::settings::load_config(&dir)
        };
        let mut cfg = Config::default();
        let defaults = pirouette_core::settings::Config {
            save_folder: (&cfg.save_folder).into(),
            shot_folder: (&cfg.shot_folder).into(),
            ..Default::default()
        };
        assert_eq!(in_window(&cfg), defaults);
        assert_eq!(crate::status::WAITING, pirouette_core::settings::RecorderStatus::WAITING);

        cfg.microphone = true;
        cfg.separate_audio_tracks = true;
        cfg.app_tracks = vec!["Discord: discord.exe".into()];
        cfg.bitrate_mbps = 35;
        cfg.replay_seconds = 120;
        (cfg.only_in_games, cfg.less_video_memory, cfg.log_memory, cfg.full_quality_playback) = (true, true, true, true);
        (cfg.shot_format, cfg.shot_cursor, cfg.shot_pick_key, cfg.admin_games) = (ShotFormat::Jpg, true, 0x2c, true);
        (cfg.save_sound, cfg.shot_sound, cfg.shot_save) = (false, true, false);
        let window = in_window(&cfg);
        assert_eq!((window.save_sound, window.shot_sound, window.shot_save), (false, true, false));
        assert!(window.admin_games);
        assert_eq!((window.shot_format.as_str(), window.shot_cursor, window.shot_pick_key), ("jpg", true, 0x2c));
        assert!(window.only_in_games && window.less_video_memory && window.log_memory && window.full_quality_playback && !window.tight_buffer);
        assert_eq!(window.app_tracks, cfg.app_tracks);
        assert_eq!(window.buffer_mb(crate::audio::app_capture_supported()), cfg.buffer_mb());
        for (system, separate, detect) in [(true, true, false), (true, false, true), (false, true, true)] {
            (cfg.system_audio, cfg.separate_audio_tracks, cfg.detect_apps) = (system, separate, detect);
            let window = in_window(&cfg);
            assert_eq!((window.system_audio, window.separate_audio_tracks, window.detect_apps), (system, separate, detect));
            assert_eq!(window.buffer_mb(crate::audio::app_capture_supported()), cfg.buffer_mb());
        }
        (cfg.system_audio, cfg.separate_audio_tracks, cfg.detect_apps) = (true, true, true);
        cfg.tight_buffer = true;
        assert_eq!(in_window(&cfg).buffer_mb(crate::audio::app_capture_supported()), cfg.buffer_mb());
        (cfg.replay_seconds, cfg.replay_memory_mb, cfg.video_format) = (1200, 700, Codec::Hevc);
        let window = in_window(&cfg);
        assert_eq!(window.video_format, "hevc");
        assert_eq!(window.buffer_mb(crate::audio::app_capture_supported()), cfg.buffer_mb());
        assert_eq!(cfg.buffer_mb().0, 700);

        // And back: what the window saves is what the recorder reads.
        let list = pirouette_core::settings::format_list(&["A: a.exe".into(), r#"B "b": b.exe"#.into()]);
        let updates = [("app_tracks", list), ("compress_mb", "20".into()), ("accent", "blue".into()), ("video_format", "h264".into()), ("save_sound_file", r"C:\a b.wav".into()), ("shot_folder", r"D:\a b".into()), ("shot_format", "png".into())];
        pirouette_core::settings::save_keys(&dir, &updates).unwrap();
        cfg.parse(&std::fs::read_to_string(dir.join("config.toml")).unwrap());
        assert_eq!(cfg.app_tracks, ["A: a.exe", r#"B "b": b.exe"#]);
        assert_eq!((cfg.compress_mb, cfg.save_sound_file.as_str()), (20, r"C:\a b.wav"));
        assert_eq!((cfg.video_format, cfg.accent.as_str()), (Codec::H264, "blue"));
        assert_eq!((cfg.shot_format, cfg.shot_folder.as_str()), (ShotFormat::Png, r"D:\a b"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
