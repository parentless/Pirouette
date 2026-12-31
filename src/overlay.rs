//! What lies over the frozen screen while a part of it is picked: the box with
//! its handles, its size, and the buttons. Works out where everything goes and
//! draws it, except for the text, which only Windows can. No Windows in here.

use crate::picture::{Area, OPAQUE, Picture};
use crate::prelude::*;
use crate::select::{self, HANDLES, Selection};

// The window's colours, as in pirouette-ui's theme.rs.
const SHADE: u32 = 0x0b0607;
const MENU: u32 = 0x181012;
const MENU_EDGE: u32 = 0x3a2a2d;
const BUTTON: u32 = 0x241b1c;
const BUTTON_HOVER: u32 = 0x352a2b;
const WHITE: u32 = 0xffffff;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Save,
    /// Onto the clipboard, without a file.
    Copy,
    Cancel,
    All,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Bright,
    Soft,
    /// A key next to what it does.
    Faint,
}

impl Tone {
    pub fn color(self) -> u32 {
        match self {
            Tone::Bright => 0xf6eeec,
            Tone::Soft => 0xb9adaa,
            Tone::Faint => 0xc4b4b1,
        }
    }

    pub fn is_small(self) -> bool {
        self == Tone::Faint
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Text {
    /// Its top left corner.
    pub at: (i32, i32),
    pub text: String,
    pub tone: Tone,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Button {
    pub area: Area,
    pub action: Action,
}

/// Where everything is, in the window's pixels.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Overlay {
    dpi: i32,
    /// Whether the button that stands out saves, or copies.
    saves: bool,
    frame: Option<Area>,
    handles: bool,
    label: Option<Area>,
    panel: Option<Area>,
    pub buttons: Vec<Button>,
    pub texts: Vec<Text>,
}

/// Lengths are written down for a screen at 100%.
pub fn px(n: i32, dpi: i32) -> i32 {
    (n * dpi + 48) / 96
}

impl Overlay {
    /// `picture` is how big the screenshot of the whole screen is, `view` how
    /// big it's shown. `saves`: that's what usually happens to it, or else it's
    /// only copied. `copied`: the box as it is now is on the clipboard.
    /// `measure` says how wide and high a text gets.
    pub fn new(
        selection: &Selection,
        picture: (i32, i32),
        view: (i32, i32),
        dpi: i32,
        saves: bool,
        copied: bool,
        measure: &dyn Fn(&str, Tone) -> (i32, i32),
    ) -> Self {
        let px = |n| px(n, dpi);
        let mut o = Overlay { dpi, saves, ..Default::default() };
        let (busy, held) = (selection.is_dragging(), selection.is_held());
        if let Some(area) = selection.area() {
            let f = area.scaled(picture, view);
            o.frame = Some(f);
            o.handles = held;

            let mark = if copied { " \u{b7} Copied" } else { "" };
            let text = format!("{} \u{d7} {}{mark}", area.width(), area.height());
            let (w, h) = measure(&text, Tone::Bright);
            let (w, h) = (w + 2 * px(8), h + 2 * px(3));
            // Above the box, or inside it when there's no room.
            let above = f.top >= h + px(12);
            let (x, y) = if above { (f.left, f.top - h - px(8)) } else { (f.left + px(12), f.top + px(12)) };
            let x = x.min(view.0 - w - px(4)).max(px(4));
            o.label = Some(Area::new(x, y, x + w, y + h));
            o.texts.push(Text { at: (x + px(8), y + px(3)), text, tone: Tone::Bright });
        }
        if busy {
            return o;
        }
        if held {
            let f = o.frame.unwrap_or_default();
            let (usual, other) = if saves {
                (Item::Button("Save", "Enter", Action::Save), Item::Button("Copy", "Ctrl+C", Action::Copy))
            } else {
                (Item::Button("Copy", "Enter", Action::Copy), Item::Button("Save", "Ctrl+S", Action::Save))
            };
            let items = [
                usual,
                other,
                // Leaving doesn't take back what's on the clipboard.
                Item::Button(if copied { "Close" } else { "Cancel" }, "Esc", Action::Cancel),
            ];
            o.add_panel(&items, measure, |(w, h)| {
                // Under the box's right corner, or inside it at the bottom of
                // the screen.
                let x = (f.right - w).min(view.0 - w - px(6)).max(px(6));
                let below = f.bottom + px(12);
                let y = if below + h + px(4) <= view.1 { below } else { (f.bottom.min(view.1) - h - px(14)).max(px(6)) };
                (x, y)
            });
        } else {
            let mut items = vec![Item::Text("Drag an area")];
            if selection.has_windows() {
                items.push(Item::Text("Click a window"));
            }
            items.extend([Item::Button("Full screen", "", Action::All), Item::Button("Cancel", "Esc", Action::Cancel)]);
            o.add_panel(&items, measure, |(w, h)| ((view.0 - w) / 2, view.1 - h - px(28)));
        }
        o
    }

    fn add_panel(
        &mut self,
        items: &[Item],
        measure: &dyn Fn(&str, Tone) -> (i32, i32),
        place: impl FnOnce((i32, i32)) -> (i32, i32),
    ) {
        let px = |n| px(n, self.dpi);
        // Once to see how big it gets, then for real.
        let widths: Vec<i32> = items
            .iter()
            .map(|item| match item {
                Item::Text(text) => measure(text, Tone::Soft).0 + 2 * px(10),
                Item::Button(text, "", _) => measure(text, Tone::Bright).0 + 2 * px(12),
                Item::Button(text, key, _) => {
                    measure(text, Tone::Bright).0 + px(7) + measure(key, Tone::Faint).0 + 2 * px(12)
                }
            })
            .collect();
        let (line, small) = (measure("Save", Tone::Bright).1, measure("Enter", Tone::Faint).1);
        let (pad, gap, height) = (px(5), px(4), line + 2 * px(6));
        let width = widths.iter().sum::<i32>() + gap * (items.len() as i32 - 1) + 2 * pad;
        let (x, y) = place((width, height + 2 * pad));
        self.panel = Some(Area::new(x, y, x + width, y + height + 2 * pad));
        let (mut x, y) = (x + pad, y + pad);
        for (item, w) in items.iter().zip(widths) {
            let mut text = |x, text: &str, tone, line| {
                self.texts.push(Text { at: (x, y + (height - line) / 2), text: text.into(), tone });
            };
            match *item {
                Item::Text(label) => text(x + px(10), label, Tone::Soft, line),
                Item::Button(label, key, action) => {
                    text(x + px(12), label, Tone::Bright, line);
                    if !key.is_empty() {
                        text(x + px(12) + measure(label, Tone::Bright).0 + px(7), key, Tone::Faint, small);
                    }
                    self.buttons.push(Button { area: Area::new(x, y, x + w, y + height), action });
                }
            }
            x += w + gap;
        }
    }

    /// Whether the pointer is on the panel, and on which of its buttons.
    pub fn panel_at(&self, p: (i32, i32)) -> Option<Option<Action>> {
        let on_panel = self.panel.is_some_and(|a| a.contains(p));
        on_panel.then(|| self.buttons.iter().find(|b| b.area.contains(p)).map(|b| b.action))
    }

    /// What has to be drawn again to get from here to `next`.
    pub fn difference(&self, next: &Overlay, view: (i32, i32)) -> Area {
        // Without a box nothing is dimmed.
        if self.frame.is_some() != next.frame.is_some() {
            return Area::new(0, 0, view.0, view.1);
        }
        if self == next { Area::default() } else { self.extent().around(next.extent()) }
    }

    fn extent(&self) -> Area {
        let px = |n| px(n, self.dpi);
        [self.frame.map(|a| a.grown(px(9))), self.label, self.panel.map(|a| a.grown(px(9)))]
            .into_iter()
            .flatten()
            .fold(Area::default(), Area::around)
    }

    /// Draw everything in `clip` onto `canvas`, which is as big as `bright` and
    /// `dim`: the screenshot, and the same darkened.
    pub fn draw(&self, canvas: &mut [u32], bright: &Picture, dim: &Picture, clip: Area, accent: u32, over: Option<Action>) {
        let clip = clip.and(bright.area());
        if clip.is_empty() {
            return;
        }
        let mut c = Canvas { pixels: canvas, width: bright.width as usize, clip };
        let Some(frame) = self.frame else {
            c.copy(bright, clip);
            return self.draw_panel(&mut c, accent, over);
        };
        c.copy(dim, clip);
        c.copy(bright, frame);

        let px = |n| px(n, self.dpi);
        // Around the box, but still visible where that's at the screen's edge.
        let line = (self.dpi * 3 / 2 + 48) / 96;
        let outer = frame.grown(line).and(bright.area());
        let inner = outer.grown(-line);
        for side in [
            Area { bottom: inner.top, ..outer },
            Area { top: inner.bottom, ..outer },
            Area { right: inner.left, top: inner.top, bottom: inner.bottom, ..outer },
            Area { left: inner.right, top: inner.top, bottom: inner.bottom, ..outer },
        ] {
            c.fill(side, accent, 256);
        }
        if self.handles {
            for h in HANDLES {
                let (x, y) = select::handle_at(frame, h);
                let half = px(5);
                let square = Area::new(x - half, y - half, x + half, y + half);
                c.round(square.grown(line), px(3), accent, 256);
                c.round(square, px(2), WHITE, 256);
            }
        }
        if let Some(label) = self.label {
            c.round(label, px(5), SHADE, 230);
        }
        self.draw_panel(&mut c, accent, over);
    }

    fn draw_panel(&self, c: &mut Canvas, accent: u32, over: Option<Action>) {
        let Some(panel) = self.panel else { return };
        let px = |n| px(n, self.dpi);
        for i in 1..=4 {
            c.round(panel.grown(px(2) * i), px(10 + 2 * i), 0, 26);
        }
        c.round(panel, px(10), MENU_EDGE, 256);
        c.round(panel.grown(-px(1).max(1)), px(9), MENU, 256);
        for b in &self.buttons {
            let hover = over == Some(b.action);
            let usual = b.action == if self.saves { Action::Save } else { Action::Copy };
            let color = match (usual, hover) {
                (true, false) => darkened(accent, 152),
                (true, true) => darkened(accent, 176),
                (false, false) => BUTTON,
                (false, true) => BUTTON_HOVER,
            };
            c.round(b.area, px(7), color, 256);
        }
    }
}

enum Item {
    Text(&'static str),
    /// What it says, the key that does the same, and what it does.
    Button(&'static str, &'static str, Action),
}

/// The screenshot as it is outside of the box.
pub fn dimmed(picture: &Picture) -> Picture {
    let pixels = picture.pixels.iter().map(|&p| mix(p, SHADE, 154) | OPAQUE).collect();
    Picture { pixels, ..*picture }
}

/// `keep` of 256 parts of a colour, or less of a very bright one, so that white
/// text stands out on it.
fn darkened(color: u32, keep: u32) -> u32 {
    let part = |shift: u32, weight: u32| (color >> shift & 0xff) * weight;
    let light = ((part(16, 77) + part(8, 150) + part(0, 29)) >> 8).max(1);
    mix(color, 0, 256 - keep.min(keep * 190 / light))
}

/// `a` with `amount` of 256 parts of `b`.
fn mix(a: u32, b: u32, amount: u32) -> u32 {
    let part = |mask: u32| ((a & mask) * (256 - amount) + (b & mask) * amount) >> 8 & mask;
    part(0xff00ff) | part(0x00ff00)
}

struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: usize,
    /// Never draw outside of this.
    clip: Area,
}

impl Canvas<'_> {
    fn row(&mut self, y: i32, left: i32, right: i32) -> &mut [u32] {
        let at = y as usize * self.width;
        &mut self.pixels[at + left as usize..at + right as usize]
    }

    fn copy(&mut self, from: &Picture, area: Area) {
        let a = area.and(self.clip);
        if a.is_empty() {
            return;
        }
        for y in a.top..a.bottom {
            self.row(y, a.left, a.right).copy_from_slice(&from.row(y)[a.left as usize..a.right as usize]);
        }
    }

    fn fill(&mut self, area: Area, color: u32, opacity: u32) {
        let a = area.and(self.clip);
        if a.is_empty() {
            return;
        }
        for y in a.top..a.bottom {
            for p in self.row(y, a.left, a.right) {
                *p = mix(*p, color, opacity) | OPAQUE;
            }
        }
    }

    /// A rectangle with round, smooth corners.
    fn round(&mut self, area: Area, radius: i32, color: u32, opacity: u32) {
        let r = radius.min(area.width() / 2).min(area.height() / 2).max(0);
        let middle = Area { top: area.top + r, bottom: area.bottom - r, ..area };
        self.fill(middle, color, opacity);
        for i in 0..r {
            for y in [area.top + i, area.bottom - 1 - i] {
                self.fill(Area::new(area.left + r, y, area.right - r, y + 1), color, opacity);
                for j in 0..r {
                    let part = opacity * covered(r - 1 - j, r - 1 - i, r) / 16;
                    for x in [area.left + j, area.right - 1 - j] {
                        self.fill(Area::new(x, y, x + 1, y + 1), color, part);
                    }
                }
            }
        }
    }
}

/// How many of a pixel's 16 parts are in a circle of radius `r`. The pixel is
/// `x` and `y` away from its middle.
fn covered(x: i32, y: i32, r: i32) -> u32 {
    let mut n = 0;
    for i in 0..4 {
        for j in 0..4 {
            // In eighths of a pixel, at the middle of each part.
            let (dx, dy) = (x * 8 + i * 2 + 1, y * 8 + j * 2 + 1);
            n += (dx * dx + dy * dy <= r * r * 64) as u32;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: (i32, i32) = (800, 450);

    /// About as wide as letters are.
    fn measure(text: &str, tone: Tone) -> (i32, i32) {
        let n = text.chars().count() as i32;
        if tone.is_small() { (n * 6, 14) } else { (n * 7, 17) }
    }

    fn selection(area: Option<Area>) -> Selection {
        let mut s = Selection::new((1600, 900), vec![Area::new(0, 0, 400, 300)], true);
        if let Some(a) = area {
            s.press((a.left, a.top), 8);
            s.pointer((a.right, a.bottom), 4);
            s.release((a.right, a.bottom));
        }
        s
    }

    fn overlay(s: &Selection) -> Overlay {
        Overlay::new(s, (1600, 900), VIEW, 96, true, false, &measure)
    }

    fn gray(v: u32) -> Picture {
        Picture { width: VIEW.0 as u32, height: VIEW.1 as u32, pixels: vec![OPAQUE | v * 0x10101; (VIEW.0 * VIEW.1) as usize] }
    }

    #[test]
    fn everything_stays_on_the_screen() {
        let boxes = [
            Area::new(0, 0, 1600, 900),
            Area::new(0, 0, 40, 40),
            Area::new(1540, 0, 1600, 60),
            Area::new(1500, 840, 1600, 900),
            Area::new(0, 860, 100, 900),
            Area::new(400, 300, 1000, 600),
        ];
        let screen = Area::new(0, 0, VIEW.0, VIEW.1);
        for b in boxes {
            let o = overlay(&selection(Some(b)));
            for a in [o.label.unwrap(), o.panel.unwrap()] {
                assert_eq!(a.and(screen), a, "{b:?}");
            }
            assert_eq!(o.buttons.len(), 3);
            for b in &o.buttons {
                assert_eq!(b.area.and(o.panel.unwrap()), b.area);
            }
            assert_eq!(o.texts[0].text, format!("{} × {}", b.width(), b.height()));
        }
        let hint = overlay(&selection(None));
        assert_eq!(hint.panel.unwrap().and(screen), hint.panel.unwrap());
        assert_eq!(hint.frame, None);
    }

    #[test]
    fn buttons_can_be_hit() {
        let o = overlay(&selection(Some(Area::new(400, 300, 1000, 600))));
        let middle = |a: Area| ((a.left + a.right) / 2, (a.top + a.bottom) / 2);
        assert_eq!(o.panel_at(middle(o.buttons[0].area)), Some(Some(Action::Save)));
        assert_eq!(o.panel_at(middle(o.buttons[1].area)), Some(Some(Action::Copy)));
        assert_eq!(o.panel_at(middle(o.buttons[2].area)), Some(Some(Action::Cancel)));
        let p = o.panel.unwrap();
        assert_eq!(o.panel_at((p.left + 1, p.top + 1)), Some(None));
        assert_eq!(o.panel_at((p.left - 1, p.top)), None);
        let hint = overlay(&selection(None));
        assert_eq!(hint.panel_at(middle(hint.buttons[0].area)), Some(Some(Action::All)));
        // Out of the way while dragging.
        let mut s = selection(None);
        s.press((10, 10), 8);
        s.pointer((300, 300), 4);
        assert_eq!(overlay(&s).panel, None);
    }

    #[test]
    fn it_says_when_the_box_was_copied() {
        let s = selection(Some(Area::new(1540, 0, 1600, 60)));
        let texts = |saves, copied| {
            let o = Overlay::new(&s, (1600, 900), VIEW, 96, saves, copied, &measure);
            let screen = Area::new(0, 0, VIEW.0, VIEW.1);
            assert_eq!(o.label.unwrap().and(screen), o.label.unwrap());
            o.texts.into_iter().map(|t| t.text).collect::<Vec<_>>()
        };
        assert_eq!(texts(true, false), ["60 × 60", "Save", "Enter", "Copy", "Ctrl+C", "Cancel", "Esc"]);
        assert_eq!(texts(true, true), ["60 × 60 · Copied", "Save", "Enter", "Copy", "Ctrl+C", "Close", "Esc"]);
        assert_eq!(texts(false, true), ["60 × 60 · Copied", "Copy", "Enter", "Save", "Ctrl+S", "Close", "Esc"]);
    }

    #[test]
    fn the_box_is_as_bright_as_the_screen_was() {
        let bright = gray(200);
        let dim = dimmed(&bright);
        let o = overlay(&selection(Some(Area::new(400, 300, 1000, 600))));
        let mut canvas = vec![0; bright.pixels.len()];
        o.draw(&mut canvas, &bright, &dim, bright.area(), 0xf14d58, None);
        let at = |x: usize, y: usize| canvas[y * VIEW.0 as usize + x];
        assert_eq!(at(300, 200), bright.pixels[0]);
        assert_eq!(at(20, 20), dim.pixels[0]);
        assert_eq!(at(199, 180), OPAQUE | 0xf14d58);
        assert_eq!(at(200, 225), OPAQUE | WHITE); // the left handle
        assert!(canvas.iter().all(|p| p >> 24 == 0xff));
        // With nothing picked it's just the screen, and the panel.
        overlay(&selection(None)).draw(&mut canvas, &bright, &dim, bright.area(), 0xf14d58, None);
        assert_eq!(canvas[20 * VIEW.0 as usize + 20], bright.pixels[0]);
    }

    /// Only what changed is drawn again, and that has to be enough.
    #[test]
    fn drawing_what_changed_gives_the_same_picture() {
        let bright = gray(120);
        let dim = dimmed(&bright);
        let draw = |canvas: &mut [u32], o: &Overlay, clip| o.draw(canvas, &bright, &dim, clip, 0xf14d58, None);
        let mut s = selection(None);
        let mut shown = overlay(&s);
        let mut canvas = vec![0; bright.pixels.len()];
        draw(&mut canvas, &shown, bright.area());
        let mut steps: Vec<Box<dyn Fn(&mut Selection)>> = vec![
            Box::new(|s| s.press((500, 300), 8)),
            Box::new(|s| s.pointer((900, 700), 4)),
            Box::new(|s| s.pointer((1100, 420), 4)),
            Box::new(|s| s.pointer((90, 100), 4)),
            Box::new(|s| _ = s.release((90, 100))),
            Box::new(|s| s.press((90, 100), 8)),
            Box::new(|s| s.pointer((0, 0), 4)),
            Box::new(|s| _ = s.release((0, 0))),
            Box::new(|s| _ = s.choose_all()),
        ];
        for i in 0..20 {
            steps.push(Box::new(move |s| s.nudge(-(i % 3), i % 5, i % 2 == 0)));
        }
        for (i, step) in steps.iter().enumerate() {
            step(&mut s);
            let next = overlay(&s);
            draw(&mut canvas, &next, shown.difference(&next, VIEW));
            shown = next;
            let mut fresh = vec![0; canvas.len()];
            draw(&mut fresh, &shown, bright.area());
            assert!(canvas == fresh, "step {i}");
        }
    }

    #[test]
    fn white_text_stands_out_on_any_colour() {
        assert_eq!(darkened(0xf14d58, 152), mix(0xf14d58, 0, 104));
        assert_eq!(darkened(0, 152), 0);
        for color in [0xffffff, 0xffff00, 0x00ffff, 0x00ff00, 0xc1c1c1, 0xf0a300, 0x4b99fe] {
            let (rest, hover) = (darkened(color, 152), darkened(color, 176));
            let green = |c: u32| c >> 8 & 0xff;
            assert!(green(rest) <= 0x9a && green(rest) < green(hover), "{color:06x}: {rest:06x} {hover:06x}");
        }
        assert_eq!((darkened(0xffffff, 152), darkened(0xffffff, 176)), (0x707070, 0x828282));
    }

    #[test]
    fn colors_mix() {
        assert_eq!(mix(0x204060, 0xffffff, 0), 0x204060);
        assert_eq!(mix(0x204060, 0xffffff, 256), 0xffffff);
        assert_eq!(mix(0x000000, 0x808080, 128), 0x404040);
        assert_eq!((covered(0, 0, 10), covered(9, 9, 10)), (16, 0));
    }
}
