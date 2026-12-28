//! Compresses real clips with Windows' own decoder and encoder, then reads the
//! results back. Both clips are red and green above blue and white. Their rows
//! aren't a multiple of 16, so the decoder pads them and says so only with the
//! first frame, as it does for everything people record.
#![cfg(windows)]

use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use pirouette_core::mp4::{Probe, probe};
use pirouette_media::{CompressJob, Compressed, Preview, can_play_hevc, compress};

/// 3 s of 640x360 at 60 fps, silent.
const SMALL: &str = "quarters.mp4";
/// The same in HEVC.
const HEVC: &str = "quarters-hevc.mp4";
/// 3 s of 1920x1080 at 120 fps, with sound.
const LARGE: &str = "quarters-1080p120.mp4";

/// Past the test harness, which hides what passing tests print.
fn say(text: &str) {
    let _ = writeln!(std::io::stderr(), "compress test: {text}");
}

fn job(clip: &str, name: &str, (start, end): (f64, f64), video_bps: u32) -> CompressJob {
    CompressJob {
        input: Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(clip),
        // Set to keep the files, for looking at with other tools.
        output: std::env::var_os("PIROUETTE_TEST_OUT").map_or_else(std::env::temp_dir, PathBuf::from).join(format!("pirouette-{}-{name}.mp4", std::process::id())),
        start,
        end,
        video_bps,
        audio_bps: 96_000,
    }
}

/// None on a Windows without media features (some servers).
fn run(job: &CompressJob) -> Option<Probe> {
    let last = Cell::new(0.0f32);
    let progress = |p: f32| {
        assert!(p >= last.get() && p <= 1.0, "from {} to {p}", last.get());
        last.set(p);
    };
    match compress(job, &progress, &AtomicBool::new(false)) {
        Ok(Compressed { size, how }) => {
            assert_eq!(last.get(), 1.0);
            let p = probe(&job.output).unwrap();
            assert_eq!(p.file_size, size);
            say(&format!("{:?} -> {}x{} at {:.1} fps, {:.2} s, {size} bytes, {how}", job.output.file_name().unwrap(), p.width, p.height, p.fps, p.duration_secs));
            Some(p)
        }
        // MF_E_TOPO_CODEC_NOT_FOUND, MF_E_UNSUPPORTED_BYTESTREAM_TYPE
        Err(e) if e.contains("C00D5212") || e.contains("C00D36C4") => {
            say(&format!("SKIPPED, this Windows can't decode or encode H.264: {e}"));
            None
        }
        Err(e) => panic!("{e}"),
    }
}

/// The middle and the outer corner of each quarter still have their colour, at
/// the start, in the middle and at the end. Padding would show in the corners.
fn check_picture(path: &PathBuf, p: &Probe) {
    let mut preview = Preview::open(path, 0).unwrap();
    for at in [0.0, p.duration_secs / 2.0, p.duration_secs] {
        let img = preview.frame_at(at).unwrap();
        assert_eq!((img.width, img.height), (p.width, p.height));
        let (w, h) = (img.width as usize, img.height as usize);
        // Red, green, blue and white, as BGR.
        let wanted = [[0u8, 0, 255], [0, 255, 0], [255, 0, 0], [255, 255, 255]];
        for (i, want) in wanted.into_iter().enumerate() {
            let (right, below) = (i % 2, i / 2);
            for (x, y) in [
                (w / 4 + right * w / 2, h / 4 + below * h / 2),
                (if right == 1 { w - 4 } else { 3 }, if below == 1 { h - 1 } else { 0 }),
            ] {
                let px = &img.pixels[(y * w + x) * 4..][..3];
                // Loose: it's the third generation, and only the layout matters.
                assert!(px.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 40), "at {x},{y} of {w}x{h}, {at:.2} s: {px:?}, not {want:?}");
            }
        }
    }
    if std::env::var_os("PIROUETTE_TEST_OUT").is_none() {
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn keeps_the_size_when_the_bitrate_allows() {
    let job = job(SMALL, "small", (0.5, 2.5), 2_000_000);
    let Some(p) = run(&job) else { return };
    assert_eq!((p.width, p.height), (640, 360));
    assert!((p.duration_secs - 2.0).abs() < 0.1, "{} s", p.duration_secs);
    assert!((p.fps - 60.0).abs() < 2.0, "{} fps", p.fps);
    check_picture(&job.output, &p);
}

#[test]
fn full_hd_with_sound() {
    let job = job(LARGE, "large", (0.0, 3.0), 10_000_000);
    let Some(p) = run(&job) else { return };
    assert_eq!((p.width, p.height, p.audio_tracks), (1920, 1080, 1));
    assert!((p.duration_secs - 3.0).abs() < 0.1, "{} s", p.duration_secs);
    assert!((p.fps - 120.0).abs() < 4.0, "{} fps", p.fps);
    check_picture(&job.output, &p);
}

#[test]
fn shrinks_the_picture_for_low_bitrates() {
    let job = job(LARGE, "shrunk", (0.0, 3.0), 1_000_000);
    let Some(p) = run(&job) else { return };
    assert_eq!((p.width, p.height, p.audio_tracks), (960, 540, 1));
    assert!((p.duration_secs - 3.0).abs() < 0.1, "{} s", p.duration_secs);
    assert!((p.fps - 60.0).abs() < 2.0, "{} fps", p.fps);
    check_picture(&job.output, &p);
}

#[test]
fn cancelling_leaves_no_file() {
    let job = job(LARGE, "cancelled", (0.0, 3.0), 10_000_000);
    let cancel = AtomicBool::new(false);
    match compress(&job, &|_| cancel.store(true, Ordering::Relaxed), &cancel) {
        Err(e) if e.contains("C00D5212") || e.contains("C00D36C4") => return,
        result => assert_eq!(result.unwrap_err(), "cancelled"),
    }
    assert!(!job.output.exists());
}

#[test]
fn hevc_becomes_h264() {
    let job = job(HEVC, "hevc", (0.0, 3.0), 2_000_000);
    if !can_play_hevc() {
        return say("SKIPPED, this Windows can't decode HEVC");
    }
    let Some(p) = run(&job) else { return };
    assert!(!p.hevc);
    assert_eq!((p.width, p.height), (640, 360));
    check_picture(&job.output, &p);
}
