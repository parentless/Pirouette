//! Picking any colour for the window: a square for how strong and how bright,
//! a strip for the hue, and fields for exact values. The whole window follows
//! along, so there's no preview.
use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, BoxShadow, Context, Div, Entity, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Subscription, Window, canvas, div, linear_color_stop, linear_gradient, point, px, relative, rgb,
};
use pirouette_core::settings::{format_color, parse_color};

use crate::anim;
use crate::app::PirouetteApp;
use crate::search::{Cancel, Submit, TextField};
use crate::settings::list_place;
use crate::theme::*;

const PAD: f32 = 12.0;
const WIDTH: f32 = 292.0;
const SQUARE_H: f32 = 150.0;
const STRIP_H: f32 = 14.0;
const FIELD_W: f32 = 52.0;
const HEIGHT: f32 = PAD + SQUARE_H + 12.0 + STRIP_H + 12.0 + 34.0 + 3.0 + 16.0 + 9.0;
const NAMES: [&str; 4] = ["Hex", "R", "G", "B"];

/// What's being dragged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Grip {
    Square,
    Strip,
}

pub struct ColorPick {
    ver: u64,
    rgb: u32,
    /// The same as hue (degrees), strength and brightness. Kept, because greys
    /// have no hue and black has neither.
    hsv: [f32; 3],
    grip: Option<Grip>,
    /// Shown, but not in config.toml yet.
    unsaved: bool,
    square: Rc<Cell<Bounds<Pixels>>>,
    strip: Rc<Cell<Bounds<Pixels>>>,
    /// Like `NAMES`.
    pub fields: [Entity<TextField>; 4],
    _subs: Vec<Subscription>,
}

impl ColorPick {
    #[cfg(test)]
    pub fn places(&self) -> (Bounds<Pixels>, Bounds<Pixels>) {
        (self.square.get(), self.strip.get())
    }

    /// What field `i` says for the colour as it is.
    fn text(&self, i: usize) -> String {
        if i == 0 { format_color(self.rgb) } else { channel(self.rgb, i).to_string() }
    }

    /// The colour with `text` typed into field `i`.
    fn typed(&self, i: usize, text: &str) -> Option<u32> {
        if i == 0 {
            return parse_color(text);
        }
        let v = text.trim().parse::<u32>().ok()?.min(255);
        let shift = 8 * (3 - i);
        Some(self.rgb & !(0xff << shift) | v << shift)
    }

    fn set_rgb(&mut self, rgb: u32) {
        self.rgb = rgb;
        let [h, s, v] = to_hsv(rgb);
        // Without a hue or strength of its own, it keeps the last.
        self.hsv = [if s == 0.0 { self.hsv[0] } else { h }, if v == 0.0 { self.hsv[1] } else { s }, v];
    }

    /// Move what's being dragged to the pointer.
    fn drag_to(&mut self, at: Point<Pixels>) {
        let Some(grip) = self.grip else { return };
        let b = if grip == Grip::Square { self.square.get() } else { self.strip.get() };
        let part = |v: Pixels, from: Pixels, len: Pixels| (f32::from(v - from) / f32::from(len).max(1.0)).clamp(0.0, 1.0);
        let x = part(at.x, b.origin.x, b.size.width);
        match grip {
            Grip::Square => (self.hsv[1], self.hsv[2]) = (x, 1.0 - part(at.y, b.origin.y, b.size.height)),
            Grip::Strip => self.hsv[0] = x * 360.0,
        }
        self.rgb = from_hsv(self.hsv);
    }
}

/// Red (1), green (2) or blue (3).
fn channel(rgb: u32, i: usize) -> u32 {
    (rgb >> (8 * (3 - i))) & 0xff
}

fn to_hsv(rgb: u32) -> [f32; 3] {
    let [r, g, b] = [1, 2, 3].map(|i| channel(rgb, i) as f32 / 255.0);
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let range = most - least;
    if range == 0.0 {
        return [0.0, 0.0, most];
    }
    let sixth = if most == r {
        ((g - b) / range).rem_euclid(6.0)
    } else if most == g {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    [sixth * 60.0, range / most, most]
}

fn from_hsv([h, s, v]: [f32; 3]) -> u32 {
    [5.0, 3.0, 1.0].into_iter().fold(0, |rgb, n| {
        let k = (n + h / 60.0) % 6.0;
        let x = v - v * s * k.min(4.0 - k).clamp(0.0, 1.0);
        rgb << 8 | (x * 255.0).round() as u32
    })
}

/// Every hue from left to right. The caller sets its size.
fn rainbow(radius: f32) -> Div {
    let hue = |i: usize| rgb(from_hsv([i as f32 * 60.0, 1.0, 1.0]));
    div().flex().children((0..6).map(|i| {
        div()
            .h_full()
            .flex_1()
            .when(i == 0, |d| d.rounded_l(px(radius)))
            .when(i == 5, |d| d.rounded_r(px(radius)))
            .bg(linear_gradient(90., linear_color_stop(hue(i), 0.), linear_color_stop(hue(i + 1), 1.)))
    }))
}

/// The hues going round a swatch, `size` wide. In quarters: a corner can only
/// be as round as its piece is wide.
pub fn wheel(size: f32, radius: f32) -> Div {
    let quarter = |angle: f32, from: f32, to: f32| {
        let hue = |h: f32| rgb(from_hsv([h, 0.8, 1.0]));
        div().size(px(size / 2.)).bg(linear_gradient(angle, linear_color_stop(hue(from), 0.), linear_color_stop(hue(to), 1.)))
    };
    div()
        .flex()
        .flex_wrap()
        .size(px(size))
        .child(quarter(90., 330., 390.).rounded_tl(px(radius)))
        .child(quarter(180., 35., 80.).rounded_tr(px(radius)))
        .child(quarter(0., 260., 320.).rounded_bl(px(radius)))
        .child(quarter(270., 130., 220.).rounded_br(px(radius)))
}

/// The ring on the square and on the strip, `x` and `y` along them.
fn knob(x: f32, y: f32, color: u32) -> Div {
    const SIZE: f32 = 18.0;
    let ring = |spread: f32, alpha: u8| BoxShadow {
        color: ca(0x000000, alpha).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(spread),
    };
    div()
        .absolute()
        .left(relative(x))
        .top(relative(y))
        .ml(px(-SIZE / 2.))
        .mt(px(-SIZE / 2.))
        .size(px(SIZE))
        .rounded_full()
        .bg(rgb(color))
        .border_2()
        .border_color(c(0xffffff))
        .shadow(vec![ring(1., 0x66)])
}

/// Notes where its parent is.
fn measure(place: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement + use<> {
    let place = place.clone();
    canvas(move |b, _, _| place.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

impl PirouetteApp {
    /// Starts at the colour the window has.
    pub fn open_color(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_recording_hotkey();
        let rgb = match Accent::from_key(&self.config.accent) {
            Accent::Own(rgb) => rgb,
            ready => shade(RED, ready),
        };
        let back = self.focus.clone();
        let fields = NAMES.map(|_| cx.new(|cx| TextField::new("", None, back.clone(), cx)));
        let mut subs = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            subs.push(cx.observe(field, move |this, _, cx| this.color_typed(i, cx)));
            subs.push(cx.subscribe_in(field, window, |this, _, _: &Submit, window, cx| this.close_color(window, cx)));
            subs.push(cx.subscribe_in(field, window, |this, _, _: &Cancel, window, cx| this.close_color(window, cx)));
        }
        let mut pick = ColorPick {
            ver: self.next_id(),
            rgb,
            hsv: [0.0; 3],
            grip: None,
            unsaved: false,
            square: Rc::default(),
            strip: Rc::default(),
            fields,
            _subs: subs,
        };
        pick.set_rgb(rgb);
        self.color = Some(pick);
        self.fill_color_fields(None, cx);
        cx.notify();
    }

    pub fn close_color(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_color();
        self.color = None;
        window.focus(&self.focus);
        cx.notify();
    }

    /// Bring the fields up to date, except the one that's being typed in.
    fn fill_color_fields(&mut self, except: Option<usize>, cx: &mut Context<Self>) {
        let Some(p) = self.color.as_ref() else { return };
        for (i, field) in p.fields.iter().enumerate().filter(|(i, _)| Some(*i) != except) {
            let text = p.text(i);
            if field.read(cx).text != text {
                field.update(cx, |f, cx| f.set_text(&text, cx));
            }
        }
    }

    /// Show the window in the colour as it is now.
    fn use_color(&mut self, except: Option<usize>, cx: &mut Context<Self>) {
        let Some(p) = self.color.as_mut() else { return };
        let accent = format_color(p.rgb);
        if self.config.accent != accent {
            self.config.accent = accent;
            p.unsaved = true;
        }
        self.fill_color_fields(except, cx);
        cx.notify();
    }

    fn save_color(&mut self) {
        if self.color.as_mut().is_some_and(|p| std::mem::take(&mut p.unsaved)) {
            self.save(vec![("accent", self.config.accent.clone())]);
        }
    }

    fn color_typed(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(p) = self.color.as_mut() else { return };
        let Some(rgb) = p.typed(i, &p.fields[i].read(cx).text).filter(|rgb| *rgb != p.rgb) else { return };
        p.set_rgb(rgb);
        self.use_color(Some(i), cx);
        self.save_color();
    }

    fn color_grab(&mut self, grip: Grip, at: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(p) = self.color.as_mut() {
            p.grip = Some(grip);
            p.drag_to(at);
            self.use_color(None, cx);
        }
    }

    fn color_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(p) = self.color.as_mut().filter(|p| p.grip.is_some()) else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            return self.color_release(); // let go outside the window
        }
        p.drag_to(ev.position);
        self.use_color(None, cx);
    }

    /// Only now: a drag passes hundreds of colours.
    fn color_release(&mut self) {
        if self.color.as_mut().is_some_and(|p| p.grip.take().is_some()) {
            self.save_color();
        }
    }

    pub fn color_key(&mut self, key: &str, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            "escape" | "enter" => self.close_color(window, cx),
            "tab" => {
                let Some(p) = self.color.as_ref() else { return };
                let n = p.fields.len();
                let now = p.fields.iter().position(|f| f.read(cx).focus.is_focused(window));
                let next = match now {
                    None => 0,
                    Some(i) => (i + if back { n - 1 } else { 1 }) % n,
                };
                let field = p.fields[next].clone();
                window.focus(&field.read(cx).focus.clone());
                field.update(cx, |f, cx| f.select_all(cx));
            }
            _ => {}
        }
    }

    pub fn render_color(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.color.as_ref()?;
        let view = window.viewport_size();
        let (x, y, _) = list_place(self.color_place.get(), WIDTH, HEIGHT, (f32::from(view.width), f32::from(view.height)));
        let [hue, strength, bright] = p.hsv;
        let pure = from_hsv([hue, 1.0, 1.0]);
        let layer = || div().absolute().top_0().left_0().size_full().rounded(px(7.));
        let square = div()
            .id("color-square")
            .relative()
            .flex_none()
            .h(px(SQUARE_H))
            .cursor_pointer()
            .child(measure(&p.square))
            .child(layer().bg(linear_gradient(90., linear_color_stop(rgb(0xffffff), 0.), linear_color_stop(rgb(pure), 1.))))
            .child(layer().bg(linear_gradient(180., linear_color_stop(ca(0, 0), 0.), linear_color_stop(ca(0, 0xff), 1.))))
            .child(knob(strength, 1.0 - bright, p.rgb))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| this.color_grab(Grip::Square, ev.position, cx)),
            );
        let strip = div()
            .id("color-strip")
            .relative()
            .flex_none()
            .mt(px(12.))
            .h(px(STRIP_H))
            .cursor_pointer()
            .child(measure(&p.strip))
            .child(rainbow(7.).size_full())
            .child(knob(hue / 360.0, 0.5, pure))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| this.color_grab(Grip::Strip, ev.position, cx)),
            );
        let fields = p.fields.iter().zip(NAMES).enumerate().map(|(i, (field, name))| {
            let label = div().mt(px(3.)).text_center().text_size(px(11.5)).line_height(px(16.)).text_color(c(DIM)).child(name);
            div()
                .map(|d| if i == 0 { d.flex_1().min_w_0() } else { d.flex_none().w(px(FIELD_W)) })
                .child(field.clone())
                .child(label)
        });
        let panel = div()
            .id("color-panel")
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .p(px(PAD))
            .flex()
            .flex_col()
            .bg(c(MENU))
            .rounded(px(9.))
            .shadow(vec![
                BoxShadow { color: ca(MENU_EDGE, 0xff).into(), offset: point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(1.) },
                BoxShadow { color: ca(0x000000, 0xaa).into(), offset: point(px(0.), px(14.)), blur_radius: px(34.), spread_radius: px(0.) },
            ])
            // Or it would close.
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(square)
            .child(strip)
            .child(div().flex_none().flex().gap(px(6.)).mt(px(12.)).children(fields));
        let panel = anim::enter(panel, ("color-in", p.ver), 0, 130, -4.0);
        // Straight from the window: the panel is near its edge, and a drag may
        // go on beyond that, where elements no longer hear of it.
        let app = cx.entity();
        let drag = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = app.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase.bubble() {
                        moved.update(cx, |this, cx| this.color_move(ev, cx));
                    }
                });
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase.bubble() && ev.button == MouseButton::Left {
                        app.update(cx, |this, _| this.color_release());
                    }
                });
            },
        );
        let cover = div()
            .id("color-cover")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, window, cx| this.close_color(window, cx)))
            .child(drag.absolute().size_0())
            .child(panel);
        Some(cover.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hues_there_and_back() {
        assert_eq!([0xff0000, 0xffff00, 0x00ff00, 0x0000ff, 0x808080, 0].map(|v| to_hsv(v)[0]), [0., 60., 120., 240., 0., 0.]);
        assert_eq!((from_hsv([360., 1., 1.]), from_hsv([210., 0., 0.5]), from_hsv([90., 1., 0.])), (0xff0000, 0x808080, 0));
        let steps = (0..=255).step_by(15);
        for (r, g, b) in steps.clone().flat_map(|r| steps.clone().flat_map(move |g| (0..=255).step_by(15).map(move |b| (r, g, b)))) {
            let v = r << 16 | g << 8 | b;
            assert_eq!(from_hsv(to_hsv(v)), v, "{v:06x}");
        }
    }
}
