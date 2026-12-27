//! When to show which frame while the editor plays a clip. Times are seconds,
//! passed in, so slow machines can be simulated in tests.

/// Playback shows at most this many pictures a second: plenty for judging a
/// trim, and half the work for the window on 60 fps clips.
const PREVIEW_FPS: f64 = 30.0;
/// Up to this far behind, the frames in between are just rushed through.
/// Further behind, the clock waits for the decoder: playing a little slowly
/// beats a picture that stands still.
const MAX_LATE: f64 = 0.12;

pub struct PlayClock {
    /// Clip time 0 on the wall clock.
    zero: f64,
    last_shown: f64,
    /// Times the clock had to wait.
    pub slips: u64,
}

impl PlayClock {
    /// The frame at `t` was shown at `now`.
    pub fn start(now: f64, t: f64) -> Self {
        Self { zero: now - t, last_shown: t, slips: 0 }
    }

    /// The frame at `t` was decoded at `now`: is it worth showing?
    pub fn wants(&mut self, now: f64, t: f64) -> bool {
        let late = now - (self.zero + t);
        if late > MAX_LATE {
            self.zero += late;
            self.slips += 1;
        }
        // A bit under the frame time, as clips' times are rounded.
        let show = t - self.last_shown >= 1.0 / (PREVIEW_FPS + 1.0);
        if show {
            self.last_shown = t;
        }
        show
    }

    /// How long until the frame at `t` is due.
    pub fn wait(&self, now: f64, t: f64) -> f64 {
        (self.zero + t - now).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Play `secs` of a `fps` clip with a decoder that needs `decode` seconds
    /// a frame and `convert` more for a shown one. Returns when each picture
    /// was shown: (wall, clip time).
    fn play(secs: f64, fps: f64, decode: impl Fn(u32) -> f64, convert: f64) -> Vec<(f64, f64)> {
        let mut now = 100.0;
        let mut clock = PlayClock::start(now, 5.0);
        let mut shown = vec![(now, 5.0)];
        for i in 1..(secs * fps) as u32 {
            let t = 5.0 + i as f64 / fps;
            now += decode(i);
            if clock.wants(now, t) {
                now += convert;
                now += clock.wait(now, t);
                shown.push((now, t));
            }
        }
        shown
    }

    fn widest_gap(shown: &[(f64, f64)]) -> f64 {
        shown.windows(2).map(|w| w[1].0 - w[0].0).fold(0.0, f64::max)
    }

    /// Wall time taken for each second of clip.
    fn slowdown(shown: &[(f64, f64)]) -> f64 {
        let (first, last) = (shown[0], shown[shown.len() - 1]);
        (last.0 - first.0) / (last.1 - first.1)
    }

    #[test]
    fn plays_in_real_time_at_30_pictures_a_second() {
        for fps in [60.0, 120.0] {
            let shown = play(20.0, fps, |_| 0.004, 0.004);
            assert!((595..=601).contains(&shown.len()), "{}", shown.len());
            assert!((slowdown(&shown) - 1.0).abs() < 0.001);
            assert!(widest_gap(&shown) < 0.04);
        }
        // Slower clips show every frame.
        assert_eq!(play(20.0, 24.0, |_| 0.004, 0.004).len(), 480);
    }

    #[test]
    fn a_decoder_slower_than_the_clip_never_stops_the_picture() {
        // The bug this replaces: 60 fps, a hair over 1/60 s a frame. Once it
        // was 120 ms behind, which took seconds, no frame was shown again.
        for decode in [0.0175, 0.020, 0.040, 0.100] {
            let shown = play(30.0, 60.0, |_| decode, 0.0);
            assert!(shown.len() > 880, "{decode}: {} pictures", shown.len());
            assert!(widest_gap(&shown) < MAX_LATE + 3.0 * decode, "{decode}: {}", widest_gap(&shown));
            // Only as slow as the decoder is.
            assert!(slowdown(&shown) < decode * 60.0 + 0.02, "{decode}: {}", slowdown(&shown));
        }
    }

    #[test]
    fn carries_on_after_a_hitch() {
        let shown = play(10.0, 60.0, |i| if i == 200 { 1.5 } else { 0.004 }, 0.004);
        assert!(shown.len() > 295);
        assert!(widest_gap(&shown) < 1.6);
        // At normal speed again afterwards.
        let after: Vec<_> = shown.iter().copied().filter(|s| s.1 > 9.0).collect();
        assert!((slowdown(&after) - 1.0).abs() < 0.01);
    }

    #[test]
    fn a_small_delay_is_caught_up() {
        let shown = play(10.0, 60.0, |i| if i == 200 { 0.1 } else { 0.004 }, 0.004);
        let last = shown[shown.len() - 1];
        assert!((last.0 - 100.0 - (last.1 - 5.0)).abs() < 0.001);
    }

    /// The rules before this module, to show the test above catches the bug.
    #[test]
    fn the_old_rules_froze() {
        let (mut now, mut last_sent, mut last_wall) = (0.0f64, 0.0f64, 0.0f64);
        for i in 1..1800 {
            let t = i as f64 / 60.0;
            now += 0.0177;
            if t > now {
                now = t;
            } else if now - t > 0.120 {
                continue;
            }
            if t - last_sent >= 1.0 / 31.0 {
                (last_sent, last_wall) = (t, now);
            }
        }
        assert!((1.0..3.0).contains(&last_wall), "froze after {last_wall} s");
    }
}
