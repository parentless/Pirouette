//! Shared test helpers: fixtures, ffmpeg/ffprobe wrappers (skipped when the
//! tools aren't installed).
#![allow(dead_code)]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

pub fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pirouette-core-tests-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

pub fn have_ffmpeg() -> bool {
    let ok = |t: &str| Command::new(t).arg("-version").output().is_ok_and(|o| o.status.success());
    let have = ok("ffmpeg") && ok("ffprobe");
    if !have {
        eprintln!("SKIPPED external checks: ffmpeg/ffprobe not installed");
    }
    have
}

#[derive(Debug, Default)]
pub struct Probed {
    pub streams: Vec<HashMap<String, String>>,
    pub format: HashMap<String, String>,
}

impl Probed {
    pub fn of_type(&self, t: &str) -> Vec<&HashMap<String, String>> {
        self.streams.iter().filter(|s| s.get("codec_type").map(String::as_str) == Some(t)).collect()
    }
}

pub fn dur(s: &HashMap<String, String>) -> f64 {
    s.get("duration").and_then(|d| d.parse().ok()).unwrap_or(f64::NAN)
}

/// `ffprobe -show_streams -show_format`, parsed from its flat key=value output.
pub fn ffprobe(path: &Path) -> Probed {
    let out = Command::new("ffprobe").args(["-v", "error", "-show_streams", "-show_format"]).arg(path).output().unwrap();
    assert!(out.status.success(), "ffprobe failed: {}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stderr.is_empty(), "ffprobe complained: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut p = Probed::default();
    let mut cur: Option<HashMap<String, String>> = None;
    let mut in_format = false;
    for line in text.lines() {
        match line {
            "[STREAM]" => cur = Some(HashMap::new()),
            "[/STREAM]" => p.streams.push(cur.take().unwrap()),
            "[FORMAT]" => in_format = true,
            "[/FORMAT]" => in_format = false,
            _ => {
                if let Some((k, v)) = line.split_once('=') {
                    if let Some(c) = cur.as_mut() {
                        c.insert(k.into(), v.into());
                    } else if in_format {
                        p.format.insert(k.into(), v.into());
                    }
                }
            }
        }
    }
    p
}

/// Full decode of every stream; any message on stderr is a failure.
pub fn decode_errors(path: &Path) -> String {
    let out = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path).args(["-f", "null", "-"]).output().unwrap();
    let mut e = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        e.push_str("(ffmpeg exited with failure)");
    }
    e
}

/// Number of decoded video frames.
pub fn decoded_frames(path: &Path) -> u64 {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=nb_read_frames", "-of", "default=nw=1:nk=1"])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0)
}

/// Top-level box types in file order.
pub fn top_level_boxes(path: &Path) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).unwrap();
    let len = f.metadata().unwrap().len();
    let (mut pos, mut out) = (0u64, Vec::new());
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos)).unwrap();
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).unwrap();
        let mut size = u32::from_be_bytes(h[0..4].try_into().unwrap()) as u64;
        if size == 1 {
            f.read_exact(&mut h[8..16]).unwrap();
            size = u64::from_be_bytes(h[8..16].try_into().unwrap());
        } else if size == 0 {
            size = len - pos;
        }
        out.push(String::from_utf8_lossy(&h[4..8]).into_owned());
        pos += size.max(8);
    }
    out
}
