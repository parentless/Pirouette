//! Puts a microphone that's only on one side in both ears. An audio interface
//! or a virtual mixer often gives Windows one microphone as the left half of a
//! stereo pair, and recorded as it is, the voice would only be in one ear.
//! A microphone with sound on both sides stays as it is.

/// Quieter than this (-48 dB) isn't somebody talking: only noise, which says
/// nothing about where the voice is.
const TALKING: f32 = 0.004;
/// A side this much quieter than the other (-26 dB) has nothing on it.
const EMPTY: f32 = 0.05;
/// And this much (-20 dB) is enough to be a side of its own again.
const ALIVE: f32 = 0.1;
/// Samples it takes to move the voice over: 20 ms, too smooth to click.
const MOVE: f32 = 960.0;
/// How much of a level is forgotten per sample: most of it in a second.
const FORGET: f32 = 1.4 / 48_000.0;

#[derive(Default)]
pub struct Sides {
    /// How loud left and right were lately.
    level: [f32; 2],
    /// The only side with a voice, 0 or 1.
    only: Option<usize>,
    /// How far each side has been replaced by the other, 0 to 1.
    moved: [f32; 2],
}

impl Sides {
    /// Listen to the next stretch of interleaved stereo, before `place`.
    /// Returns whether the voice turned out to be on one side only.
    pub fn listen(&mut self, samples: &[f32]) -> bool {
        let mut peak = [0f32; 2];
        for s in samples.as_chunks::<2>().0 {
            peak = [peak[0].max(s[0].abs()), peak[1].max(s[1].abs())];
        }
        let keep = (1.0 - FORGET * (samples.len() / 2) as f32).max(0.0);
        for (level, peak) in self.level.iter_mut().zip(peak) {
            *level = (*level * keep).max(peak);
        }
        if peak[0].max(peak[1]) < TALKING {
            return false;
        }
        let loud = (self.level[1] > self.level[0]) as usize;
        let (most, least) = (self.level[loud], self.level[1 - loud]);
        let before = self.only;
        if least < most * EMPTY {
            self.only = Some(loud);
        } else if least > most * ALIVE {
            self.only = None;
        }
        before.is_none() && self.only.is_some()
    }

    /// Where the next sample goes.
    pub fn place(&mut self, [l, r]: [f32; 2]) -> [f32; 2] {
        for (side, moved) in self.moved.iter_mut().enumerate() {
            let step = if self.only == Some(1 - side) { 1.0 / MOVE } else { -1.0 / MOVE };
            *moved = (*moved + step).clamp(0.0, 1.0);
        }
        [l + (r - l) * self.moved[0], r + (l - r) * self.moved[1]]
    }

    /// "left" or "right", if the voice is only there.
    pub fn only(&self) -> Option<&'static str> {
        self.only.map(|side| ["left", "right"][side])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 ms at these levels, a square wave, through `s`. Returns the last sample.
    fn play(s: &mut Sides, l: f32, r: f32, times: usize) -> [f32; 2] {
        let mut out = [0.0; 2];
        for _ in 0..times {
            let samples: Vec<f32> = (0..480).flat_map(|i| if i % 100 < 50 { [-l, -r] } else { [l, r] }).collect();
            s.listen(&samples);
            for p in samples.as_chunks::<2>().0 {
                out = s.place(*p);
            }
        }
        out
    }

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4
    }

    #[test]
    fn a_voice_on_one_side_goes_to_both() {
        for (l, r, both) in [(0.3, 0.0, 0.3), (0.0, 0.3, 0.3), (0.3, 0.001, 0.3)] {
            let mut s = Sides::default();
            let out = play(&mut s, l, r, 3).map(f32::abs);
            assert!(close(out, [both; 2]), "{l} {r}: {out:?}");
            assert_eq!(s.only(), Some(if l > r { "left" } else { "right" }));
            // And stays there through a pause.
            play(&mut s, 0.0005, 0.0005, 500);
            assert!(s.only().is_some());
        }
    }

    #[test]
    fn both_sides_stay_as_they_are() {
        let mut s = Sides::default();
        for (l, r) in [(0.3, 0.3), (0.3, 0.05), (0.05, 0.3)] {
            assert!(close(play(&mut s, l, r, 20).map(f32::abs), [l, r]));
            assert_eq!(s.only(), None);
        }
    }

    #[test]
    fn noise_decides_nothing() {
        let mut s = Sides::default();
        assert!(close(play(&mut s, 0.003, 0.0, 50).map(f32::abs), [0.003, 0.0]));
        assert_eq!(s.only(), None);
    }

    #[test]
    fn a_bump_or_a_second_voice_is_followed() {
        let mut s = Sides::default();
        // Plugging it in is heard on both sides, the voice only on the left.
        play(&mut s, 0.8, 0.8, 5);
        assert_eq!(s.only(), None);
        play(&mut s, 0.3, 0.0, 500);
        assert_eq!(s.only(), Some("left"));
        // Someone joins on the other input.
        assert!(close(play(&mut s, 0.3, 0.2, 5).map(f32::abs), [0.3, 0.2]));
        assert_eq!(s.only(), None);
    }

    #[test]
    fn it_moves_without_a_click() {
        let mut s = Sides::default();
        s.listen(&[0.5, 0.0]);
        let mut last = 0.0;
        for _ in 0..2000 {
            let [l, r] = s.place([0.5, 0.0]);
            assert_eq!(l, 0.5);
            assert!((0.0..0.001).contains(&(r - last)), "{last} {r}");
            last = r;
        }
        assert_eq!(last, 0.5);
    }
}
