//! The capture loop's decisions, kept free of Windows so they can be tested
//! anywhere. Times are passed in, in 100ns units.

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
