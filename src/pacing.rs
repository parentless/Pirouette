//! The capture loop's decisions, kept free of Windows so they can be tested
//! anywhere. Times are passed in, in 100ns units.

use crate::prelude::*;

use core::cell::Cell;

use crate::clock::SECOND;

/// Normal mode keeps the full frame rate for this long after the last change.
const IDLE_AFTER: i64 = SECOND;
/// After that (and always in Low-impact mode) an unchanged picture is only
/// sent this often, so the clip, the buffer length and keyframes keep moving.
const IDLE_REPEAT: i64 = SECOND / 10;
/// Tick times are rounded, so "100 ms later" may be a hair short.
const SLACK: i64 = SECOND / 1000;
/// Ask the encoder for a keyframe when none has come out for this long. It
/// normally sends one a second, but it counts frames, not time.
const KEYFRAME_OVERDUE: i64 = SECOND * 3 / 2;
/// Ticks watched without holding, to see how often the desktop updates.
const HOLD_SAMPLE: u32 = 30;
/// Holding only pays off with at least this many desktop updates per tick.
const HOLD_MIN_UPDATES: u64 = 3;
/// How long to leave it alone after deciding not to hold.
const HOLD_RETRY: i64 = 10 * SECOND;
/// While holding, this many of the last `HOLD_WINDOW` ticks may miss a frame.
const HOLD_MISSES: u32 = HOLD_WINDOW / 20;
const HOLD_WINDOW: u32 = 120;
/// How long to keep trying to reattach to a screen before starting over.
const REATTACH_LIMIT: i64 = 10 * SECOND;
/// The same once the list of screens is out of date. Not at once: a game
/// switching resolution can look like that too, and it sorts itself out.
const OUTDATED_LIMIT: i64 = 2 * SECOND;

/// What a tick should hand the encoder.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// The picture changed: convert it, then encode.
    Convert,
    /// Encode the last converted picture again.
    Repeat,
    /// Nothing.
    Skip,
}

pub struct Pacer {
    low_impact: bool,
    /// The picture differs from the last converted one.
    changed: bool,
    changed_at: i64,
    /// When a tick last had a frame for the encoder.
    frame_at: i64,
}

impl Pacer {
    pub fn new(low_impact: bool) -> Self {
        // Nothing is converted yet, so the first picture counts as a change.
        Self { low_impact, changed: true, changed_at: 0, frame_at: 0 }
    }

    /// There's a new desktop image, or the cursor on it looks different.
    pub fn change(&mut self) {
        self.changed = true;
    }

    /// The current picture still has to be converted.
    pub fn needs_convert(&self) -> bool {
        self.changed
    }

    /// It was. Until then the change isn't forgotten, even if the frame that
    /// carried it never reached the encoder.
    pub fn converted(&mut self) {
        self.changed = false;
    }

    pub fn step(&mut self, now: i64) -> Step {
        let step = if self.changed {
            self.changed_at = now;
            Step::Convert
        } else if (!self.low_impact && now - self.changed_at < IDLE_AFTER) || now - self.frame_at >= IDLE_REPEAT - SLACK
        {
            Step::Repeat
        } else {
            Step::Skip
        };
        if step != Step::Skip {
            self.frame_at = now;
        }
        step
    }
}

/// When the last keyframe came out, and when one was last asked for.
pub struct Keyframes {
    out: Cell<i64>,
    asked: Cell<i64>,
}

impl Keyframes {
    pub fn new(start: i64) -> Self {
        Self { out: Cell::new(start), asked: Cell::new(start) }
    }

    pub fn came_out(&self, pts: i64) {
        self.out.set(pts);
    }

    /// Whether to ask for a keyframe before submitting the frame at `pts`.
    pub fn overdue(&self, pts: i64) -> bool {
        let overdue = pts - self.out.get().max(self.asked.get()) > KEYFRAME_OVERDUE;
        if overdue {
            self.asked.set(pts);
        }
        overdue
    }
}

enum Hold {
    Measuring { ticks: u32, updates: u64 },
    Off { until: i64 },
    On { lead: i64, missed: u128 },
}

/// Whether to keep the captured frame until shortly before the next tick.
/// While we own it Windows doesn't copy desktop updates into it, which saves
/// full-screen copies when a game draws much faster than we record. Releasing
/// late could cost the next frame, so only hold when there's plenty to save.
pub struct HoldPolicy {
    interval: i64,
    state: Hold,
}

impl HoldPolicy {
    /// Start over, as for every new duplication.
    pub fn new(interval: i64) -> Self {
        Self { interval, state: Hold::Measuring { ticks: 0, updates: 0 } }
    }

    /// Call once per tick with whether the acquire brought a new desktop image
    /// and the `AccumulatedFrames` it reported. Returns how long before the
    /// next tick to release the frame, or None to release it right away.
    pub fn tick(&mut self, now: i64, new_frame: bool, accumulated: u32) -> Option<i64> {
        let off = Hold::Off { until: now + HOLD_RETRY };
        match &mut self.state {
            Hold::Measuring { ticks, updates } => {
                *ticks += 1;
                if new_frame {
                    *updates += accumulated as u64;
                }
                if *ticks == HOLD_SAMPLE {
                    let (samples, updates) = (*ticks as u64, *updates);
                    self.state = off;
                    if updates >= HOLD_MIN_UPDATES * samples {
                        // Two updates' worth of slack, and a little more.
                        let lead = 2 * self.interval * samples as i64 / updates as i64 + SECOND / 1000;
                        if lead <= self.interval * 3 / 4 {
                            self.state = Hold::On { lead, missed: 0 };
                        }
                    }
                }
            }
            Hold::Off { until } => {
                if now >= *until {
                    self.state = Hold::Measuring { ticks: 0, updates: 0 };
                }
            }
            Hold::On { missed, .. } => {
                *missed = (*missed << 1 | !new_frame as u128) & ((1 << HOLD_WINDOW) - 1);
                if missed.count_ones() > HOLD_MISSES {
                    self.state = off;
                }
            }
        }
        match self.state {
            Hold::On { lead, .. } => Some(lead),
            _ => None,
        }
    }
}

/// Decides when a screen that won't come back needs a fresh start: it was
/// unplugged or changed, and the old output is dead.
#[derive(Default)]
pub struct Reattach {
    failing_since: Option<i64>,
}

impl Reattach {
    /// An attempt failed. `outdated`: the list of screens has changed.
    /// `access_denied`: the lock screen, a UAC prompt or a game going
    /// fullscreen, which will pass.
    pub fn failed(&mut self, now: i64, outdated: bool, access_denied: bool) -> bool {
        if access_denied && !outdated {
            self.failing_since = None;
            return false;
        }
        let since = *self.failing_since.get_or_insert(now);
        now - since >= if outdated && !access_denied { OUTDATED_LIMIT } else { REATTACH_LIMIT }
    }
}

/// Counts for `capture_stats = true`, logged and reset every few seconds.
#[derive(Default)]
pub struct Stats {
    pub ticks: u64,
    converts: u64,
    repeats: u64,
    skips: u64,
    pub dropped: u64,
    /// Desktop updates (`AccumulatedFrames`).
    updates: u64,
    max_updates: u32,
    /// Ticks that woke more than 2 ms late.
    pub late: u64,
    /// Ticks whose frame had to wait for the encoder.
    pub waited: u64,
    /// Ticks that kept the captured frame.
    pub held: u64,
    submits: u64,
    submit_total: i64,
    submit_max: i64,
}

impl Stats {
    pub fn acquired(&mut self, accumulated: u32) {
        self.updates += accumulated as u64;
        self.max_updates = self.max_updates.max(accumulated);
    }

    pub fn step(&mut self, step: Step) {
        match step {
            Step::Convert => self.converts += 1,
            Step::Repeat => self.repeats += 1,
            Step::Skip => self.skips += 1,
        }
    }

    /// A frame went to the encoder `delay` after its tick.
    pub fn submitted(&mut self, delay: i64) {
        self.submits += 1;
        self.submit_total += delay;
        self.submit_max = self.submit_max.max(delay);
    }

    /// One log line. `cpu`: processor time the whole process used meanwhile.
    /// Integer math, like the rest of the app's formatting.
    pub fn line(&self, cpu: i64) -> String {
        let ticks = self.ticks.max(1);
        let updates = self.updates * 10 / ticks;
        format!(
            "{} ticks: {} new pictures, {} repeats, {} skips, {} dropped; desktop updates per tick avg {}.{} max {}; \
             {} woke late, {} waited for the encoder; tick to submit avg {} us, max {} us; held {}%; cpu {} ms",
            self.ticks,
            self.converts,
            self.repeats,
            self.skips,
            self.dropped,
            updates / 10,
            updates % 10,
            self.max_updates,
            self.late,
            self.waited,
            self.submit_total / self.submits.max(1) as i64 / 10,
            self.submit_max / 10,
            self.held * 100 / ticks,
            cpu / 10_000,
        )
    }
}

/// Whether a pointer update changes the picture. `before` and `after` are where
/// the cursor is drawn, or None when it isn't.
pub fn cursor_changed(before: Option<(i32, i32)>, after: Option<(i32, i32)>, new_shape: bool) -> bool {
    before != after || (new_shape && after.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tick times at 60 fps.
    fn at(tick: i64) -> i64 {
        SECOND + tick * SECOND / 60
    }

    /// Run `ticks` ticks, converting whenever asked to.
    fn run(p: &mut Pacer, ticks: core::ops::Range<i64>, changes: impl Fn(i64) -> bool) -> Vec<(i64, Step)> {
        ticks
            .map(|t| {
                if changes(t) {
                    p.change();
                }
                let step = p.step(at(t));
                if step == Step::Convert {
                    p.converted();
                }
                (t, step)
            })
            .collect()
    }

    fn count(steps: &[(i64, Step)], wanted: Step) -> usize {
        steps.iter().filter(|(_, s)| *s == wanted).count()
    }

    #[test]
    fn a_static_screen_slows_down_after_a_second() {
        let mut p = Pacer::new(false);
        let steps = run(&mut p, 0..300, |_| false);
        assert_eq!(steps[0].1, Step::Convert);
        assert_eq!(count(&steps, Step::Convert), 1);
        // Full rate for the first second, then every sixth tick.
        assert!(steps[1..60].iter().all(|(_, s)| *s == Step::Repeat));
        let sent: Vec<i64> = steps[60..].iter().filter(|(_, s)| *s == Step::Repeat).map(|(t, _)| *t).collect();
        assert_eq!(sent.len(), 40);
        assert!(sent.windows(2).all(|w| w[1] - w[0] == 6), "{sent:?}");
    }

    #[test]
    fn a_change_after_idling_goes_out_on_that_tick() {
        for low_impact in [false, true] {
            let mut p = Pacer::new(low_impact);
            let steps = run(&mut p, 0..200, |t| t == 123);
            assert_eq!(steps[123].1, Step::Convert);
            assert_eq!(count(&steps, Step::Convert), 2);
        }
    }

    #[test]
    fn low_impact_only_encodes_the_frames_a_game_draws() {
        let mut p = Pacer::new(true);
        // 40 fps game, 60 fps recording: two ticks in three see a new picture.
        let steps = run(&mut p, 0..600, |t| t % 3 != 2);
        assert_eq!(count(&steps, Step::Convert), 400);
        assert_eq!(count(&steps, Step::Repeat), 0);
        assert_eq!(count(&steps, Step::Skip), 200);
    }

    #[test]
    fn a_change_that_was_not_converted_is_not_forgotten() {
        for low_impact in [false, true] {
            let mut p = Pacer::new(low_impact);
            run(&mut p, 0..200, |_| false);
            p.change();
            // The encoder is busy: nothing gets converted.
            assert_eq!(p.step(at(200)), Step::Convert);
            assert_eq!(p.step(at(201)), Step::Convert);
            assert!(p.needs_convert());
            p.converted();
            assert!(!p.needs_convert());
        }
    }

    const INTERVAL: i64 = SECOND / 60;

    /// Feed `n` ticks that each saw `updates` desktop updates (0 = no frame).
    fn hold(h: &mut HoldPolicy, from: i64, n: i64, updates: u32) -> Option<i64> {
        (from..from + n).map(|t| h.tick(at(t), updates > 0, updates)).last().unwrap()
    }

    #[test]
    fn holds_only_after_seeing_enough_updates() {
        let mut h = HoldPolicy::new(INTERVAL);
        assert_eq!(hold(&mut h, 0, 29, 4), None);
        // 240 fps into 60: two updates of slack is half a tick, plus 1 ms.
        assert_eq!(hold(&mut h, 29, 1, 4), Some(INTERVAL / 2 + SECOND / 1000));
        // A 120 fps game has too little to save.
        let mut h = HoldPolicy::new(INTERVAL);
        assert_eq!(hold(&mut h, 0, 500, 2), None);
    }

    #[test]
    fn does_not_hold_when_the_release_would_be_too_early() {
        // 3 updates a tick at 144 fps: the lead is over 3/4 of the interval.
        let mut h = HoldPolicy::new(SECOND / 144);
        assert_eq!(hold(&mut h, 0, 100, 3), None);
    }

    #[test]
    fn measures_again_ten_seconds_later() {
        let mut h = HoldPolicy::new(INTERVAL);
        assert_eq!(hold(&mut h, 0, 30, 1), None);
        // Fast updates now, but it isn't looking yet.
        assert_eq!(hold(&mut h, 30, 599, 5), None);
        assert!(hold(&mut h, 629, 32, 5).is_some());
    }

    #[test]
    fn stops_holding_when_frames_go_missing() {
        let mut h = HoldPolicy::new(INTERVAL);
        assert!(hold(&mut h, 0, 30, 4).is_some());
        // 5% of the last 120 ticks may come up empty, but no more.
        assert!(hold(&mut h, 30, 6, 0).is_some());
        assert!(hold(&mut h, 36, 120, 4).is_some());
        assert!(hold(&mut h, 156, 6, 0).is_some());
        assert_eq!(hold(&mut h, 162, 1, 0), None);
        assert_eq!(hold(&mut h, 163, 500, 4), None);
        assert!(hold(&mut h, 663, 140, 4).is_some());
    }

    #[test]
    fn starts_over_only_when_the_screen_is_really_gone() {
        let mut r = Reattach::default();
        assert!(!r.failed(0, false, false));
        assert!(!r.failed(REATTACH_LIMIT - 1, false, false));
        assert!(r.failed(REATTACH_LIMIT, false, false));
        // A lock screen can stay for hours; the clock starts afterwards.
        let mut r = Reattach::default();
        assert!(!r.failed(0, false, false));
        assert!(!r.failed(100 * SECOND, false, true));
        assert!(!r.failed(200 * SECOND, false, false));
        assert!(r.failed(211 * SECOND, false, false));
        // The list of screens changed: don't wait as long.
        let mut r = Reattach::default();
        assert!(!r.failed(0, true, false));
        assert!(r.failed(OUTDATED_LIMIT, true, false));
    }

    #[test]
    fn a_game_switching_resolution_does_not_start_over() {
        // A second of failures, whatever Windows says about them meanwhile.
        for access_denied in [false, true] {
            let mut r = Reattach::default();
            for attempt in 0..5 {
                assert!(!r.failed(attempt * SECOND / 4, true, access_denied));
            }
        }
        // Denied for good on a dead screen: still gets out in the end.
        let mut r = Reattach::default();
        assert!(!r.failed(0, true, true));
        assert!(r.failed(REATTACH_LIMIT, true, true));
    }

    #[test]
    fn formats_a_stats_line() {
        let mut s = Stats::default();
        for step in [Step::Convert, Step::Repeat, Step::Skip, Step::Skip] {
            s.ticks += 1;
            s.step(step);
        }
        s.acquired(5);
        s.held = 1;
        s.submitted(1200);
        s.submitted(4000);
        assert_eq!(
            s.line(123_456),
            "4 ticks: 1 new pictures, 1 repeats, 2 skips, 0 dropped; desktop updates per tick avg 1.2 max 5; \
             0 woke late, 0 waited for the encoder; tick to submit avg 260 us, max 400 us; held 25%; cpu 12 ms"
        );
        // Nothing counted: no division by zero.
        assert!(Stats::default().line(0).starts_with("0 ticks"));
    }

    #[test]
    fn only_a_visible_cursor_difference_is_a_change() {
        let here = Some((10, 10));
        // Moved, appeared, vanished, new shape.
        assert!(cursor_changed(here, Some((11, 10)), false));
        assert!(cursor_changed(None, here, false));
        assert!(cursor_changed(here, None, false));
        assert!(cursor_changed(here, here, true));
        // Stayed put, or hidden all along (however much it moved or changed).
        assert!(!cursor_changed(here, here, false));
        assert!(!cursor_changed(None, None, true));
    }

    #[test]
    fn a_cursor_change_alone_is_encoded() {
        let mut p = Pacer::new(true);
        run(&mut p, 0..100, |_| false);
        if cursor_changed(Some((0, 0)), Some((5, 0)), false) {
            p.change();
        }
        assert_eq!(p.step(at(100)), Step::Convert);
    }

    #[test]
    fn keyframes_stay_regular_at_the_idle_rate() {
        let mut p = Pacer::new(false);
        let keys = Keyframes::new(at(0));
        // An encoder that counts 60 frames to a GOP, as at 60 fps.
        let mut in_gop = 0;
        let mut out = vec![];
        for t in 0..1200 {
            let step = p.step(at(t));
            if step == Step::Skip {
                continue;
            }
            p.converted();
            if keys.overdue(at(t)) || in_gop == 60 || out.is_empty() {
                in_gop = 0;
                keys.came_out(at(t));
                out.push(at(t));
            }
            in_gop += 1;
        }
        // Without asking, idle keyframes would be 6 s apart.
        let widest = out.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        assert!(widest <= KEYFRAME_OVERDUE + IDLE_REPEAT, "{widest}");
    }

    #[test]
    fn a_keyframe_is_asked_for_once_until_it_is_overdue_again() {
        let keys = Keyframes::new(0);
        assert!(!keys.overdue(KEYFRAME_OVERDUE));
        assert!(keys.overdue(KEYFRAME_OVERDUE + 1));
        assert!(!keys.overdue(KEYFRAME_OVERDUE + 2));
        assert!(keys.overdue(2 * KEYFRAME_OVERDUE + 2));
    }
}
