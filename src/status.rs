//! The status file the Pirouette window reads: `%APPDATA%\pirouette\status.txt`,
//! UTF-8 `key=value` lines. Written from the tray timer when something
//! changed, plus a heartbeat so readers can tell the recorder is alive.

use crate::prelude::*;

use crate::config::Config;
use crate::rt::{fs, path};

/// Rewrite at least this often even when nothing changed.
const HEARTBEAT_SECONDS: u64 = 10;

pub fn file_path() -> String {
    path::join(&Config::dir(), "status.txt")
}

/// Single-line value: line breaks would break the format.
fn one_line(text: &str) -> String {
    text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect::<String>().trim().to_string()
}

/// The part of the file that describes the recorder (everything but `updated`).
fn body(video: &str, audio_problem: &str, replay_seconds: u32) -> String {
    format!("video={}\naudio_problem={}\nreplay_seconds={replay_seconds}\n", one_line(video), one_line(audio_problem))
}

fn with_timestamp(body: &str, now: u64) -> String {
    format!("{body}updated={now}\n")
}

/// Unix seconds from a FILETIME (100 ns ticks since 1601).
pub fn unix_seconds(filetime: u64) -> u64 {
    (filetime / 10_000_000).saturating_sub(11_644_473_600)
}

fn now() -> u64 {
    use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    let ft = unsafe { GetSystemTimeAsFileTime() };
    unix_seconds((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64)
}

#[derive(Default)]
pub struct StatusFile {
    last_body: String,
    last_write: Option<u64>,
}

impl StatusFile {
    /// Whether a file with `body` should be written at time `now`.
    fn due(&self, body: &str, now: u64) -> bool {
        match self.last_write {
            None => true,
            Some(at) => body != self.last_body || now.saturating_sub(at) >= HEARTBEAT_SECONDS,
        }
    }

    /// The file's content if it should be written now, and remember that it was.
    fn next(&mut self, video: &str, audio_problem: &str, replay_seconds: u32, now: u64) -> Option<String> {
        let body = body(video, audio_problem, replay_seconds);
        if !self.due(&body, now) {
            return None;
        }
        let text = with_timestamp(&body, now);
        self.last_body = body;
        self.last_write = Some(now);
        Some(text)
    }

    /// Write the file if it's due. Errors are ignored: it's only a courtesy
    /// to the window, and the next tick tries again.
    pub fn update(&mut self, video: &str, audio_problem: &str, replay_seconds: u32) {
        if let Some(text) = self.next(video, audio_problem, replay_seconds, now()) {
            let _ = fs::write_atomic(&file_path(), text.as_bytes());
        }
    }

    pub fn remove(&mut self) {
        fs::remove(&file_path());
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_key_value_lines() {
        let text = with_timestamp(&body("Capturing 1920x1080 @ 60 fps", "", 60), 1_700_000_000);
        assert_eq!(
            text,
            "video=Capturing 1920x1080 @ 60 fps\naudio_problem=\nreplay_seconds=60\nupdated=1700000000\n"
        );
    }

    #[test]
    fn values_stay_on_one_line() {
        let text = body("a\nb\r\nc ", "  mic\nmuted", 30);
        assert_eq!(text, "video=a b  c\naudio_problem=mic muted\nreplay_seconds=30\n");
        assert_eq!(text.lines().count(), 3);
    }

    #[test]
    fn writes_on_change_or_after_the_heartbeat() {
        let mut f = StatusFile::default();
        let first = f.next("ok", "", 60, 1000).unwrap();
        assert!(first.ends_with("updated=1000\n"));
        // Same content shortly after: nothing to write.
        assert!(f.next("ok", "", 60, 1002).is_none());
        assert!(f.next("ok", "", 60, 1009).is_none());
        // A change is written right away.
        assert!(f.next("Video error: x", "", 60, 1010).is_some());
        assert!(f.next("Video error: x", "", 60, 1011).is_none());
        assert!(f.next("Video error: x", "mic gone", 60, 1012).is_some());
        assert!(f.next("Video error: x", "mic gone", 90, 1013).is_some());
        // Heartbeat.
        assert!(f.next("Video error: x", "mic gone", 90, 1022).is_none());
        let beat = f.next("Video error: x", "mic gone", 90, 1023).unwrap();
        assert!(beat.ends_with("updated=1023\n"));
    }

    #[test]
    fn converts_filetime_to_unix_seconds() {
        assert_eq!(unix_seconds(116_444_736_000_000_000), 0);
        assert_eq!(unix_seconds(116_444_736_000_000_000 + 5 * 10_000_000), 5);
        assert_eq!(unix_seconds(0), 0);
    }
}
