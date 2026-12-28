//! Plays a real clip through Windows' own decoder: 3 s of 640x360 at 60 fps,
//! red and green above blue and white. The decoder pads 360 rows to 368, so
//! this also checks that the padding is left out.
#![cfg(windows)]

use std::io::Write;
use std::path::Path;

use pirouette_media::{Bgra, Preview, Rgba, can_play_hevc, thumbnail};

/// The same in HEVC. Windows only plays it with an extension.
fn hevc_clip() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/quarters-hevc.mp4")
}

fn clip() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/quarters.mp4")
}

/// Past the test harness, which hides what passing tests print.
fn say(text: &str) {
    let _ = writeln!(std::io::stderr(), "playback test: {text}");
}

/// The preview, or None on a Windows without media features (some servers).
fn open(max_width: u32) -> Option<Preview> {
    match Preview::open(&clip(), max_width) {
        Ok(p) => Some(p),
        // MF_E_TOPO_CODEC_NOT_FOUND, MF_E_UNSUPPORTED_BYTESTREAM_TYPE
        Err(e) if e.contains("C00D5212") || e.contains("C00D36C4") => {
            say(&format!("SKIPPED, this Windows can't decode H.264: {e}"));
            None
        }
        Err(e) => panic!("{e}"),
    }
}

/// The same check for the editor's pictures.
fn check_view(img: &Bgra) {
    let mut pixels = img.pixels.clone();
    pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
    check(&Rgba { width: img.width, height: img.height, pixels });
}

fn check(img: &Rgba) {
    let (w, h) = (img.width as usize, img.height as usize);
    assert_eq!(img.pixels.len(), w * h * 4);
    let wanted = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
    // The middle of each quarter, and the outer corners, where padding or a
    // wrong row length would show.
    let inset = 3;
    let spots = [
        [(w / 4, h / 4), (inset, inset)],
        [(3 * w / 4, h / 4), (w - 1 - inset, inset)],
        [(w / 4, 3 * h / 4), (inset, h - 1)],
        [(3 * w / 4, 3 * h / 4), (w - 1 - inset, h - 1)],
    ];
    for (spots, want) in spots.iter().zip(wanted) {
        for &(x, y) in spots {
            let px = &img.pixels[(y * w + x) * 4..][..4];
            assert_eq!(px[3], 255);
            for (got, want) in px.iter().zip(want) {
                assert!(got.abs_diff(want) < 14, "at {x},{y} of {w}x{h}: {px:?}, not {want:?}");
            }
        }
    }
}

#[test]
fn plays_to_the_end() {
    for (max_width, card) in [(320, false), (640, false), (320, true), (640, true)] {
        let Some(mut p) = open(max_width) else { return };
        if card {
            // Test machines rarely have one; then it does without.
            p = Preview::open_on_card(&clip(), max_width).unwrap();
            say(&format!("on the graphics card: {:?}", p.how()));
        }
        assert!((p.duration_secs() - 3.0).abs() < 0.05);
        let first = p.frame_at(0.5).unwrap();
        assert_eq!((first.width, first.height), (max_width, max_width * 9 / 16));
        check_view(&first);
        let (mut last, mut frames, mut pictures) = (0.5, 0, 0);
        // As the editor does: a picture for every other frame.
        while let Some((t, img)) = p.next_frame(|_| frames % 2 == 0).unwrap() {
            assert!(t > last - 0.001 && t - last < 0.05, "from {last} to {t}");
            assert_eq!(img.is_some(), frames % 2 == 0);
            if let Some(img) = img {
                check_view(&img);
                pictures += 1;
            }
            last = t;
            frames += 1;
        }
        say(&format!("{frames} frames, {pictures} pictures at {max_width} px, up to {last:.2} s"));
        assert!((148..=151).contains(&frames), "{frames} frames");
        assert!(last > 2.95);
        // And back again, as when looping.
        check_view(&p.frame_at(1.25).unwrap());
        assert!(p.next_frame(|_| true).unwrap().is_some());
    }
}

#[test]
fn makes_a_thumbnail() {
    if open(320).is_some() {
        check(&thumbnail(&clip(), 320).unwrap());
    }
}

#[test]
fn plays_hevc_or_says_what_is_missing() {
    if open(320).is_none() {
        return;
    }
    let preview = Preview::open(&hevc_clip(), 320);
    if !can_play_hevc() {
        let why = preview.err().expect("the clip opened, but the check said it wouldn't");
        assert!(why.contains("HEVC Video Extensions"), "{why}");
        say(&format!("no HEVC here: {why}"));
        return;
    }
    let mut p = preview.unwrap();
    say("this Windows plays HEVC");
    check_view(&p.frame_at(0.5).unwrap());
    let mut frames = 0;
    while p.next_frame(|_| false).unwrap().is_some() {
        frames += 1;
    }
    assert!((148..=151).contains(&frames), "{frames} frames");
    check(&thumbnail(&hevc_clip(), 320).unwrap());
}
