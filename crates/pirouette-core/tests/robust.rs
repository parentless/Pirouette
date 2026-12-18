//! Malformed input must give errors, never panics or runaway allocations.
mod common;
use pirouette_core::mp4::{self, TrimRange};
use common::*;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn exercise(bytes: &[u8], name: &str) {
    let p = scratch(name);
    std::fs::write(&p, bytes).unwrap();
    let out = scratch(&format!("{name}.out"));
    let _ = mp4::probe(&p);
    let r = TrimRange { start: 0.5, end: 2.0 };
    let _ = mp4::estimate_size(&p, r);
    let _ = mp4::trim(&p, &out, r);
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(&p);
}

#[test]
fn empty_and_garbage() {
    assert!(mp4::probe(&scratch("does-not-exist.mp4")).is_err());
    for (i, bytes) in [&b""[..], b"x", b"\0\0\0\x08moov", b"\0\0\0\x01moov", b"\xff\xff\xff\xffmoovxxxxxxxx", b"\0\0\0\0free"].iter().enumerate() {
        let p = scratch(&format!("garbage{i}.mp4"));
        std::fs::write(&p, bytes).unwrap();
        assert!(mp4::probe(&p).is_err(), "case {i}");
        assert!(mp4::trim(&p, &scratch("g.out"), TrimRange { start: 0.0, end: 1.0 }).is_err());
    }
}

#[test]
fn truncated_files() {
    for f in ["two_audio.mp4", "bframes.mp4"] {
        let data = std::fs::read(fixture(f)).unwrap();
        let step = (data.len() / 40).max(1);
        for cut in (0..data.len()).step_by(step) {
            exercise(&data[..cut], "trunc.mp4");
        }
    }
}

#[test]
fn flipped_bytes() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for f in ["two_audio.mp4", "bframes.mp4", "faststart.mp4"] {
        let data = std::fs::read(fixture(f)).unwrap();
        // The tables are what matters: hit the moov region hard.
        let moov = data.windows(4).position(|w| w == b"moov").unwrap();
        for round in 0..150 {
            let mut d = data.clone();
            for _ in 0..1 + round % 4 {
                let at = if rng.next() % 4 != 0 { moov + (rng.next() as usize) % 2500 } else { rng.next() as usize % d.len() };
                if at < d.len() {
                    d[at] = rng.next() as u8;
                }
            }
            exercise(&d, "flip.mp4");
        }
    }
}
