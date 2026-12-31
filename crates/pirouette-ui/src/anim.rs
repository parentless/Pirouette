//! Motion helpers: the Emil Kowalski curve and delayed enter animations.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{Animation, AnimationExt, IntoElement, Styled, Window};

static REDUCED: AtomicBool = AtomicBool::new(false);

/// Honour the OS "reduce motion" setting: enters keep their fade but lose movement.
pub fn set_reduced_motion(v: bool) {
    REDUCED.store(v, Ordering::Relaxed);
}

pub fn reduced_motion() -> bool {
    REDUCED.load(Ordering::Relaxed)
}

/// Solve a CSS-style cubic-bezier(x1, y1, x2, y2) at progress `t` (0..=1).
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t == 0.0 || t == 1.0 {
        return t;
    }
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;
    let sample_x = |s: f32| ((ax * s + bx) * s + cx) * s;
    let sample_dx = |s: f32| (3.0 * ax * s + 2.0 * bx) * s + cx;
    // Newton, then bisection fallback.
    let mut s = t;
    for _ in 0..8 {
        let err = sample_x(s) - t;
        if err.abs() < 1e-5 {
            return ((ay * s + by) * s + cy) * s;
        }
        let d = sample_dx(s);
        if d.abs() < 1e-6 {
            break;
        }
        s -= err / d;
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    s = t;
    for _ in 0..24 {
        let x = sample_x(s);
        if (x - t).abs() < 1e-5 {
            break;
        }
        if x < t {
            lo = s;
        } else {
            hi = s;
        }
        s = (lo + hi) * 0.5;
    }
    ((ay * s + by) * s + cy) * s
}

pub fn smooth_step(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// cubic-bezier(.23, 1, .32, 1): the strong ease-out used for every enter.
pub fn ease_out(t: f32) -> f32 {
    cubic_bezier(0.23, 1.0, 0.32, 1.0, t)
}

/// Progress of an enter that starts after `delay` and lasts `dur`, given the
/// overall animation progress `t` over `delay + dur`.
pub fn delayed(t: f32, delay: Duration, dur: Duration) -> f32 {
    let total = (delay + dur).as_secs_f32();
    let local = (t * total - delay.as_secs_f32()) / dur.as_secs_f32().max(1e-6);
    ease_out(local.clamp(0.0, 1.0))
}

/// A value easing toward a target. It can be retargeted at any moment and
/// carries on from where it is.
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    from: f32,
    to: f32,
    started: Instant,
    dur: Duration,
    ease: fn(f32) -> f32,
}

impl Tween {
    /// At rest on `v`.
    pub fn at(v: f32) -> Self {
        Self { from: v, to: v, started: Instant::now(), dur: Duration::ZERO, ease: ease_out }
    }

    /// At rest on `v`, and easing gently at both ends from then on: for changes
    /// that should be watched rather than felt as a snap.
    pub fn gentle(v: f32) -> Self {
        Self { ease: smooth_step, ..Self::at(v) }
    }

    /// At rest on `v`, and moving like a sheet that's pulled from then on: quick
    /// at first, with a long settle.
    pub fn sheet(v: f32) -> Self {
        Self { ease: |t| cubic_bezier(0.32, 0.72, 0.0, 1.0, t), ..Self::at(v) }
    }

    pub fn new(from: f32, to: f32, dur: Duration, now: Instant) -> Self {
        Self { from, to, started: now, dur, ease: ease_out }
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    fn progress(&self, now: Instant) -> f32 {
        if reduced_motion() || self.dur.is_zero() {
            return 1.0;
        }
        (now.saturating_duration_since(self.started).as_secs_f32() / self.dur.as_secs_f32()).min(1.0)
    }

    pub fn value(&self, now: Instant) -> f32 {
        let p = self.progress(now);
        if p >= 1.0 { self.to } else { self.from + (self.to - self.from) * (self.ease)(p) }
    }

    /// Head for `to` from the current value, taking `dur`.
    pub fn retarget(&mut self, now: Instant, to: f32, dur: Duration) {
        self.from = self.value(now);
        self.to = to;
        self.started = now;
        self.dur = dur;
    }

    pub fn done(&self, now: Instant) -> bool {
        self.from == self.to || self.progress(now) >= 1.0
    }
}

/// Fade + rise (px) with an optional delay. `id` must change for a replay.
pub fn enter<E>(
    el: E,
    id: impl Into<gpui::ElementId>,
    delay_ms: u64,
    dur_ms: u64,
    rise: f32,
) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    let rise = if reduced_motion() { 0.0 } else { rise };
    let delay = Duration::from_millis(if reduced_motion() { 0 } else { delay_ms });
    let dur = Duration::from_millis(dur_ms);
    el.with_animation(
        id,
        Animation::new(delay + dur),
        move |el, t| {
            let p = delayed(t, delay, dur);
            el.opacity(p).mt(gpui::px((1.0 - p) * rise))
        },
    )
}

/// Like `enter`, for what came at that moment. Without an element around it
/// that's gone afterwards: a button in there would forget that it's pressed,
/// and miss the click.
pub fn appear<E: Styled>(el: E, at: Option<Instant>, delay_ms: u64, dur_ms: u64, rise: f32, window: &Window) -> E {
    let delay = Duration::from_millis(if reduced_motion() { 0 } else { delay_ms });
    let dur = Duration::from_millis(dur_ms);
    let Some(gone) = at.map(|at| at.elapsed()).filter(|t| *t < delay + dur) else { return el };
    window.request_animation_frame();
    let p = delayed(gone.as_secs_f32() / (delay + dur).as_secs_f32(), delay, dur);
    let rise = if reduced_motion() { 0.0 } else { rise };
    el.opacity(p).mt(gpui::px((1.0 - p) * rise))
}

/// Fade-out (+ optional drop) used for fast exits.
pub fn exit<E>(
    el: E,
    id: impl Into<gpui::ElementId>,
    dur_ms: u64,
    drop_px: f32,
) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    let drop_px = if reduced_motion() { 0.0 } else { drop_px };
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(dur_ms)),
        move |el, t| {
            let p = 1.0 - ease_out(t);
            el.opacity(p).mt(gpui::px((1.0 - p) * drop_px))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_endpoints_and_monotonic() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        let mut prev = 0.0;
        for i in 1..=100 {
            let v = ease_out(i as f32 / 100.0);
            assert!(v >= prev - 1e-4, "not monotonic at {i}");
            prev = v;
        }
        // Strong ease-out: well past half-way at 20% of the time.
        assert!(ease_out(0.2) > 0.6);
    }

    #[test]
    fn tween_retargets_from_where_it_is() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut t = Tween::new(0.0, 10.0, ms(200), t0);
        assert_eq!(t.value(t0), 0.0);
        assert!(!t.done(t0 + ms(100)));
        let mid = t.value(t0 + ms(50));
        assert!(mid > 0.0 && mid < 10.0);
        // Turn back half way: no jump.
        t.retarget(t0 + ms(50), 0.0, ms(200));
        assert!((t.value(t0 + ms(50)) - mid).abs() < 1e-5);
        assert!(t.value(t0 + ms(100)) < mid);
        assert_eq!(t.value(t0 + ms(250)), 0.0);
        assert!(t.done(t0 + ms(250)));
        assert_eq!(t.target(), 0.0);
        assert!(Tween::at(3.0).done(t0));
        assert_eq!(Tween::at(3.0).value(t0), 3.0);
    }

    #[test]
    fn delay_holds_at_zero() {
        let d = Duration::from_millis(100);
        let u = Duration::from_millis(300);
        assert_eq!(delayed(0.1, d, u), 0.0);
        assert_eq!(delayed(1.0, d, u), 1.0);
        assert!(delayed(0.6, d, u) > 0.0);
    }
}
