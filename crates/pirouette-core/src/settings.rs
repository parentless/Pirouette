//! Reading Pirouette's own files: config.toml (written by the recorder) and
//! status.txt (written by the recorder for the UI to show).
use std::path::{Path, PathBuf};

const APP_DIR: &str = "pirouette";

fn dir_from(windows: bool, appdata: Option<String>, home: Option<String>) -> PathBuf {
    if windows {
        if let Some(a) = appdata.filter(|a| !a.is_empty()) {
            return PathBuf::from(a).join(APP_DIR);
        }
    }
    match home.filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h).join(".config").join(APP_DIR),
        None => PathBuf::from(".").join(APP_DIR),
    }
}

fn home_dir() -> Option<String> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(var).ok().or_else(|| std::env::var("HOME").ok())
}

/// %APPDATA%\pirouette on Windows; ~/.config/pirouette elsewhere (dev builds).
pub fn config_dir() -> PathBuf {
    dir_from(cfg!(windows), std::env::var("APPDATA").ok(), home_dir())
}

/// Sizes offered for "Compress", in MB. Discord takes 20 MB for free and 50 MB
/// with Nitro Basic (December 2026).
pub const COMPRESS_SIZES: [u32; 7] = [8, 10, 15, 20, 25, 50, 100];

/// The window's ready-made colours. Any other is "#rrggbb".
pub const ACCENTS: [&str; 3] = ["red", "blue", "white"];
/// There were more of them up to 0.0.20. Whoever has one keeps it, as a colour
/// of their own. The recorder's `accent_color` in src/shot.rs has them too.
const OLD_ACCENTS: [(&str, u32); 5] =
    [("amber", 0xf0a300), ("green", 0x4fc470), ("purple", 0xa773fe), ("pink", 0xf164af), ("grey", 0xc1c1c1)];

/// `accent` as config.toml has it. `None` for what isn't a colour.
fn read_accent(text: String) -> Option<String> {
    match OLD_ACCENTS.iter().find(|(name, _)| *name == text) {
        Some((_, rgb)) => Some(format_color(*rgb)),
        None => (ACCENTS.contains(&text.as_str()) || parse_color(&text).is_some()).then_some(text),
    }
}

/// 0xRRGGBB of "#ff8800", in capitals or not, with or without the #.
pub fn parse_color(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    let hex = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    hex.then(|| u32::from_str_radix(digits, 16).ok())?
}

/// The way config.toml has it.
pub fn format_color(rgb: u32) -> String {
    format!("#{rgb:06x}")
}

/// The recorder's audio bitrate per track, bits per second.
const AUDIO_BPS: u64 = 192_000;

/// How many tracks the recorder keeps for apps it finds by itself (`SLOTS` in
/// `src/detect.rs`).
const DETECTED_TRACKS: u64 = 6;

/// What the window shows and changes of config.toml; the keys are named like
/// the fields. The recorder has its own copy of this (`src/config.rs`), with
/// the same defaults and limits. Other keys are preserved when saving (see
/// `save_keys`).
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Windows' MOD_ALT (1), MOD_CONTROL (2), MOD_SHIFT (4), MOD_WIN (8).
    pub hotkey_modifiers: u32,
    /// Virtual key code, 0 = none.
    pub hotkey_key: u32,
    pub record_hotkey_modifiers: u32,
    pub record_hotkey_key: u32,
    pub replay_seconds: u32,
    /// Which display, in the order the recorder lists them.
    pub monitor: u32,
    /// Output height in pixels, 0 = the display's own.
    pub resolution: u32,
    pub fps: u32,
    /// "h264" | "hevc"
    pub video_format: String,
    pub bitrate_mbps: u32,
    pub capture_cursor: bool,
    pub keep_stretched: bool,
    pub system_audio: bool,
    /// Device id, empty = Windows' default.
    pub system_audio_device: String,
    pub microphone: bool,
    pub microphone_device: String,
    /// Percent.
    pub microphone_volume: u32,
    pub separate_audio_tracks: bool,
    /// With that, also a track for every app that makes sound.
    pub detect_apps: bool,
    /// Extra per-app tracks, each "Name: app.exe, other.exe".
    pub app_tracks: Vec<String>,
    pub save_folder: PathBuf,
    /// The size "Compress" aims for.
    pub compress_mb: u32,
    pub save_sound: bool,
    /// A .wav file, empty = the built-in chime.
    pub save_sound_file: String,
    pub notifications: bool,
    /// "system" | "light" | "dark": the tray icon's menu.
    pub theme: String,
    /// The window's colour: one of `ACCENTS`, or "#rrggbb".
    pub accent: String,
    /// "low" | "normal" | "high": GPU scheduling priority of the capture thread.
    pub gpu_priority: String,
    /// Skip duplicate frames and lower capture thread priority.
    pub low_impact: bool,
    /// Start the recorder (just the tray icon) when the user signs in.
    pub start_with_windows: bool,
    /// Open this window also when Windows starts the recorder (default: no, only the tray icon).
    pub open_window_on_start: bool,
    /// Hotkeys also work in games that run as administrator. Takes a helper
    /// that has to be put in place first.
    pub admin_games: bool,
    /// Record only while a game is open.
    pub only_in_games: bool,
    /// How much of a long replay the recorder holds in memory. Only changed by
    /// hand.
    pub replay_memory_mb: u32,
    /// Keep less footage beyond the replay length.
    pub tight_buffer: bool,
    pub less_video_memory: bool,
    /// Write the recorder's memory use to pirouette.log.
    pub log_memory: bool,
    /// The editor plays every frame as sharp as the window shows it, on the
    /// graphics card, instead of a lighter preview.
    pub full_quality_playback: bool,
    /// Screenshots can be taken. Without this their hotkeys are left alone.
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
    /// Write screenshots to files. Off, they're only copied.
    pub shot_save: bool,
    /// Also put screenshots on the clipboard.
    pub shot_copy: bool,
    /// "png" | "jpg"
    pub shot_format: String,
    pub shot_folder: PathBuf,
    /// Unless it's set, it's as `save_sound`.
    pub shot_sound: bool,
    pub shot_notifications: bool,
}

impl Default for Config {
    fn default() -> Self {
        default_config(home_dir())
    }
}

impl Config {
    /// The on/off setting called `key`.
    pub fn flag(&mut self, key: &str) -> Option<&mut bool> {
        Some(match key {
            "capture_cursor" => &mut self.capture_cursor,
            "keep_stretched" => &mut self.keep_stretched,
            "system_audio" => &mut self.system_audio,
            "microphone" => &mut self.microphone,
            "separate_audio_tracks" => &mut self.separate_audio_tracks,
            "detect_apps" => &mut self.detect_apps,
            "save_sound" => &mut self.save_sound,
            "notifications" => &mut self.notifications,
            "low_impact" => &mut self.low_impact,
            "start_with_windows" => &mut self.start_with_windows,
            "open_window_on_start" => &mut self.open_window_on_start,
            "admin_games" => &mut self.admin_games,
            "only_in_games" => &mut self.only_in_games,
            "tight_buffer" => &mut self.tight_buffer,
            "less_video_memory" => &mut self.less_video_memory,
            "log_memory" => &mut self.log_memory,
            "full_quality_playback" => &mut self.full_quality_playback,
            "screenshots" => &mut self.screenshots,
            "shot_resize" => &mut self.shot_resize,
            "shot_cursor" => &mut self.shot_cursor,
            "shot_save" => &mut self.shot_save,
            "shot_copy" => &mut self.shot_copy,
            "shot_sound" => &mut self.shot_sound,
            "shot_notifications" => &mut self.shot_notifications,
            _ => return None,
        })
    }

    /// The number called `key`, and what it may be.
    pub fn number(&mut self, key: &str) -> Option<(&mut u32, std::ops::RangeInclusive<u32>)> {
        const ANY: std::ops::RangeInclusive<u32> = 0..=u32::MAX;
        Some(match key {
            "hotkey_modifiers" => (&mut self.hotkey_modifiers, ANY),
            "hotkey_key" => (&mut self.hotkey_key, ANY),
            "record_hotkey_modifiers" => (&mut self.record_hotkey_modifiers, ANY),
            "record_hotkey_key" => (&mut self.record_hotkey_key, ANY),
            "shot_screen_modifiers" => (&mut self.shot_screen_modifiers, ANY),
            "shot_screen_key" => (&mut self.shot_screen_key, ANY),
            "shot_window_modifiers" => (&mut self.shot_window_modifiers, ANY),
            "shot_window_key" => (&mut self.shot_window_key, ANY),
            "shot_pick_modifiers" => (&mut self.shot_pick_modifiers, ANY),
            "shot_pick_key" => (&mut self.shot_pick_key, ANY),
            "replay_seconds" => (&mut self.replay_seconds, 5..=30 * 60),
            "monitor" => (&mut self.monitor, ANY),
            "resolution" => (&mut self.resolution, ANY),
            "fps" => (&mut self.fps, 10..=360),
            "bitrate_mbps" => (&mut self.bitrate_mbps, 1..=150),
            "replay_memory_mb" => (&mut self.replay_memory_mb, 100..=u32::MAX),
            "microphone_volume" => (&mut self.microphone_volume, 0..=400),
            "compress_mb" => (&mut self.compress_mb, 1..=1000),
            _ => return None,
        })
    }

    /// The size "Compress" aims for, in bytes.
    pub fn compress_bytes(&self) -> u64 {
        crate::discord::limit_bytes(self.compress_mb)
    }

    /// The most the replay buffer takes, in memory and on disk. `app_capture`:
    /// whether this Windows can record single apps.
    pub fn buffer_mb(&self, app_capture: bool) -> (u32, u32) {
        let sources = self.system_audio as u64 + self.microphone as u64;
        // Apps are found in the system audio.
        let found = if self.system_audio && self.detect_apps { DETECTED_TRACKS } else { 0 };
        let apps = if self.separate_audio_tracks && app_capture { self.app_tracks.len() as u64 + found } else { 0 };
        let mix = (sources + apps > 0) as u64;
        let tracks = mix + if self.separate_audio_tracks { sources + apps } else { 0 };
        let bytes_per_sec = self.bitrate_mbps as u64 * 1_000_000 / 8 + tracks * AUDIO_BPS / 8;
        let spare = if self.tight_buffer { 1 } else { 3 };
        let total = (bytes_per_sec * (self.replay_seconds + spare) as u64 / 1_000_000) as u32;
        // A little over the limit isn't worth using the disk for.
        let memory = if total > self.replay_memory_mb / 4 * 5 { self.replay_memory_mb } else { total };
        (memory, total - memory)
    }
}

fn default_config(home: Option<String>) -> Config {
    let base = home.filter(|h| !h.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    Config {
        // Alt+F10 and Ctrl+Alt+F9.
        hotkey_modifiers: 1,
        hotkey_key: 0x79,
        record_hotkey_modifiers: 3,
        record_hotkey_key: 0x78,
        replay_seconds: 60,
        monitor: 0,
        resolution: 0,
        fps: 60,
        video_format: "h264".into(),
        bitrate_mbps: 20,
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
        save_folder: base.join("Videos").join("Pirouette"),
        compress_mb: 50,
        save_sound: true,
        save_sound_file: String::new(),
        notifications: true,
        theme: "system".into(),
        accent: "red".into(),
        gpu_priority: "normal".into(),
        low_impact: false,
        start_with_windows: false,
        open_window_on_start: false,
        admin_games: false,
        only_in_games: false,
        replay_memory_mb: 500,
        tight_buffer: false,
        less_video_memory: false,
        log_memory: false,
        full_quality_playback: false,
        // Alt+F11, Alt+F12 and Ctrl+Alt+F11.
        screenshots: true,
        shot_screen_modifiers: 1,
        shot_screen_key: 0x7a,
        shot_window_modifiers: 1,
        shot_window_key: 0x7b,
        shot_pick_modifiers: 3,
        shot_pick_key: 0x7a,
        shot_resize: true,
        shot_cursor: false,
        shot_save: true,
        shot_copy: true,
        shot_format: "png".into(),
        shot_folder: base.join("Pictures").join("Pirouette"),
        shot_sound: true,
        shot_notifications: true,
    }
}

/// Missing file or keys fall back to defaults (save folder = ~/Videos/Pirouette).
pub fn load_config(dir: &Path) -> Config {
    let mut cfg = default_config(home_dir());
    if let Ok(text) = std::fs::read_to_string(dir.join("config.toml")) {
        parse_config(&mut cfg, &text);
    }
    cfg
}

fn parse_config(cfg: &mut Config, text: &str) {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim());
        if let Some(flag) = cfg.flag(key) {
            match value {
                "true" => *flag = true,
                "false" => *flag = false,
                _ => {}
            }
            continue;
        }
        if let Some((number, range)) = cfg.number(key) {
            if let Ok(n) = value.parse::<u32>() {
                *number = n.clamp(*range.start(), *range.end());
            }
            continue;
        }
        if key == "app_tracks" {
            if let Some(list) = parse_list(value) {
                cfg.app_tracks = list;
            }
            continue;
        }
        let Some(text) = parse_string(value) else { continue };
        match key {
            "save_folder" if !text.is_empty() => cfg.save_folder = PathBuf::from(text),
            "shot_folder" if !text.is_empty() => cfg.shot_folder = PathBuf::from(text),
            "shot_format" if matches!(text.as_str(), "png" | "jpg") => cfg.shot_format = text,
            "theme" if matches!(text.as_str(), "system" | "light" | "dark") => cfg.theme = text,
            "accent" => cfg.accent = read_accent(text).unwrap_or(std::mem::take(&mut cfg.accent)),
            "video_format" if matches!(text.as_str(), "h264" | "hevc") => cfg.video_format = text,
            "gpu_priority" if matches!(text.as_str(), "low" | "normal" | "high") => cfg.gpu_priority = text,
            "system_audio_device" => cfg.system_audio_device = text,
            "microphone_device" => cfg.microphone_device = text,
            "save_sound_file" => cfg.save_sound_file = text,
            _ => {}
        }
    }
    if !text.lines().any(|line| line.trim_start().starts_with("shot_sound")) {
        cfg.shot_sound = cfg.save_sound;
    }
}

/// A one-line TOML array of strings: `["a", 'b']`.
fn parse_list(value: &str) -> Option<Vec<String>> {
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

/// The value `save_keys` takes for a list of strings.
pub fn format_list(list: &[String]) -> String {
    format!("[{}]", list.iter().map(|s| quote(s)).collect::<Vec<_>>().join(", "))
}

/// A TOML basic ("...") or literal ('...') string, nothing after it.
/// Same rules as the recorder's parser. Bare words (gpu_priority = high,
/// written by hand) are accepted too.
fn parse_string(value: &str) -> Option<String> {
    if !value.starts_with(['"', '\'']) {
        return (!value.is_empty() && !value.contains(char::is_whitespace)).then(|| value.to_string());
    }
    let (s, rest) = take_string(value)?;
    rest.trim().is_empty().then_some(s)
}

/// The string at the start of `value`, and what follows it.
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

/// Keys the recorder stores as quoted strings.
const STRING_KEYS: &[&str] = &[
    "save_folder", "theme", "accent", "gpu_priority", "video_format", "system_audio_device", "microphone_device",
    "save_sound_file", "shot_format", "shot_folder",
];

fn quote(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// How the recorder writes a value: strings quoted with `\` and `"` escaped,
/// numbers and `true`/`false` bare. Values that are already quoted pass through.
fn format_value(key: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    let quoted = trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"')) || (trimmed.starts_with('\'') && trimmed.ends_with('\'')));
    if STRING_KEYS.contains(&key) && !quoted { quote(raw) } else { trimmed.to_string() }
}

/// Update only the given `key = value` lines in config.toml, leaving the rest
/// of the file untouched. Values are written the way the recorder writes them
/// (pass raw values: `C:\clips`, `dark`, `true`, `60`; string keys get quoted).
/// Keys not in the file are appended. The write is atomic (temp file + rename).
pub fn save_keys(dir: &Path, updates: &[(&str, String)]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    for (key, raw) in updates {
        let new = format!("{key} = {}", format_value(key, raw));
        let mut found = false;
        for l in lines.iter_mut() {
            let t = l.trim();
            if !t.starts_with('#') && t.split_once('=').is_some_and(|(k, _)| k.trim() == *key) {
                *l = new.clone();
                found = true;
            }
        }
        if !found {
            lines.push(new);
        }
    }
    let mut out = lines.join(eol);
    out.push_str(eol);
    let tmp = dir.join(format!("config.toml.{}.tmp", std::process::id()));
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// What can go wrong with sound: one device, or all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioPart {
    Output,
    Mic,
    Encoder,
}

/// Why something isn't recorded, as the recorder saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioTrouble {
    pub part: AudioPart,
    /// Windows' error code (HRESULT).
    pub code: u32,
    /// The device's name, or empty if it wasn't found.
    pub device: String,
}

impl AudioTrouble {
    /// "mic 8889000A Headset (USB)"
    pub fn parse(text: &str) -> Option<Self> {
        let mut words = text.trim().splitn(3, ' ');
        let part = match words.next()? {
            "output" => AudioPart::Output,
            "mic" => AudioPart::Mic,
            "encoder" => AudioPart::Encoder,
            _ => return None,
        };
        let code = u32::from_str_radix(words.next()?, 16).ok()?;
        Some(Self { part, code, device: words.next().unwrap_or("").trim().to_string() })
    }
}

/// What the recorder wrote to status.txt when its state last changed. The file
/// alone doesn't say whether the recorder is still running.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecorderStatus {
    /// e.g. "Recording 1080p60 with NVIDIA H.264 Encoder MFT"
    pub video: String,
    /// e.g. "Audio error: output locked by another app", or empty.
    pub audio_problem: String,
    /// The same in detail.
    pub audio_troubles: Vec<AudioTrouble>,
    pub replay_seconds: u32,
    /// Unix seconds of the last write.
    pub updated_unix: u64,
}

impl RecorderStatus {
    /// What `video` says while "Only while a game is open" keeps it idle.
    pub const WAITING: &str = "Waiting for a game";

    pub fn waiting(&self) -> bool {
        self.video == Self::WAITING
    }
}

pub fn read_status(dir: &Path) -> Option<RecorderStatus> {
    let text = std::fs::read_to_string(dir.join("status.txt")).ok()?;
    let mut s = RecorderStatus::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "video" => s.video = v.to_string(),
            "audio_problem" => s.audio_problem = v.to_string(),
            "audio_trouble" => s.audio_troubles.extend(AudioTrouble::parse(v)),
            "replay_seconds" => s.replay_seconds = v.parse().unwrap_or(0),
            "updated" => s.updated_unix = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pirouette-core-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn dirs() {
        assert_eq!(dir_from(true, Some(r"C:\Users\x\AppData\Roaming".into()), None), PathBuf::from(r"C:\Users\x\AppData\Roaming").join("pirouette"));
        assert_eq!(dir_from(false, Some("ignored".into()), Some("/home/x".into())), PathBuf::from("/home/x/.config/pirouette"));
        assert_eq!(dir_from(true, None, Some("/h".into())), PathBuf::from("/h/.config/pirouette"));
        assert_eq!(dir_from(false, None, None), PathBuf::from("./pirouette"));
    }

    #[test]
    fn defaults_when_missing() {
        let d = tmp("defaults");
        let c = load_config(&d);
        assert_eq!((c.theme.as_str(), c.replay_seconds, c.gpu_priority.as_str(), c.low_impact), ("system", 60, "normal", false));
        assert!(c.save_folder.ends_with("Videos/Pirouette") || c.save_folder.ends_with(r"Videos\Pirouette"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn parses_recorder_format() {
        let d = tmp("parse");
        std::fs::write(
            d.join("config.toml"),
            "hotkey_key = 70\n# comment\nsave_folder = \"C:\\\\Users\\\\x\\\\Vids \\\"q\\\"\"\ntheme = \"dark\"\nreplay_seconds = 120\ngpu_priority = \"high\"\nlow_impact = true\nfps = 60\n",
        )
        .unwrap();
        let c = load_config(&d);
        assert_eq!(c.save_folder, PathBuf::from(r#"C:\Users\x\Vids "q""#));
        assert_eq!((c.theme.as_str(), c.replay_seconds, c.gpu_priority.as_str(), c.low_impact), ("dark", 120, "high", true));
        std::fs::write(d.join("config.toml"), "save_folder = 'C:\\Users\\you\\Videos'\ntheme = \"purple\"\nreplay_seconds = 99999\nlow_impact = maybe\ngpu_priority = low\n").unwrap();
        let c = load_config(&d);
        assert_eq!(c.save_folder, PathBuf::from(r"C:\Users\you\Videos"));
        assert_eq!((c.theme.as_str(), c.replay_seconds, c.gpu_priority.as_str(), c.low_impact), ("system", 1800, "low", false));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn starting_with_windows_and_opening_the_window_are_separate() {
        let d = tmp("startup");
        let both = |c: Config| (c.start_with_windows, c.open_window_on_start);
        assert_eq!(both(load_config(&d)), (false, false));
        save_keys(&d, &[("start_with_windows", "true".into())]).unwrap();
        assert_eq!(both(load_config(&d)), (true, false));
        save_keys(&d, &[("start_with_windows", "false".into()), ("open_window_on_start", "true".into())]).unwrap();
        assert_eq!(both(load_config(&d)), (false, true));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_keys_keeps_other_lines() {
        let d = tmp("save");
        let before = "# my notes\nfps = 60\ntheme = \"light\"\n\nsave_folder = \"D:\\\\old\"\n";
        std::fs::write(d.join("config.toml"), before).unwrap();
        save_keys(
            &d,
            &[
                ("theme", "dark".into()),
                ("save_folder", r#"E:\Clips \ "x""#.to_string()),
                ("low_impact", "true".into()),
                ("gpu_priority", "high".into()),
                ("replay_seconds", "90".into()),
            ],
        )
        .unwrap();
        let after = std::fs::read_to_string(d.join("config.toml")).unwrap();
        assert_eq!(
            after,
            "# my notes\nfps = 60\ntheme = \"dark\"\n\nsave_folder = \"E:\\\\Clips \\\\ \\\"x\\\"\"\nlow_impact = true\ngpu_priority = \"high\"\nreplay_seconds = 90\n"
        );
        let c = load_config(&d);
        assert_eq!(c.save_folder, PathBuf::from(r#"E:\Clips \ "x""#));
        assert_eq!((c.theme.as_str(), c.replay_seconds, c.gpu_priority.as_str(), c.low_impact), ("dark", 90, "high", true));
        assert!(std::fs::read_dir(&d).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_keys_creates_dir_and_keeps_crlf() {
        let d = tmp("crlf").join("nested");
        save_keys(&d, &[("theme", "light".into())]).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("config.toml")).unwrap(), "theme = \"light\"\n");
        std::fs::write(d.join("config.toml"), "fps = 30\r\ntheme = \"dark\"\r\n").unwrap();
        save_keys(&d, &[("theme", "\"system\"".into())]).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("config.toml")).unwrap(), "fps = 30\r\ntheme = \"system\"\r\n");
        let _ = std::fs::remove_dir_all(d.parent().unwrap());
    }

    #[test]
    fn status() {
        let d = tmp("status");
        assert_eq!(read_status(&d), None);
        std::fs::write(
            d.join("status.txt"),
            "video=Recording 1080p60 with X = Y\naudio_problem=\nreplay_seconds=60\nupdated=1700000000\nextra=1\n",
        )
        .unwrap();
        let s = read_status(&d).unwrap();
        assert_eq!(s.video, "Recording 1080p60 with X = Y");
        assert_eq!((s.audio_problem.as_str(), s.replay_seconds, s.updated_unix), ("", 60, 1_700_000_000));
        assert_eq!(s.audio_troubles, []);
        std::fs::write(
            d.join("status.txt"),
            "audio_trouble=output 8889000A Speakers = (USB)\naudio_trouble=mic 80070490 \naudio_trouble=new 1\n",
        )
        .unwrap();
        let trouble = |part, code, device: &str| AudioTrouble { part, code, device: device.into() };
        assert_eq!(
            read_status(&d).unwrap().audio_troubles,
            [trouble(AudioPart::Output, 0x8889000A, "Speakers = (USB)"), trouble(AudioPart::Mic, 0x80070490, "")]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn every_setting_survives_saving() {
        let d = tmp("all");
        let tracks = vec!["Discord: discord.exe".to_string(), r#"A "b", c: x.exe, y.exe"#.to_string()];
        let updates: Vec<(&str, String)> = vec![
            ("hotkey_modifiers", "6".into()),
            ("hotkey_key", "112".into()),
            ("record_hotkey_modifiers", "0".into()),
            ("record_hotkey_key", "0".into()),
            ("replay_seconds", "90".into()),
            ("monitor", "1".into()),
            ("resolution", "1080".into()),
            ("fps", "144".into()),
            ("video_format", "hevc".into()),
            ("bitrate_mbps", "35".into()),
            ("capture_cursor", "false".into()),
            ("keep_stretched", "false".into()),
            ("system_audio", "false".into()),
            ("system_audio_device", "{0.0.0.00000000}.{abc}".into()),
            ("microphone", "true".into()),
            ("microphone_device", "{0.0.1.00000000}.{def}".into()),
            ("microphone_volume", "150".into()),
            ("separate_audio_tracks", "false".into()),
            ("detect_apps", "false".into()),
            ("app_tracks", format_list(&tracks)),
            ("save_folder", r"D:\Clips".into()),
            ("compress_mb", "20".into()),
            ("save_sound", "false".into()),
            ("save_sound_file", r"C:\Sounds\my ding.wav".into()),
            ("notifications", "false".into()),
            ("theme", "dark".into()),
            ("accent", "white".into()),
            ("gpu_priority", "high".into()),
            ("low_impact", "true".into()),
            ("start_with_windows", "true".into()),
            ("open_window_on_start", "true".into()),
            ("admin_games", "true".into()),
            ("only_in_games", "true".into()),
            ("replay_memory_mb", "900".into()),
            ("tight_buffer", "true".into()),
            ("less_video_memory", "true".into()),
            ("log_memory", "true".into()),
            ("full_quality_playback", "true".into()),
            ("screenshots", "false".into()),
            ("shot_screen_modifiers", "0".into()),
            ("shot_screen_key", "44".into()),
            ("shot_window_modifiers", "4".into()),
            ("shot_window_key", "45".into()),
            ("shot_pick_modifiers", "8".into()),
            ("shot_pick_key", "46".into()),
            ("shot_resize", "false".into()),
            ("shot_cursor", "true".into()),
            ("shot_save", "false".into()),
            ("shot_copy", "false".into()),
            ("shot_format", "jpg".into()),
            ("shot_folder", r"D:\Shots".into()),
            ("shot_notifications", "false".into()),
        ];
        save_keys(&d, &updates).unwrap();
        assert!(!load_config(&d).shot_sound, "as for clips, until it's set");
        save_keys(&d, &[("shot_sound", "true".into())]).unwrap();
        let wanted = Config {
            hotkey_modifiers: 6,
            hotkey_key: 112,
            record_hotkey_modifiers: 0,
            record_hotkey_key: 0,
            replay_seconds: 90,
            monitor: 1,
            resolution: 1080,
            fps: 144,
            video_format: "hevc".into(),
            bitrate_mbps: 35,
            capture_cursor: false,
            keep_stretched: false,
            system_audio: false,
            system_audio_device: "{0.0.0.00000000}.{abc}".into(),
            microphone: true,
            microphone_device: "{0.0.1.00000000}.{def}".into(),
            microphone_volume: 150,
            separate_audio_tracks: false,
            detect_apps: false,
            app_tracks: tracks,
            save_folder: r"D:\Clips".into(),
            compress_mb: 20,
            save_sound: false,
            save_sound_file: r"C:\Sounds\my ding.wav".into(),
            notifications: false,
            theme: "dark".into(),
            accent: "white".into(),
            gpu_priority: "high".into(),
            low_impact: true,
            start_with_windows: true,
            open_window_on_start: true,
            admin_games: true,
            only_in_games: true,
            replay_memory_mb: 900,
            tight_buffer: true,
            less_video_memory: true,
            log_memory: true,
            full_quality_playback: true,
            screenshots: false,
            shot_screen_modifiers: 0,
            shot_screen_key: 44,
            shot_window_modifiers: 4,
            shot_window_key: 45,
            shot_pick_modifiers: 8,
            shot_pick_key: 46,
            shot_resize: false,
            shot_cursor: true,
            shot_save: false,
            shot_copy: false,
            shot_format: "jpg".into(),
            shot_folder: r"D:\Shots".into(),
            shot_sound: true,
            shot_notifications: false,
        };
        assert_eq!(load_config(&d), wanted);
        // Out of range is pulled back in; nonsense changes nothing.
        std::fs::write(d.join("config.toml"), "fps = 9999\nbitrate_mbps = 0\nmicrophone_volume = 500\ncompress_mb = 0\nreplay_seconds = -1\napp_tracks = [\"a\"").unwrap();
        let c = load_config(&d);
        assert_eq!((c.fps, c.bitrate_mbps, c.microphone_volume, c.compress_mb, c.replay_seconds), (360, 1, 400, 1, 60));
        assert!(c.app_tracks.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_window_can_have_any_colour() {
        assert_eq!(parse_color("#FF8800"), Some(0xff8800));
        assert_eq!(parse_color(" 00ff7f "), Some(0x00ff7f));
        assert_eq!(["#ff880", "#ff88000", "#ff88zz", "##ff880", "+ff880", "é1234", ""].map(parse_color), [None; 7]);
        let d = tmp("colour");
        save_keys(&d, &[("accent", format_color(0x0a8cff))]).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("config.toml")).unwrap(), "accent = \"#0a8cff\"\n");
        assert_eq!(load_config(&d).accent, "#0a8cff");
        std::fs::write(d.join("config.toml"), "accent = \"#nope\"\n").unwrap();
        assert_eq!(load_config(&d).accent, "red");
        // Those that aren't offered any more look the same as before.
        for (name, now) in [("green", "#4fc470"), ("grey", "#c1c1c1"), ("white", "white"), ("blue", "blue")] {
            std::fs::write(d.join("config.toml"), format!("accent = \"{name}\"\n")).unwrap();
            assert_eq!(load_config(&d).accent, now);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn buffer_memory_counts_the_audio_tracks() {
        let mut c = Config { bitrate_mbps: 20, replay_seconds: 60, ..Config::default() };
        // 63 s of 2.5 MB/s video and 24 kB/s for each track: the mix, the
        // system audio, and six for apps.
        assert_eq!((c.buffer_mb(true), c.buffer_mb(false)), ((169, 0), (160, 0)));
        (c.separate_audio_tracks, c.detect_apps) = (false, false);
        assert_eq!(c.buffer_mb(true), (159, 0));
        c.system_audio = false;
        assert_eq!(c.buffer_mb(true), (157, 0));
        (c.system_audio, c.microphone, c.separate_audio_tracks) = (true, true, true);
        c.app_tracks = vec!["a.exe".into(); 2];
        assert_eq!((c.buffer_mb(true), c.buffer_mb(false)), ((165, 0), (162, 0)));
        // The same limits as in the recorder.
        (c.system_audio, c.microphone, c.separate_audio_tracks) = (false, false, false);
        for (seconds, wanted) in [(237, (600, 0)), (300, (500, 257)), (1200, (500, 2507))] {
            c.replay_seconds = seconds;
            assert_eq!(c.buffer_mb(true), wanted);
        }
    }
}
