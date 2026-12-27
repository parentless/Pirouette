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

/// The subset of config.toml the UI cares about. Unknown keys are preserved
/// when saving (see `save_keys`).
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub save_folder: PathBuf,
    /// "system" | "light" | "dark"
    pub theme: String,
    pub replay_seconds: u32,
    /// "low" | "normal" | "high": GPU scheduling priority of the capture thread.
    pub gpu_priority: String,
    /// Skip duplicate frames and lower capture thread priority.
    pub low_impact: bool,
    /// Start the recorder (just the tray icon) when the user signs in.
    pub start_with_windows: bool,
    /// Open this window also when Windows starts the recorder (default: no, only the tray icon).
    pub open_window_on_start: bool,
}

fn default_config(home: Option<String>) -> Config {
    let base = home.filter(|h| !h.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    Config {
        save_folder: base.join("Videos").join("Pirouette"),
        theme: "system".into(),
        replay_seconds: 60,
        gpu_priority: "normal".into(),
        low_impact: false,
        start_with_windows: false,
        open_window_on_start: false,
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
        let value = value.trim();
        match key.trim() {
            "save_folder" => {
                if let Some(s) = parse_string(value).filter(|s| !s.is_empty()) {
                    cfg.save_folder = PathBuf::from(s);
                }
            }
            "theme" => {
                if let Some(s) = parse_string(value).filter(|s| matches!(s.as_str(), "system" | "light" | "dark")) {
                    cfg.theme = s;
                }
            }
            "gpu_priority" => {
                if let Some(s) = parse_string(value).filter(|s| matches!(s.as_str(), "low" | "normal" | "high")) {
                    cfg.gpu_priority = s;
                }
            }
            "replay_seconds" => {
                if let Ok(n) = value.parse::<u32>() {
                    cfg.replay_seconds = n.clamp(5, 30 * 60);
                }
            }
            "start_with_windows" => match value {
                "true" => cfg.start_with_windows = true,
                "false" => cfg.start_with_windows = false,
                _ => {}
            },
            "open_window_on_start" => match value {
                "true" => cfg.open_window_on_start = true,
                "false" => cfg.open_window_on_start = false,
                _ => {}
            },
            "low_impact" => match value {
                "true" => cfg.low_impact = true,
                "false" => cfg.low_impact = false,
                _ => {}
            },
            _ => {}
        }
    }
}

/// A TOML basic ("...") or literal ('...') string, nothing after it.
/// Same rules as the recorder's parser. Bare words (gpu_priority = high,
/// written by hand) are accepted too.
fn parse_string(value: &str) -> Option<String> {
    if let Some(inner) = value.strip_prefix('\'') {
        let end = inner.find('\'')?;
        return inner[end + 1..].trim().is_empty().then(|| inner[..end].to_string());
    }
    let Some(inner) = value.strip_prefix('"') else {
        return (!value.is_empty() && !value.contains(char::is_whitespace)).then(|| value.to_string());
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return inner[i + 1..].trim().is_empty().then_some(out),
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
const STRING_KEYS: &[&str] = &["save_folder", "theme", "gpu_priority", "system_audio_device", "microphone_device", "save_sound_file"];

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

/// What the recorder wrote to status.txt when its state last changed. The file
/// alone doesn't say whether the recorder is still running.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecorderStatus {
    /// e.g. "Recording 1080p60 with NVIDIA H.264 Encoder MFT"
    pub video: String,
    /// e.g. "Audio error: output locked by another app", or empty.
    pub audio_problem: String,
    pub replay_seconds: u32,
    /// Unix seconds of the last write.
    pub updated_unix: u64,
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
        let _ = std::fs::remove_dir_all(&d);
    }
}
