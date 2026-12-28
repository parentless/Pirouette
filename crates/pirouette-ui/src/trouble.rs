//! Sound that isn't recorded: what it means and what to do about it, in words.
use pirouette_core::settings::{AudioPart, AudioTrouble};

use crate::backend;

/// Where a help card's button leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// The Audio part of our own settings.
    Ours,
    /// One of Windows' own pages: program or address, and arguments.
    Windows(&'static str, &'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Help {
    pub title: String,
    pub why: String,
    pub steps: Vec<String>,
    pub button: (&'static str, Fix),
    /// For whoever helps: "0x8889000A".
    pub code: String,
}

/// The old Sound window. Only there can exclusive use be turned off by name
/// on both Windows 10 and 11.
const PLAYBACK: Fix = Fix::Windows("control.exe", "mmsys.cpl,,0");
const RECORDING: Fix = Fix::Windows("control.exe", "mmsys.cpl,,1");

fn what(part: AudioPart) -> &'static str {
    match part {
        AudioPart::Output => "System audio",
        AudioPart::Mic => "Your microphone",
        AudioPart::Encoder => "Sound",
    }
}

fn help(t: &AudioTrouble) -> Help {
    let mic = t.part == AudioPart::Mic;
    let device = if !t.device.is_empty() {
        t.device.clone()
    } else if mic {
        "the microphone".into()
    } else {
        "the output".into()
    };
    let sound_window = ("Open Sound settings", if mic { RECORDING } else { PLAYBACK });
    let choose = ("Choose a device", Fix::Ours);
    let steps = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (why, steps, button) = match (t.part, t.code) {
        (AudioPart::Encoder, _) => (
            "The devices are fine, but Windows can't turn their sound into a track for the clip.".to_string(),
            steps(&[
                "Restart Pirouette, and your PC if that doesn't help.",
                "On an “N” edition of Windows, add the Media Feature Pack under Optional features.",
            ]),
            ("Open Optional features", Fix::Windows("ms-settings:optionalfeatures", "")),
        ),
        // AUDCLNT_E_DEVICE_IN_USE
        (_, 0x8889_000A) => (
            format!("Another app is keeping {device} to itself."),
            vec![
                format!("In Sound settings, double-click {device} and open Advanced."),
                "Untick “Allow applications to take exclusive control of this device”.".into(),
                "Restart the app that uses it. In Voicemeeter, pick the device's MME version, not WDM or KS.".into(),
            ],
            sound_window,
        ),
        // E_ACCESSDENIED
        (AudioPart::Mic, 0x8007_0005) => (
            "Windows doesn't let apps use it.".into(),
            steps(&[
                "In Windows' microphone settings, turn on “Microphone access”.",
                "Further down, turn on “Let desktop apps access your microphone”.",
                "Still blocked? Look for a microphone lock in your antivirus.",
            ]),
            ("Open microphone settings", Fix::Windows("ms-settings:privacy-microphone", "")),
        ),
        // E_NOTFOUND
        (_, 0x8007_0490) => (
            if mic { "Windows can't find a microphone." } else { "Windows can't find anything to play sound on." }.into(),
            steps(&[
                "Plug the device in, or turn it on.",
                if mic {
                    "Or choose another one in Pirouette. Don't need it? Turn Microphone off there."
                } else {
                    "Or choose another one in Pirouette."
                },
            ]),
            choose,
        ),
        // AUDCLNT_E_DEVICE_INVALIDATED, _ENDPOINT_CREATE_FAILED, _RESOURCES_INVALIDATED
        (_, 0x8889_0004 | 0x8889_000F | 0x8889_0026) => (
            format!("Windows lost {device}. It's unplugged, turned off or stuck."),
            steps(&["Unplug it and plug it back in, or turn it off and on.", "Or choose another one in Pirouette."]),
            choose,
        ),
        // AUDCLNT_E_SERVICE_NOT_RUNNING
        (_, 0x8889_0010) => (
            "The part of Windows that handles sound isn't running.".into(),
            steps(&["Restart your PC.", "If it's back after that, open Services and set “Windows Audio” to Automatic."]),
            ("Open Services", Fix::Windows("services.msc", "")),
        ),
        _ => (
            format!("Windows can't open {device}."),
            steps(&[
                "Unplug it and plug it back in, or restart your PC.",
                "Or choose another one in Pirouette.",
                "Still broken? Copy the details and send them to whoever helps you.",
            ]),
            choose,
        ),
    };
    let title = format!("{} isn't being recorded", what(t.part));
    Help { title, why, steps, button, code: format!("0x{:08X}", t.code) }
}

/// One card's worth per problem; the same one on both devices is told once.
pub fn helps(troubles: &[AudioTrouble]) -> Vec<Help> {
    if let [a, b] = troubles
        && a.code == b.code
        && a.device == b.device
    {
        let title = "System audio and your microphone aren't being recorded".to_string();
        return vec![Help { title, ..help(a) }];
    }
    troubles.iter().map(help).collect()
}

/// For the pointer resting on the warning sign.
pub fn tip(troubles: &[AudioTrouble]) -> String {
    let titles: Vec<String> = helps(troubles).into_iter().map(|h| h.title + ".").collect();
    titles.join(" ") + " Click to see how to fix it."
}

/// Lines of the recorder's log that are about sound, the newest `most`.
fn sound_lines(log: &str, most: usize) -> String {
    let lines: Vec<&str> = log.lines().filter(|l| l.contains(" audio: ") || l.contains(" starting")).collect();
    lines[lines.len().saturating_sub(most)..].join("\n")
}

/// Everything someone needs to find out what's wrong, as text to paste.
pub fn details(troubles: &[AudioTrouble], version: &str) -> String {
    let log = std::fs::read(backend::config_dir().join("pirouette.log")).unwrap_or_default();
    let mut out = format!("Pirouette {version}: sound problem\n");
    for (t, h) in troubles.iter().zip(troubles.iter().map(help)) {
        out += &format!("- {} {} \"{}\" {}\n", h.title, h.code, t.device, h.why);
    }
    out + "\n" + &sound_lines(&String::from_utf8_lossy(&log), 60) + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(part: AudioPart, code: u32, device: &str) -> AudioTrouble {
        AudioTrouble { part, code, device: device.into() }
    }

    #[test]
    fn every_problem_says_what_to_do() {
        for part in [AudioPart::Output, AudioPart::Mic, AudioPart::Encoder] {
            for code in [0x8889000A, 0x80070005, 0x80070490, 0x88890004, 0x8889000F, 0x88890010, 0x88890026, 0x80004005] {
                for device in ["", "Headset (USB)"] {
                    let h = help(&t(part, code, device));
                    assert!((2..=3).contains(&h.steps.len()), "{h:?}");
                    assert!(h.steps.iter().chain([&h.title, &h.why]).all(|s| !s.is_empty()), "{h:?}");
                }
            }
        }
    }

    #[test]
    fn a_locked_device_leads_to_its_own_tab() {
        let h = help(&t(AudioPart::Mic, 0x8889000A, "Headset"));
        assert_eq!(h.button.1, RECORDING);
        assert!(h.why.contains("Headset"));
        assert_eq!(help(&t(AudioPart::Output, 0x8889000A, "")).button.1, PLAYBACK);
    }

    #[test]
    fn the_same_problem_is_told_once() {
        let gone = |part| t(part, 0x88890010, "");
        assert_eq!(helps(&[gone(AudioPart::Output), gone(AudioPart::Mic)]).len(), 1);
        assert_eq!(helps(&[gone(AudioPart::Output), t(AudioPart::Mic, 0x80070005, "")]).len(), 2);
        assert!(helps(&[]).is_empty());
    }

    #[test]
    fn details_keep_the_newest_sound_lines() {
        let log = "1 pirouette 1 starting\n2 video: x\n3 audio: a\n4 saved x\n5 audio: b\n";
        assert_eq!(sound_lines(log, 60), "1 pirouette 1 starting\n3 audio: a\n5 audio: b");
        assert_eq!(sound_lines(log, 1), "5 audio: b");
    }
}
