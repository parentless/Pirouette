//! Picking a part of a frozen screen: drag over it or click a window, then move
//! and resize the box until it fits. Everything here is in the picture's own
//! pixels, and there's no Windows in it.

use crate::picture::Area;
use crate::prelude::*;

/// The smallest box, in pixels.
pub const MIN: i32 = 16;

/// The handles, by the sides they move: -1 is left or top, 1 right or bottom.
pub const HANDLES: [(i32, i32); 8] = [(0, -1), (0, 1), (-1, 0), (1, 0), (-1, -1), (1, -1), (-1, 1), (1, 1)];

/// What a screenshot is of. Goes into its file name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Screen,
    Window,
    Part,
}

/// What's under the pointer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Spot {
    Handle(i32, i32),
    Inside,
    Outside,
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    from: (i32, i32),
    spot: Spot,
    /// The box as it was when the drag began.
    before: Option<(Area, Kind)>,
    moved: bool,
}

#[derive(Debug)]
pub struct Selection {
    size: (i32, i32),
    /// The windows on the screen, the front one first.
    windows: Vec<Area>,
    /// Keep the box for adjusting, rather than take it as soon as it's there.
    adjust: bool,
    chosen: Option<(Area, Kind)>,
    /// The box stays. Otherwise it only shows the window under the pointer.
    held: bool,
    drag: Option<Drag>,
}

impl Selection {
    pub fn new(size: (i32, i32), windows: Vec<Area>, adjust: bool) -> Self {
        Self { size, windows, adjust, chosen: None, held: false, drag: None }
    }

    pub fn area(&self) -> Option<Area> {
        self.chosen.map(|c| c.0)
    }

    /// What to save.
    pub fn result(&self) -> Option<(Area, Kind)> {
        self.chosen
    }

    /// The box is there to be moved, resized or saved.
    pub fn is_held(&self) -> bool {
        self.held
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some_and(|d| d.moved)
    }

    pub fn has_windows(&self) -> bool {
        !self.windows.is_empty()
    }

    /// What pressing here would grab. Handles can be missed by `reach`.
    pub fn spot(&self, p: (i32, i32), reach: i32) -> Spot {
        if let Some(d) = self.drag.filter(|d| d.moved) {
            return d.spot;
        }
        let Some(area) = self.area().filter(|_| self.held) else { return Spot::Outside };
        let near = |(dx, dy): &(i32, i32)| {
            let (x, y) = handle_at(area, (*dx, *dy));
            (p.0 - x).abs() <= reach && (p.1 - y).abs() <= reach
        };
        // Corners win over sides, as they're last. On a small box where they'd
        // cover everything, the middle still moves it.
        let middle = Area::new(
            area.left + area.width() / 3,
            area.top + area.height() / 3,
            area.right - area.width() / 3,
            area.bottom - area.height() / 3,
        );
        match HANDLES.iter().rev().find(|h| near(h)) {
            Some(_) if middle.contains(p) => Spot::Inside,
            Some(&(dx, dy)) => Spot::Handle(dx, dy),
            None if area.contains(p) => Spot::Inside,
            None => Spot::Outside,
        }
    }

    pub fn press(&mut self, p: (i32, i32), reach: i32) {
        self.drag = Some(Drag { from: p, spot: self.spot(p, reach), before: self.chosen, moved: false });
    }

    /// The pointer went to `p`. A press only becomes a drag `threshold` pixels
    /// away, so a click with a shaky hand is still a click.
    pub fn pointer(&mut self, p: (i32, i32), threshold: i32) {
        let p = self.on_screen(p);
        let Some(drag) = self.drag.as_mut() else {
            if !self.held {
                self.chosen = self.window_at(p).map(|w| (w, Kind::Window));
            }
            return;
        };
        let (dx, dy) = (p.0 - drag.from.0, p.1 - drag.from.1);
        let far = dx.abs().max(dy.abs()) >= if drag.spot == Spot::Outside { threshold.max(1) } else { 1 };
        if !drag.moved && !far {
            return;
        }
        drag.moved = true;
        let drag = *drag;
        let area = match (drag.spot, drag.before) {
            (Spot::Inside, Some((a, _))) => self.moved(a, dx, dy),
            (Spot::Handle(sx, sy), Some((a, _))) => self.resized(a, (sx, sy), (dx, dy)),
            _ => {
                self.held = false;
                let from = self.on_screen(drag.from);
                Area::new(from.0.min(p.0), from.1.min(p.1), from.0.max(p.0), from.1.max(p.1))
            }
        };
        self.chosen = Some((area, Kind::Part));
    }

    /// The button came up. Whether to save right away.
    pub fn release(&mut self, p: (i32, i32)) -> bool {
        let Some(drag) = self.drag.take() else { return false };
        if drag.spot != Spot::Outside {
            return false;
        }
        if drag.moved {
            if self.area().is_none_or(|a| a.width() < MIN || a.height() < MIN) {
                (self.chosen, self.held) = (None, false);
                return false;
            }
        } else {
            match self.window_at(self.on_screen(p)) {
                Some(w) => self.chosen = Some((w, Kind::Window)),
                // Next to everything: a box that's there stays.
                None => return false,
            }
        }
        self.held = true;
        !self.adjust
    }

    /// The pointer is somewhere it can't point at a window, like on a button.
    pub fn leave(&mut self) {
        if !self.held && self.drag.is_none() {
            self.chosen = None;
        }
    }

    /// The whole screen. Whether to save right away.
    pub fn choose_all(&mut self) -> bool {
        self.chosen = Some((Area::new(0, 0, self.size.0, self.size.1), Kind::Screen));
        (self.held, self.drag) = (true, None);
        !self.adjust
    }

    /// An arrow key: move the box a pixel, or with Shift its bottom right corner.
    pub fn nudge(&mut self, dx: i32, dy: i32, resize: bool) {
        let Some((a, _)) = self.chosen.filter(|_| self.held && self.drag.is_none()) else { return };
        let area = if resize { self.resized(a, (1, 1), (dx, dy)) } else { self.moved(a, dx, dy) };
        if area != a {
            self.chosen = Some((area, Kind::Part));
        }
    }

    fn on_screen(&self, (x, y): (i32, i32)) -> (i32, i32) {
        (x.clamp(0, self.size.0), y.clamp(0, self.size.1))
    }

    fn window_at(&self, p: (i32, i32)) -> Option<Area> {
        self.windows.iter().copied().find(|w| w.contains(p))
    }

    fn moved(&self, a: Area, dx: i32, dy: i32) -> Area {
        let inside = |d: i32, low: i32, high: i32| d.clamp(low.min(0), high.max(0));
        a.moved(inside(dx, -a.left, self.size.0 - a.right), inside(dy, -a.top, self.size.1 - a.bottom))
    }

    fn resized(&self, mut a: Area, (sx, sy): (i32, i32), (dx, dy): (i32, i32)) -> Area {
        // A side stops at the edge of the screen and just before the other side.
        let low = |v: i32, other: i32| v.clamp(0, (other - MIN).max(0));
        let high = |v: i32, other: i32, size: i32| v.clamp((other + MIN).min(size), size);
        match sx {
            -1 => a.left = low(a.left + dx, a.right),
            1 => a.right = high(a.right + dx, a.left, self.size.0),
            _ => {}
        }
        match sy {
            -1 => a.top = low(a.top + dy, a.bottom),
            1 => a.bottom = high(a.bottom + dy, a.top, self.size.1),
            _ => {}
        }
        a
    }
}

/// The middle of a handle.
pub fn handle_at(a: Area, (dx, dy): (i32, i32)) -> (i32, i32) {
    let side = |d: i32, low: i32, high: i32| match d {
        -1 => low,
        1 => high,
        _ => (low + high) / 2,
    };
    (side(dx, a.left, a.right), side(dy, a.top, a.bottom))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRONT: Area = Area::new(100, 100, 300, 250);
    const BEHIND: Area = Area::new(50, 50, 500, 400);
    const REACH: i32 = 8;

    fn new(adjust: bool) -> Selection {
        Selection::new((1000, 600), vec![FRONT, BEHIND], adjust)
    }

    fn drag(s: &mut Selection, from: (i32, i32), to: (i32, i32)) -> bool {
        s.press(from, REACH);
        s.pointer(to, 4);
        s.release(to)
    }

    #[test]
    fn hovering_shows_the_front_window_and_a_click_keeps_it() {
        let mut s = new(true);
        s.pointer((150, 150), 4);
        assert_eq!((s.area(), s.is_held()), (Some(FRONT), false));
        s.pointer((60, 60), 4);
        assert_eq!(s.area(), Some(BEHIND));
        s.pointer((900, 500), 4);
        assert_eq!(s.area(), None);
        // A shaky click is still one.
        assert!(!drag(&mut s, (150, 150), (152, 151)));
        assert_eq!(s.result(), Some((FRONT, Kind::Window)));
        assert!(s.is_held());
        // It no longer follows the pointer, and a stray click doesn't lose it.
        s.pointer((60, 60), 4);
        drag(&mut s, (900, 500), (900, 500));
        assert_eq!(s.area(), Some(FRONT));
        // A click on another window takes that one.
        drag(&mut s, (60, 60), (60, 60));
        assert_eq!(s.area(), Some(BEHIND));
    }

    #[test]
    fn dragging_draws_a_box_in_any_direction() {
        let mut s = new(true);
        assert!(!drag(&mut s, (700, 500), (600, 420)));
        assert_eq!(s.result(), Some((Area::new(600, 420, 700, 500), Kind::Part)));
        // Out of the box starts a new one; beyond the screen it stops at the edge.
        drag(&mut s, (800, 100), (2000, -50));
        assert_eq!(s.area(), Some(Area::new(800, 0, 1000, 100)));
        // Too small to be meant.
        drag(&mut s, (10, 10), (20, 20));
        assert_eq!((s.area(), s.is_held()), (None, false));
    }

    #[test]
    fn without_adjusting_it_saves_on_release() {
        let mut s = new(false);
        assert!(drag(&mut s, (600, 420), (700, 500)));
        let mut s = new(false);
        assert!(drag(&mut s, (150, 150), (150, 150)));
        assert_eq!(s.result(), Some((FRONT, Kind::Window)));
        assert!(new(false).choose_all());
        let mut s = new(false);
        assert!(!drag(&mut s, (600, 420), (605, 425)));
        assert!(!drag(&mut s, (900, 500), (900, 500)));
        assert_eq!(s.result(), None);
    }

    #[test]
    fn the_box_moves_within_the_screen() {
        let mut s = new(true);
        drag(&mut s, (600, 400), (700, 500));
        assert_eq!(s.spot((650, 450), REACH), Spot::Inside);
        drag(&mut s, (650, 450), (660, 440));
        assert_eq!(s.area(), Some(Area::new(610, 390, 710, 490)));
        drag(&mut s, (650, 450), (5000, 5000));
        assert_eq!(s.area(), Some(Area::new(900, 500, 1000, 600)));
        assert!(s.is_held());
    }

    #[test]
    fn handles_resize_it() {
        let start = Area::new(600, 200, 800, 400);
        for (dx, dy) in HANDLES {
            let mut s = new(true);
            drag(&mut s, (600, 200), (800, 400));
            let from = handle_at(start, (dx, dy));
            assert_eq!(s.spot(from, REACH), Spot::Handle(dx, dy));
            drag(&mut s, (from.0 + 3, from.1 - 2), (from.0 + 13, from.1 + 8));
            let mut want = start;
            match dx {
                -1 => want.left += 10,
                1 => want.right += 10,
                _ => {}
            }
            match dy {
                -1 => want.top += 10,
                1 => want.bottom += 10,
                _ => {}
            }
            assert_eq!(s.area(), Some(want), "{dx},{dy}");
        }
    }

    #[test]
    fn a_side_stops_at_the_other_and_at_the_edge() {
        let mut s = new(true);
        drag(&mut s, (600, 200), (800, 400));
        drag(&mut s, (600, 300), (990, 300));
        assert_eq!(s.area(), Some(Area::new(800 - MIN, 200, 800, 400)));
        drag(&mut s, (800, 400), (3000, 3000));
        assert_eq!(s.area(), Some(Area::new(784, 200, 1000, 600)));
        drag(&mut s, (1000, 600), (0, 0));
        assert_eq!(s.area(), Some(Area::new(784, 200, 800, 216)));
        // Even the smallest box can be moved by its middle.
        assert_eq!(s.spot((792, 208), REACH), Spot::Inside);
        assert_eq!(s.spot((784, 200), REACH), Spot::Handle(-1, -1));
    }

    #[test]
    fn arrow_keys_fine_tune() {
        let mut s = new(true);
        s.nudge(1, 0, false);
        assert_eq!(s.area(), None);
        // Only pointed at, not picked yet.
        s.pointer((150, 150), 4);
        s.nudge(1, 0, false);
        assert_eq!(s.area(), Some(FRONT));
        drag(&mut s, (150, 150), (150, 150));
        s.nudge(-1, 0, false);
        assert_eq!(s.result(), Some((FRONT.moved(-1, 0), Kind::Part)));
        s.nudge(0, 5, true);
        assert_eq!(s.area(), Some(Area::new(99, 100, 299, 255)));
        // The whole screen has nowhere to go, and stays the whole screen.
        s.choose_all();
        s.nudge(1, 1, false);
        s.nudge(1, 1, true);
        assert_eq!(s.result(), Some((Area::new(0, 0, 1000, 600), Kind::Screen)));
    }
}
