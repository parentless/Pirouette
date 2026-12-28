//! What keeps sound from being recorded: Windows' error codes in words, for
//! the tray, the log and (through status.txt) the window's help.

use crate::prelude::*;

use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_NOT_FOUND};
use windows::Win32::Media::Audio::*;
use windows::core::HRESULT;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    /// What the PC plays.
    Output,
    Mic,
    /// Everything: the devices are fine, but no sound gets into the clip.
    Encoder,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Trouble {
    pub part: Part,
    pub code: u32,
    /// The device's name, if we got that far.
    pub device: String,
}

impl Part {
    fn word(self) -> &'static str {
        match self {
            Part::Output => "output",
            Part::Mic => "mic",
            Part::Encoder => "encoder",
        }
    }
}

/// The code's name in Windows' own headers, and what it means. For the log.
pub fn explain(code: u32) -> (&'static str, &'static str) {
    match HRESULT(code as i32) {
        AUDCLNT_E_DEVICE_IN_USE => ("AUDCLNT_E_DEVICE_IN_USE", "another app has the device to itself (exclusive mode)"),
        AUDCLNT_E_DEVICE_INVALIDATED => ("AUDCLNT_E_DEVICE_INVALIDATED", "unplugged, turned off or set up anew"),
        AUDCLNT_E_ENDPOINT_CREATE_FAILED => ("AUDCLNT_E_ENDPOINT_CREATE_FAILED", "unplugged, turned off or its driver is stuck"),
        AUDCLNT_E_RESOURCES_INVALIDATED => ("AUDCLNT_E_RESOURCES_INVALIDATED", "Windows took the device back"),
        AUDCLNT_E_SERVICE_NOT_RUNNING => ("AUDCLNT_E_SERVICE_NOT_RUNNING", "the Windows Audio service isn't running"),
        AUDCLNT_E_UNSUPPORTED_FORMAT => ("AUDCLNT_E_UNSUPPORTED_FORMAT", "the device doesn't take the sound format"),
        E_ACCESSDENIED => ("E_ACCESSDENIED", "Windows' privacy settings or a security app don't allow it"),
        c if c == ERROR_NOT_FOUND.to_hresult() => ("E_NOTFOUND", "there is no such device"),
        _ => ("", ""),
    }
}

/// "0x8889000A AUDCLNT_E_DEVICE_IN_USE (another app has ...)", or Windows' own
/// text for codes without words here.
pub fn describe(e: &windows::core::Error) -> String {
    let code = e.code().0 as u32;
    match explain(code) {
        ("", _) => format!("0x{code:08X} ({})", e.message().trim()),
        (name, meaning) => format!("0x{code:08X} {name} ({meaning})"),
    }
}

/// A few words for the tray, whose tooltip is short.
fn short(t: &Trouble) -> String {
    match HRESULT(t.code as i32) {
        _ if t.part == Part::Encoder => format!("failed, no sound in clips (0x{:08X})", t.code),
        AUDCLNT_E_DEVICE_IN_USE => "locked by another app".into(),
        AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_ENDPOINT_CREATE_FAILED | AUDCLNT_E_RESOURCES_INVALIDATED => {
            "unplugged or turned off".into()
        }
        AUDCLNT_E_SERVICE_NOT_RUNNING => "off, Windows Audio isn't running".into(),
        E_ACCESSDENIED => "blocked by Windows".into(),
        c if c == ERROR_NOT_FOUND.to_hresult() => "not found".into(),
        _ => format!("won't open (0x{:08X})", t.code),
    }
}

/// One line for the tray, or empty.
pub fn line(troubles: &[Trouble]) -> String {
    match troubles {
        [] => String::new(),
        [a, b] if short(a) == short(b) => format!("Audio error: {} and {} {}", a.part.word(), b.part.word(), short(a)),
        all => {
            let each: Vec<String> = all.iter().map(|t| format!("{} {}", t.part.word(), short(t))).collect();
            format!("Audio error: {}", each.join(", "))
        }
    }
}

/// The status file's lines about it: `audio_trouble=mic 8889000A Headset`.
pub fn status_lines(troubles: &[Trouble]) -> String {
    troubles.iter().map(|t| format!("audio_trouble={} {:08X} {}\n", t.part.word(), t.code, crate::status::one_line(&t.device))).collect()
}

/// Whether a failure is worth a line in the log: the first one, a new reason,
/// the try after which the user is told, and then about once an hour.
pub fn worth_logging(before: Option<u32>, code: u32, attempts: u32) -> bool {
    before != Some(code) || attempts == TELL_AFTER || attempts % 120 == 0
}

/// The first tries often fail while apps are still starting up and then work,
/// so the user is only told once this many have failed.
pub const TELL_AFTER: u32 = 2;

#[cfg(test)]
mod tests {
    use super::*;

    fn t(part: Part, code: HRESULT) -> Trouble {
        Trouble { part, code: code.0 as u32, device: "Headset\r\n(USB)".into() }
    }

    #[test]
    fn says_what_is_wrong_in_one_line() {
        let locked = |p| t(p, AUDCLNT_E_DEVICE_IN_USE);
        assert_eq!(line(&[]), "");
        assert_eq!(line(&[locked(Part::Output)]), "Audio error: output locked by another app");
        assert_eq!(line(&[locked(Part::Output), locked(Part::Mic)]), "Audio error: output and mic locked by another app");
        let blocked = t(Part::Mic, E_ACCESSDENIED);
        let both = line(&[locked(Part::Output), blocked.clone()]);
        assert_eq!(both, "Audio error: output locked by another app, mic blocked by Windows");
        let missing = t(Part::Mic, ERROR_NOT_FOUND.to_hresult());
        assert_eq!(line(&[missing]), "Audio error: mic not found");
        assert_eq!(line(&[t(Part::Mic, HRESULT(0x80004005u32 as i32))]), "Audio error: mic won't open (0x80004005)");
        // The tray's tooltip takes 127 characters, status and buffer included.
        assert!(both.len() < 80, "{}", both.len());
    }

    #[test]
    fn the_window_gets_part_code_and_device() {
        assert_eq!(
            status_lines(&[t(Part::Output, AUDCLNT_E_DEVICE_IN_USE), t(Part::Mic, E_ACCESSDENIED)]),
            "audio_trouble=output 8889000A Headset  (USB)\naudio_trouble=mic 80070005 Headset  (USB)\n"
        );
    }

    #[test]
    fn the_same_failure_is_logged_now_and_then() {
        let logged = (0..=240).filter(|&n| worth_logging((n > 0).then_some(7), 7, n)).collect::<Vec<_>>();
        assert_eq!(logged, [0, 2, 120, 240]);
        assert!(worth_logging(Some(7), 8, 5));
    }

    #[test]
    fn codes_get_their_names() {
        let e = windows::core::Error::from_hresult(AUDCLNT_E_DEVICE_IN_USE);
        assert_eq!(describe(&e), "0x8889000A AUDCLNT_E_DEVICE_IN_USE (another app has the device to itself (exclusive mode))");
        assert!(describe(&crate::rt::error("no client")).starts_with("0x80004005 (no client"));
    }
}
