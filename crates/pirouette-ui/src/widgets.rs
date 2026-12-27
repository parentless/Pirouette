//! Small reusable controls styled after the mockups.
use gpui::prelude::*;
use std::sync::{Arc, OnceLock};

use gpui::{
    Background, Bounds, Div, ElementId, FontFeatures, FontWeight, Image, ImageFormat, ObjectFit, SharedString, Stateful,
    Styled, StyledImage, canvas, div, img, linear_color_stop, linear_gradient, px, size,
};

use crate::anim;
use crate::gfx::{self, Kind as Kind_};
use crate::icons::Icon;
use crate::theme::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Normal,
    /// Lighter grey, for the main action in grey-only screens.
    Light,
}

/// Top-to-bottom gradient, like the logo tile.
pub fn vgrad(top: u32, bottom: u32) -> Background {
    linear_gradient(180., linear_color_stop(c(top), 0.), linear_color_stop(c(bottom), 1.))
}

/// A rounded button. The caller adds `.on_click(..)`.
pub fn button(id: impl Into<ElementId>, label: &str, kind: Kind, enabled: bool) -> Stateful<Div> {
    // (top, bottom) of the gradient at rest / hover / pressed, plus the border.
    let (rest, hover, press, border) = match kind {
        Kind::Light => ((0x3a3d44, 0x26282d), (0x454851, 0x2d2f35), (0x202226, 0x2a2c31), 0x4a4d55),
        Kind::Normal => ((0x1b1c20, 0x101113), (0x232529, 0x15161a), (0x0d0e10, 0x131417), MENU_LINE),
    };
    let mut b = div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .px(px(14.))
        .py(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(c(border))
        .bg(vgrad(rest.0, rest.1))
        .text_color(c(if kind == Kind::Normal { TEXT } else { 0xffffff }))
        .when(kind != Kind::Normal, |d| d.font_weight(FontWeight::SEMIBOLD))
        .child(label.to_string());
    if enabled {
        b = b
            .cursor_pointer()
            .hover(move |s| {
                let s = s.bg(vgrad(hover.0, hover.1));
                if kind == Kind::Normal { s.border_color(c(HOVER_EDGE)) } else { s }
            })
            .active(move |s| s.bg(vgrad(press.0, press.1)))
    } else {
        b = b.opacity(0.5);
    }
    b
}

/// Game filter chip with a count.
pub fn chip(id: impl Into<ElementId>, label: &str, count: usize, active: bool) -> Stateful<Div> {
    let mut d = div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(11.))
        .py(px(5.))
        .rounded(px(999.))
        .border_1()
        .cursor_pointer()
        .child(label.to_string())
        .child(
            div()
                .text_size(px(11.))
                .opacity(0.7)
                .child(count.to_string()),
        );
    d = if active {
        d.text_color(c(0xffffff))
            .bg(vgrad(SEL_TOP, SEL_BOTTOM))
            .border_color(c(SEL_EDGE))
            .font_weight(FontWeight::SEMIBOLD)
            .active(|s| s.bg(vgrad(SEL_BOTTOM, SEL_PRESS)))
    } else {
        d.text_color(c(DIM))
            .bg(vgrad(0x16171a, 0x0d0e10))
            .border_color(c(MENU_LINE))
            .hover(|s| s.text_color(c(TEXT)).bg(vgrad(0x1e2024, 0x131417)).border_color(c(HOVER_EDGE)))
            .active(|s| s.bg(vgrad(0x0d0e10, 0x111214)))
    };
    d
}

/// Small pill for badges on thumbnails.
pub fn badge(text: String, color: u32) -> Div {
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(5.))
        .bg(ca(0x000000, 0xbb))
        .text_size(px(11.))
        .text_color(c(color))
        .child(text)
}

/// 34x20 switch. `toggles` changes on every flip so the knob slide replays;
/// `animate` is false on first show.
pub fn switch(id: &'static str, on: bool, toggles: usize, animate: bool) -> Stateful<Div> {
    let knob = |left: f32| div().absolute().top(px(3.)).left(px(left)).size(px(14.)).rounded(px(7.)).bg(c(0xffffff));
    let track = div()
        .id(id)
        .relative()
        .w(px(34.))
        .h(px(20.))
        .rounded(px(10.))
        .cursor_pointer()
        .bg(c(if on { GREEN } else { SWITCH_OFF }));
    if animate && !anim::reduced_motion() {
        track.child(anim_knob(knob, id, on, toggles))
    } else {
        track.child(knob(if on { 17.0 } else { 3.0 }))
    }
}

fn anim_knob(knob: impl Fn(f32) -> Div, id: &'static str, on: bool, toggles: usize) -> impl IntoElement {
    use gpui::{Animation, AnimationExt};
    let (from, to) = if on { (3.0f32, 17.0f32) } else { (17.0, 3.0) };
    knob(from).with_animation(
        (id, toggles),
        Animation::new(std::time::Duration::from_millis(200)),
        move |k, t| k.left(px(from + (to - from) * anim::ease_out(t))),
    )
}

/// One option of a segmented control.
pub fn segment(id: impl Into<ElementId>, label: &str, active: bool) -> Stateful<Div> {
    let d = div().id(id).px(px(12.)).py(px(5.)).rounded(px(6.)).cursor_pointer().child(label.to_string());
    if active {
        d.bg(vgrad(SEL_TOP, SEL_BOTTOM)).text_color(c(0xffffff)).font_weight(FontWeight::SEMIBOLD)
    } else {
        d.text_color(c(DIM)).hover(|s| s.text_color(c(TEXT))).active(|s| s.bg(c(RAISE)))
    }
}

/// The dim, small caption under a row's label.
pub fn caption(text: &str) -> Div {
    div().text_size(px(12.)).text_color(c(DIM)).child(text.to_string())
}

static MISSING_SVG: &[u8] = include_bytes!("../assets/missing-media.svg");

fn missing_image() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    IMAGE.get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Svg, MISSING_SVG.to_vec()))).clone()
}

/// The "missing media" glyph, centred over a placeholder background. Fills
/// its (relatively positioned) parent.
pub fn missing_media(size: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(img(missing_image()).size(px(size)).object_fit(ObjectFit::Contain))
}

// ---------------------------------------------------------------- new design

/// Digits of equal width, for times, sizes and counts.
pub trait Tnum: Styled + Sized {
    fn tnum(mut self) -> Self {
        self.text_style().get_or_insert_with(Default::default).font_features =
            Some(FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));
        self
    }
}

impl<T: Styled> Tnum for T {}

/// 24 x 24 checkered tile with a pixel icon.
pub fn tile(icon: Icon) -> Div {
    div()
        .relative()
        .flex_none()
        .size(px(24.))
        .child(gfx::fill(Kind_::Tile, 6.).absolute().top_0().left_0().size_full())
        .child(div().absolute().top_0().left_0().size_full().rounded(px(6.)).border_1().border_color(c(TILE_EDGE)))
        .child(div().absolute().left(px(4.5)).top(px(4.5)).child(gfx::icon(icon, 0xfbeeec)))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    /// The red button; the value is how far the hover has pushed the dots (0..=1).
    Go(f32),
    Mid,
    Quiet,
}

/// A button of the new design. The caller adds `.on_click(..)` (and, for the
/// red one, `.on_hover(..)`).
pub fn action(id: &'static str, label: impl Into<SharedString>, icon: Option<Icon>, look: Look, enabled: bool, small: bool) -> Stateful<Div> {
    let (rest, hover, press) = match look {
        Look::Go(_) => (GO2, GO2, GO2),
        Look::Mid => (BTN, BTN_HOVER, BTN_PRESS),
        Look::Quiet => (BTN2, BTN2_HOVER, BTN2_PRESS),
    };
    let go = matches!(look, Look::Go(_));
    let mut b = div()
        .id(id)
        .group(id)
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(if small { 30. } else { 34. }))
        .pl(px(if small { 12. } else if icon.is_some() { 13. } else { 15. }))
        .pr(px(match (go, small) {
            (true, false) => 38.,
            (true, true) => 32.,
            (false, true) => 12.,
            (false, false) => 15.,
        }))
        .rounded(px(7.))
        .bg(c(rest))
        .text_color(c(TEXT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .when(small, |d| d.text_size(px(12.5)));
    if let Look::Go(v) = look {
        let step = (v.clamp(0.0, 1.0) * (gfx::GO_STEPS - 1) as f32).round() as u8;
        b = b
            .child(gfx::fill(Kind_::Go(step), 7.).absolute().top_0().left_0().size_full())
            .when(enabled, |d| {
                d.child(
                    div()
                        .id("shade")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded(px(7.))
                        .group_active(id, |s| s.bg(ca(0x000000, 0x2e))),
                )
            });
    }
    if let Some(i) = icon {
        b = b.child(gfx::icon(i, TEXT));
    }
    // Positioned, so it paints above the texture.
    b = b.child(div().relative().child(label.into()));
    if !enabled {
        b.opacity(0.45)
    } else if go {
        b
    } else {
        b.hover(move |s| s.bg(c(hover))).active(move |s| s.bg(c(press)))
    }
}

/// 40 x 22 switch; `v` is where the knob is (0 = off, 1 = on).
pub fn toggle(id: &'static str, v: f32) -> Stateful<Div> {
    let channel = |from: u32, to: u32, shift: u32| {
        let (a, b) = (((from >> shift) & 0xff) as f32, ((to >> shift) & 0xff) as f32);
        ((a + (b - a) * v).round() as u32) << shift
    };
    let knob = channel(0xcfc3c0, 0xffffff, 16) | channel(0xcfc3c0, 0xffffff, 8) | channel(0xcfc3c0, 0xffffff, 0);
    div()
        .id(id)
        .relative()
        .flex_none()
        .w(px(40.))
        .h(px(22.))
        .rounded(px(7.))
        .bg(c(BTN))
        .child(div().absolute().top_0().left_0().size_full().opacity(v).child(gfx::fill(Kind_::Switch, 7.).size_full()))
        .child(div().absolute().top(px(3.)).left(px(3. + 18. * v)).size(px(16.)).rounded(px(5.)).bg(c(knob)))
}

pub const SEGMENT_W: f32 = 62.0;

/// The segmented control's box with its highlight at `slide` (in options).
/// Add the options as children with [`segment_option`].
pub fn segmented(slide: f32) -> Div {
    div()
        .relative()
        .flex_none()
        .flex()
        .p(px(3.))
        .rounded(px(8.))
        .bg(c(FIELD))
        .child(div().absolute().top_0().left_0().size_full().rounded(px(8.)).border_1().border_color(c(EDGE)))
        .child(
            gfx::fill(Kind_::Segment, 6.)
                .absolute()
                .left(px(3. + SEGMENT_W * slide))
                .top(px(3.))
                .w(px(SEGMENT_W))
                .h(px(26.)),
        )
}

pub fn segment_option(id: impl Into<ElementId>, label: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .w(px(SEGMENT_W))
        .h(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(if on { TEXT } else { DIM }))
        .hover(|s| s.text_color(c(TEXT)))
        .child(label)
}

/// 4px bar: checkered track, solid red up to `progress` (clamped).
pub fn bar(progress: f32) -> impl IntoElement {
    let p = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
    canvas(
        |_, _, _| {},
        move |b, _, window, cx| {
            let scale = window.scale_factor();
            let cell = crate::dither::cell_px(scale);
            let (w, h) = (gfx::dev(b.size.width, scale), gfx::dev(b.size.height, scale));
            gfx::paint(window, cx, Kind_::Track, b.origin, (w, h), 0.0);
            // The red end lands on a whole dither cell.
            let fill = (((w as f32 * p) / cell as f32).ceil() as u32 * cell).min(w);
            if fill > 0 {
                let o = gfx::snap(b.origin, scale);
                window.paint_quad(gpui::fill(
                    Bounds::new(o, size(px(fill as f32 / scale), px(h as f32 / scale))),
                    c(RED),
                ));
            }
        },
    )
    .w_full()
    .h(px(4.))
}

/// A key cap.
pub fn kbd(text: &'static str) -> Div {
    div()
        .flex_none()
        .px(px(7.))
        .rounded(px(5.))
        .bg(c(KBD))
        .text_size(px(11.5))
        .line_height(px(21.))
        .text_color(c(SOFT))
        .child(text)
}

/// Clip length, bottom right of a thumbnail.
pub fn length_badge(text: String) -> Div {
    div()
        .absolute()
        .right(px(6.))
        .bottom(px(6.))
        .px(px(5.))
        .rounded(px(4.))
        .bg(ca(0x0b0607, 0xd9))
        .text_size(px(11.))
        .line_height(px(16.))
        .tnum()
        .child(text)
}
