//! When to show which frame while the editor plays a clip. Times are seconds,
//! passed in, so any monitor and any slow machine can be simulated in tests.

/// Frames closer together than this are skipped: up to 95 fps every frame is
/// shown, above that every second or third.
const MIN_GAP: f64 = 1.0 / 95.0;
/// The same once the machine turned out too slow for that.
const COARSE_GAP: f64 = 1.0 / 31.0;
/// Further behind than this, the clock waits for the decoder: playing a little
/// slowly beats a picture that stands still.
const MAX_LATE: f64 = 0.12;

/// How far apart frames have to be to be shown. `best`: all that a monitor with
/// this time between refreshes can show, and a good few more, as frames and
/// refreshes hardly ever line up.
pub fn gap(coarse: bool, best: bool, refresh: f64) -> f64 {
    match (coarse, best) {
        (true, _) => COARSE_GAP,
        (_, true) => refresh * 0.45,
        _ => MIN_GAP,
    }
}

/// Decides which decoded frames are worth turning into pictures.
pub struct Gate {
    last: f64,
}

impl Gate {
    /// The frame at `t` was used.
    pub fn after(t: f64) -> Self {
        Self { last: t }
    }

    pub fn wants(&mut self, t: f64, gap: f64) -> bool {
        let wanted = t - self.last >= gap;
        if wanted {
            self.last = t;
        }
        wanted
    }
}

/// Maps clip time to the wall clock. Asked once per monitor refresh.
pub struct PlayClock {
    /// Clip time 0 on the wall clock.
    zero: f64,
    /// Time between refreshes, measured.
    refresh: f64,
    ticked: f64,
}

impl PlayClock {
    /// The frame at `t` is shown at `now`.
    pub fn start(now: f64, t: f64) -> Self {
        Self { zero: now - t, refresh: 1.0 / 60.0, ticked: now }
    }

    /// Time between refreshes. A guess for the first second.
    pub fn refresh(&self) -> f64 {
        self.refresh
    }

    /// Call at every refresh.
    pub fn tick(&mut self, now: f64) {
        let error = now - self.ticked - self.refresh;
        self.ticked = now;
        // Small steps, so a missed refresh hardly counts.
        self.refresh = (self.refresh + error.clamp(-0.002, 0.002) * 0.1).clamp(0.003, 0.05);
    }

    /// The clip time that belongs on screen at `now`.
    pub fn at(&self, now: f64) -> f64 {
        now - self.zero
    }

    /// Whether this refresh is the nearest one to the frame at `t`, or past it.
    pub fn due(&self, now: f64, t: f64) -> bool {
        self.zero + t <= now + self.refresh / 2.0
    }

    /// The frame at `t` was shown at `now`. True if the clock had to wait.
    pub fn shown(&mut self, now: f64, t: f64) -> bool {
        let late = now - (self.zero + t);
        if late > MAX_LATE {
            self.zero += late;
            return true;
        }
        // Lean towards the refresh it landed on. A 60 fps clip on a 60 Hz
        // screen would otherwise drift until its frames fall right between two
        // refreshes, where the slightest jitter doubles one and drops another.
        if late.abs() <= self.refresh / 2.0 {
            self.zero += late * 0.05;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Play `secs` of a `fps` clip on a `hz` monitor whose refreshes reach us
    /// up to 2 ms late. The decoder needs `decode` seconds a frame and works 8
    /// frames ahead. Returns (refresh number, wall time, clip time) for every
    /// picture shown.
    fn play(secs: f64, fps: f64, hz: f64, decode: impl Fn(u64) -> f64) -> Vec<(u64, f64, f64)> {
        let mut seed = 1u64;
        let mut jitter = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 * 0.002
        };
        let (mut queue, mut made, mut free_at) = (VecDeque::new(), 0u64, 0.0f64);
        let total = (secs * fps) as u64;
        let mut clock: Option<PlayClock> = None;
        let mut shown = vec![];
        for n in 0.. {
            let now = n as f64 / hz + jitter();
            while made < total && queue.len() < 8 && free_at + decode(made) <= now {
                free_at += decode(made);
                queue.push_back(made as f64 / fps);
                made += 1;
            }
            if queue.len() == 8 || made == total {
                free_at = free_at.max(now);
            }
            if clock.is_none() && queue.len() >= 3 {
                clock = Some(PlayClock::start(now, queue[0]));
            }
            if let Some(clock) = clock.as_mut() {
                clock.tick(now);
                let mut next = None;
                while queue.front().is_some_and(|t| clock.due(now, *t)) {
                    next = queue.pop_front();
                }
                if let Some(t) = next {
                    clock.shown(now, t);
                    shown.push((n, now, t));
                }
            }
            if (made == total && queue.is_empty()) || now > 20.0 * secs {
                return shown;
            }
        }
        unreachable!()
    }

    /// Refreshes each picture stayed up for, without the first second.
    fn holds(shown: &[(u64, f64, f64)]) -> Vec<u64> {
        shown.windows(2).filter(|w| w[0].2 > 1.0).map(|w| w[1].0 - w[0].0).collect()
    }

    /// Wall time taken for each second of clip.
    fn slowdown(shown: &[(u64, f64, f64)]) -> f64 {
        let (first, last) = (shown[0], shown[shown.len() - 1]);
        (last.1 - first.1) / (last.2 - first.2)
    }

    #[test]
    fn every_frame_gets_the_same_time_on_a_matching_monitor() {
        // Including monitors that aren't quite 60 Hz, over a minute.
        for (fps, hz, hold) in
            [(60.0, 60.0, 1), (60.0, 59.94, 1), (60.0, 60.06, 1), (30.0, 60.0, 2), (60.0, 120.0, 2), (60.0, 240.0, 4)]
        {
            let shown = play(60.0, fps, hz, |_| 0.004);
            assert_eq!(shown.len() as f64, 60.0 * fps, "{fps} fps at {hz} Hz");
            assert!(holds(&shown).iter().all(|h| *h == hold), "{fps} fps at {hz} Hz");
            assert!((slowdown(&shown) - 1.0).abs() < 0.002);
        }
    }

    #[test]
    fn frames_are_spread_evenly_on_other_monitors() {
        // 144 Hz: 2 or 3 refreshes each. 165 Hz: 2 or 3, 75 Hz: 1 or 2.
        for (hz, fewest) in [(144.0, 2), (165.0, 2), (75.0, 1)] {
            let shown = play(30.0, 60.0, hz, |_| 0.004);
            assert_eq!(shown.len(), 1800);
            // On fast monitors the 2 ms of jitter may move one now and then.
            let odd = holds(&shown).iter().filter(|h| !(fewest..=fewest + 1).contains(*h)).count();
            assert!(odd < 10, "{hz} Hz: {odd}");
            assert!((slowdown(&shown) - 1.0).abs() < 0.002, "{hz} Hz: {}", slowdown(&shown));
        }
        // 50 Hz can't show 60: one in six is left out, at normal speed
        // (within half a percent, from leaning on the refreshes).
        let shown = play(30.0, 60.0, 50.0, |_| 0.004);
        assert!((1490..=1510).contains(&shown.len()), "{}", shown.len());
        assert!((slowdown(&shown) - 1.0).abs() < 0.01);
    }

    #[test]
    fn a_decoder_slower_than_the_clip_never_stops_the_picture() {
        // The bug in v0.0.3: once 120 ms behind, no frame was shown again.
        for decode in [0.0175, 0.020, 0.040, 0.100] {
            let shown = play(30.0, 60.0, 60.0, |_| decode);
            assert!(shown.len() > 1700, "{decode}: {} pictures", shown.len());
            let widest = shown.windows(2).map(|w| w[1].1 - w[0].1).fold(0.0, f64::max);
            assert!(widest < 2.0 * decode + 0.02, "{decode}: {widest}");
            // Only as slow as the decoder is.
            assert!(slowdown(&shown) < decode * 60.0 + 0.02, "{decode}: {}", slowdown(&shown));
        }
    }

    #[test]
    fn a_short_hitch_goes_unnoticed_and_a_long_one_is_survived() {
        let shown = play(10.0, 60.0, 60.0, |i| if i == 200 { 0.08 } else { 0.004 });
        assert!(holds(&shown).iter().all(|h| *h == 1));
        let shown = play(10.0, 60.0, 60.0, |i| if i == 200 { 1.5 } else { 0.004 });
        let after: Vec<_> = shown.iter().copied().filter(|s| s.2 > 5.0).collect();
        assert!((slowdown(&after) - 1.0).abs() < 0.01);
        assert!(holds(&after).iter().all(|h| *h == 1));
    }

    #[test]
    fn the_gate_keeps_an_even_rhythm() {
        let count = |fps: u32, gap: f64| {
            let mut gate = Gate::after(0.0);
            (1..=fps * 10).filter(|i| gate.wants(*i as f64 / fps as f64, gap)).count() as u32 / 10
        };
        let used = |fps, coarse| count(fps, gap(coarse, false, 1.0 / 60.0));
        for (fps, wanted) in [(24, 24), (30, 30), (60, 60), (90, 90), (120, 60), (144, 72), (240, 80)] {
            assert_eq!(used(fps, false), wanted, "{fps} fps");
        }
        assert_eq!((used(60, true), used(30, true), used(120, true)), (30, 30, 30));
        // At its best every frame counts, up to what the monitor can show.
        for hz in [60, 100, 144, 165, 240] {
            for fps in [24, 30, 60, 90, 120, 144, 165, 240, 360] {
                let shown = count(fps, gap(false, true, 1.0 / hz as f64));
                assert!(shown == fps || shown > hz, "{shown} of {fps} fps at {hz} Hz");
                assert!(shown <= hz * 9 / 4, "{shown} of {fps} fps at {hz} Hz");
            }
        }
        // Before the monitor is known, all of them.
        assert_eq!(count(360, gap(false, true, 0.0)), 360);
    }
}
