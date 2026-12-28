//! Mixes, saves and measures the sound of a real clip with Windows' own AAC
//! decoder and encoder: 3 s with a click at 1.4 s ("Game"), a tone from 2 to
//! 2.5 s ("Microphone", 44.1 kHz mono), and both ("All audio").
#![cfg(windows)]

use std::io::Write;
use std::path::{Path, PathBuf};

use pirouette_core::mp4::{Movie, Sound, TrimRange};
use pirouette_core::sound::{Action, Levels};
use pirouette_media::{mix, peaks};

fn clip() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sounds.mp4")
}

/// Past the test harness, which hides what passing tests print.
fn say(text: &str) {
    let _ = writeln!(std::io::stderr(), "sound test: {text}");
}

/// The loudness of every millisecond.
fn measure(path: &Path, track: usize, secs: f64) -> Option<Vec<f32>> {
    match peaks(path, track, secs, (secs * 1000.0).round() as usize, &mut |_| true) {
        Ok(p) => Some(p),
        // REGDB_E_CLASSNOTREG: no media features (some servers).
        Err(e) if e.contains("80040154") => {
            say(&format!("SKIPPED, this Windows can't decode AAC: {e}"));
            None
        }
        Err(e) => panic!("{e}"),
    }
}

/// Where the click is, in ms: the loudest one, clearly louder than around it.
fn click(p: &[f32], from: usize, to: usize) -> usize {
    let at = (from..to).max_by(|a, b| p[*a].total_cmp(&p[*b])).unwrap();
    assert!(p[at] > 0.3, "no click: {}", p[at]);
    at
}

/// The quietest and the loudest 5 ms between two times: a tone is steady.
fn tone(p: &[f32], from: usize, to: usize) -> (f32, f32) {
    let loud = p[from..to].chunks(5).map(|c| c.iter().fold(0.0f32, |m, v| m.max(*v)));
    loud.fold((9.0, 0.0), |(lo, hi), v| (v.min(lo), v.max(hi)))
}

fn quiet(p: &[f32], from: usize, to: usize) {
    let (_, loudest) = tone(p, from, to);
    assert!(loudest < 0.02, "{loudest} between {from} and {to} ms");
}

#[test]
fn lanes_show_what_is_in_each_track() {
    let Some(game) = measure(&clip(), 1, 3.0) else { return };
    let mic = measure(&clip(), 2, 3.0).unwrap();
    let all = measure(&clip(), 0, 3.0).unwrap();
    let at = click(&game, 0, 3000);
    say(&format!("click at {at} ms, tone {:?}", tone(&mic, 2030, 2470)));
    assert!(at.abs_diff(1400) <= 1);
    quiet(&game, 1500, 2900);
    quiet(&mic, 100, 1900);
    quiet(&mic, 2600, 2900);
    let (lo, hi) = tone(&mic, 2030, 2470);
    assert!(lo > 0.36 && hi < 0.44, "{lo} to {hi}");
    assert!(click(&all, 0, 1900).abs_diff(1400) <= 1 && tone(&all, 2030, 2470).0 > 0.36);
}

#[test]
fn saved_sound_is_in_time_and_as_loud_as_chosen() {
    if measure(&clip(), 0, 3.0).is_none() {
        return;
    }
    let movie = Movie::open(&clip()).unwrap();
    let mut levels = Levels::new(&movie.probe().unwrap().audio_names);
    let names: Vec<_> = levels.lanes.iter().map(|l| l.name.clone()).collect();
    assert_eq!(names, ["Game", "Microphone"]);
    levels.lanes[1].percent = 50;
    let range = TrimRange { start: 1.2, end: 2.8 };
    let kept = movie.kept(range).unwrap();
    assert!((kept.start - 1.0).abs() < 0.001);
    let sounds: Vec<Sound> = levels
        .actions()
        .iter()
        .map(|a| match a {
            Action::Copy => Sound::Copy,
            Action::Drop => Sound::Drop,
            Action::Mix(gains) => Sound::New(mix(&clip(), gains, kept).unwrap()),
        })
        .collect();
    // For looking at with other tools.
    let dir = std::env::var_os("PIROUETTE_TEST_OUT").map_or_else(std::env::temp_dir, PathBuf::from);
    let out = dir.join("pirouette-sounds-saved.mp4");
    let saved = movie.trim_with(&out, range, &sounds).unwrap();
    assert!((saved.start - kept.start).abs() < 1e-6);
    let probe = Movie::open(&out).unwrap().probe().unwrap();
    assert_eq!(probe.audio_names, ["All audio", "Game", "Microphone"]);

    // The click and the tone where they were, less what was cut off.
    let ms = |t: f64| ((t - kept.start) * 1000.0) as usize;
    let length = kept.end - kept.start;
    for (track, clicks, tones) in [(0, true, true), (1, true, false), (2, false, true)] {
        let p = measure(&out, track, length).unwrap();
        if clicks {
            let at = click(&p, 0, p.len());
            say(&format!("track {track}: click at {at} ms, wanted {}", ms(1.4)));
            assert!(at.abs_diff(ms(1.4)) <= 1, "track {track}: click at {at}");
        } else {
            quiet(&p, 0, ms(1.9));
        }
        if tones {
            let (lo, hi) = tone(&p, ms(2.03), ms(2.47));
            say(&format!("track {track}: tone {lo} to {hi}"));
            assert!(lo > 0.17 && hi < 0.23, "track {track}: {lo} to {hi}");
        } else {
            quiet(&p, ms(1.5), p.len());
        }
    }
    if std::env::var_os("PIROUETTE_TEST_OUT").is_none() {
        let _ = std::fs::remove_file(out);
    }
}

#[test]
fn measuring_can_be_stopped() {
    let mut n = 0;
    let r = peaks(&clip(), 0, 3.0, 100, &mut |_| {
        n += 1;
        n < 3
    });
    assert!(r.is_err() || n == 3);
}
