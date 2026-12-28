mod common;
use pirouette_core::mp4::{self, TrimRange};
use common::*;

const FIXTURES: &[&str] = &["basic.mp4", "two_audio.mp4", "bframes.mp4", "faststart.mp4", "video_only.mp4", "hevc.mp4"];
const RANGES: &[(f64, f64)] = &[(0.5, 2.2), (1.0, 2.0), (1.7, 3.0), (0.0, 3.0), (2.5, 2.9), (0.0, 0.4), (1.2, 99.0)];

/// Trim, then verify with the library and (when installed) ffprobe/ffmpeg.
/// Returns the result for extra checks.
pub fn check_trim(input: &std::path::Path, tag: &str, req: TrimRange) -> mp4::TrimResult {
    let name = input.file_stem().unwrap().to_string_lossy().into_owned();
    let out = scratch(&format!("{name}-{tag}-{:.2}-{:.2}.mp4", req.start, req.end));
    let src = mp4::probe(input).unwrap();
    let frame = 1.0 / src.fps as f64;
    let res = mp4::trim(input, &out, req).unwrap();
    let ctx = format!("{name} {req:?} -> {res:?}");

    // Window: start snapped back to a keyframe at or before the request (within the gap), end at the next frame boundary.
    assert!(res.start <= req.start + 1e-6, "{ctx}");
    let gap = src.keyframes.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
    assert!(req.start < res.start + gap.max(1.0) + 1e-6, "{ctx}");
    assert!(src.keyframes.iter().any(|k| (k - res.start).abs() < 1e-4), "start must be a source keyframe: {ctx}");
    let want_end = req.end.min(src.duration_secs);
    assert!(res.end >= want_end - 1e-4 && res.end <= want_end + frame + 1e-4, "end off by more than a frame: {ctx}");

    // Library view of the output.
    let o = mp4::probe(&out).unwrap();
    assert_eq!(o.audio_tracks, src.audio_tracks, "{ctx}");
    assert_eq!((o.width, o.height, o.hevc), (src.width, src.height, src.hevc), "{ctx}");
    assert!((o.duration_secs - (res.end - res.start)).abs() <= frame + 1e-3, "{ctx}: out duration {}", o.duration_secs);
    assert_eq!(o.keyframes[0], 0.0, "{ctx}");
    assert_eq!(res.size, std::fs::metadata(&out).unwrap().len(), "{ctx}");
    assert_eq!(top_level_boxes(&out), ["ftyp", "moov", "mdat"], "{ctx}: must be faststart");

    // Estimate is the payload without the moov: close to, and below, the real size.
    let est = mp4::estimate_size(input, req).unwrap();
    assert!(est <= res.size && res.size - est < 40_000, "{ctx}: estimate {est} vs {}", res.size);

    if have_ffmpeg() {
        let inp = ffprobe(input);
        let p = ffprobe(&out);
        assert_eq!(p.of_type("video").len(), 1, "{ctx}");
        assert_eq!(p.of_type("audio").len(), inp.of_type("audio").len(), "{ctx}");
        let v = dur(p.of_type("video")[0]);
        let expect = res.end - res.start;
        assert!((v - expect).abs() <= frame + 1e-3, "{ctx}: ffprobe video duration {v}, expected {expect}");
        for a in p.of_type("audio") {
            assert!((dur(a) - v).abs() <= 0.040, "{ctx}: audio {} vs video {v}", dur(a));
        }
        let codec = |p: &Probed| p.of_type("video")[0]["codec_name"].clone();
        assert_eq!(codec(&p), codec(&inp), "{ctx}");
        for a in p.of_type("audio") {
            assert_eq!(a["codec_name"], "aac");
        }
        let fmt = dur_f(&p.format);
        assert!((fmt - v).abs() <= 0.060, "{ctx}: format duration {fmt}");
        let err = decode_errors(&out);
        assert!(err.is_empty(), "{ctx}: ffmpeg decode errors: {err}");
        let frames = decoded_frames(&out);
        let want = ((res.end - res.start) * src.fps as f64).round() as u64;
        assert_eq!(frames, want, "{ctx}: decoded frame count");
    }
    let _ = std::fs::remove_file(&out);
    res
}

fn dur_f(m: &std::collections::HashMap<String, String>) -> f64 {
    m.get("duration").and_then(|d| d.parse().ok()).unwrap_or(f64::NAN)
}

#[test]
fn fixtures_probe_as_expected() {
    let b = mp4::probe(&fixture("basic.mp4")).unwrap();
    assert!((b.duration_secs - 3.0).abs() < 0.05, "{b:?}");
    assert_eq!((b.width, b.height, b.audio_tracks), (320, 180, 1));
    assert!((b.fps - 30.0).abs() < 0.01);
    assert_eq!(b.keyframes.len(), 3);
    for (k, want) in b.keyframes.iter().zip([0.0, 1.0, 2.0]) {
        assert!((k - want).abs() < 1e-4, "{:?}", b.keyframes);
    }
    assert_eq!(mp4::probe(&fixture("two_audio.mp4")).unwrap().audio_tracks, 2);
    assert_eq!(mp4::probe(&fixture("video_only.mp4")).unwrap().audio_tracks, 0);
    assert_eq!(mp4::probe(&fixture("faststart.mp4")).unwrap().keyframes.len(), 3);
    let bf = mp4::probe(&fixture("bframes.mp4")).unwrap();
    assert_eq!(bf.keyframes.len(), 3);
    assert!((bf.duration_secs - 3.0).abs() < 0.05, "{bf:?}");
    let h = mp4::probe(&fixture("hevc.mp4")).unwrap();
    assert!(h.hevc && !b.hevc);
    assert_eq!((h.width, h.height, h.audio_tracks, h.keyframes.len()), (320, 180, 1, 3));
    if have_ffmpeg() {
        let p = ffprobe(&fixture("basic.mp4"));
        assert!((dur(p.of_type("video")[0]) - b.duration_secs).abs() < 0.04);
    }
}

#[test]
fn snap_start_picks_previous_keyframe() {
    let k = [0.0, 1.0, 2.0];
    assert_eq!(mp4::snap_start(&k, 0.0), 0.0);
    assert_eq!(mp4::snap_start(&k, 0.99), 0.0);
    assert_eq!(mp4::snap_start(&k, 1.0), 1.0);
    assert_eq!(mp4::snap_start(&k, 1.5), 1.0);
    assert_eq!(mp4::snap_start(&k, 99.0), 2.0);
    assert_eq!(mp4::snap_start(&k, -5.0), 0.0);
    assert_eq!(mp4::snap_start(&[], 3.0), 3.0);
}

#[test]
fn fixtures_fixture_matrix() {
    let have = have_ffmpeg();
    println!("external ffmpeg checks: {}", if have { "ON" } else { "OFF" });
    for f in FIXTURES {
        for &(s, e) in RANGES {
            let r = check_trim(&fixture(f), "m", TrimRange { start: s, end: e });
            if s == 1.0 {
                assert!((r.start - 1.0).abs() < 1e-4);
            }
        }
    }
}

#[test]
fn trim_of_a_trim_still_works() {
    let first = scratch("again-1.mp4");
    mp4::trim(&fixture("two_audio.mp4"), &first, TrimRange { start: 0.4, end: 3.0 }).unwrap();
    let second = scratch("again-2.mp4");
    let p = mp4::probe(&first).unwrap();
    let r = mp4::trim(&first, &second, TrimRange { start: 0.5, end: 1.5 }).unwrap();
    assert!(r.end - r.start <= 2.0 && r.end <= p.duration_secs + 1e-6);
    if have_ffmpeg() {
        assert_eq!(decode_errors(&second), "");
    }
}

#[test]
fn bad_ranges_are_errors() {
    let out = scratch("bad.mp4");
    for (s, e) in [(2.0, 1.0), (1.0, 1.0), (f64::NAN, 2.0), (0.0, f64::INFINITY * 0.0), (50.0, 60.0)] {
        assert!(mp4::trim(&fixture("basic.mp4"), &out, TrimRange { start: s, end: e }).is_err(), "{s} {e}");
        assert!(mp4::estimate_size(&fixture("basic.mp4"), TrimRange { start: s, end: e }).is_err());
    }
    assert!(!out.exists(), "failed trims leave no file");
    assert!(mp4::trim(&fixture("basic.mp4"), &fixture("basic.mp4"), TrimRange { start: 0.0, end: 1.0 }).is_err());
}

#[test]
fn estimate_grows_with_range() {
    let f = fixture("two_audio.mp4");
    let a = mp4::estimate_size(&f, TrimRange { start: 0.0, end: 1.0 }).unwrap();
    let b = mp4::estimate_size(&f, TrimRange { start: 0.0, end: 3.0 }).unwrap();
    assert!(a > 0 && b > a * 2);
}
