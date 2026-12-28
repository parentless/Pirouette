//! The status file the Pirouette window reads: `%APPDATA%\pirouette\status.txt`,
//! UTF-8 `key=value` lines. Written at start and when the content changes;
//! readers tell that the recorder is alive by its hidden window.

use crate::prelude::*;

use crate::config::Config;
use crate::rt::{fs, path};
use crate::trouble::{self, Trouble};

/// Instead of the capture's own status, while there is none on purpose. The
/// window knows it by these words.
pub const WAITING: &str = "Waiting for a game";

pub fn file_path() -> String {
    path::join(&Config::dir(), "status.txt")
}

/// Single-line value: line breaks would break the format.
pub fn one_line(text: &str) -> String {
    text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect::<String>().trim().to_string()
}

/// The part of the file that describes the recorder (everything but `updated`).
fn body(video: &str, audio: &[Trouble], replay_seconds: u32) -> String {
    format!(
        "video={}\naudio_problem={}\n{}replay_seconds={replay_seconds}\n",
        one_line(video),
        trouble::line(audio),
        trouble::status_lines(audio)
    )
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
    /// Body of the file on disk, once one was written.
    written: Option<String>,
}

impl StatusFile {
    /// The body to write and the file's content, unless it's on disk already.
    fn next(&self, video: &str, audio: &[Trouble], replay_seconds: u32, now: u64) -> Option<(String, String)> {
        let body = body(video, audio, replay_seconds);
        if self.written.as_ref() == Some(&body) {
            return None;
        }
        let text = with_timestamp(&body, now);
        Some((body, text))
    }

    /// Write the file if its content changed. Errors are ignored: it's only a
    /// courtesy to the window, and the next tick tries again.
    pub fn update(&mut self, video: &str, audio: &[Trouble], replay_seconds: u32) {
        if let Some((body, text)) = self.next(video, audio, replay_seconds, now()) {
            if fs::write_atomic(&file_path(), text.as_bytes()).is_ok() {
                self.written = Some(body);
            }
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

    fn mic() -> Trouble {
        Trouble { part: trouble::Part::Mic, code: 0x8889000A, device: "Head\nset".into() }
    }

    #[test]
    fn formats_key_value_lines() {
        let text = with_timestamp(&body("Capturing 1920x1080 @ 60 fps", &[], 60), 1_700_000_000);
        assert_eq!(
            text,
            "video=Capturing 1920x1080 @ 60 fps\naudio_problem=\nreplay_seconds=60\nupdated=1700000000\n"
        );
    }

    #[test]
    fn values_stay_on_one_line() {
        let text = body("a\nb\r\nc ", &[mic()], 30);
        assert_eq!(
            text,
            "video=a b  c\naudio_problem=Audio error: mic locked by another app\n\
             audio_trouble=mic 8889000A Head set\nreplay_seconds=30\n"
        );
    }

    #[test]
    fn writes_only_on_change() {
        let mut f = StatusFile::default();
        let (body, text) = f.next("ok", &[], 60, 1000).unwrap();
        assert!(text.ends_with("updated=1000\n"));
        // Not written yet (say the disk refused): still due.
        assert!(f.next("ok", &[], 60, 1002).is_some());
        f.written = Some(body);
        assert!(f.next("ok", &[], 60, 1002).is_none());
        assert!(f.next("ok", &[], 60, 100_000).is_none());
        assert!(f.next("Video error: x", &[], 60, 1010).is_some());
        assert!(f.next("ok", &[mic()], 60, 1012).is_some());
        assert!(f.next("ok", &[], 90, 1013).is_some());
    }

    #[test]
    fn converts_filetime_to_unix_seconds() {
        assert_eq!(unix_seconds(116_444_736_000_000_000), 0);
        assert_eq!(unix_seconds(116_444_736_000_000_000 + 5 * 10_000_000), 5);
        assert_eq!(unix_seconds(0), 0);
    }
}
