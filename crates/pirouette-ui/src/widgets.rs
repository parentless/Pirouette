//! Small reusable controls styled after the mockups.
use gpui::prelude::*;
use std::sync::{Arc, OnceLock};

use gpui::{
    Background, Div, ElementId, FontWeight, Image, ImageFormat, ObjectFit, Stateful, StyledImage, div, img, linear_color_stop,
    linear_gradient, px,
};

use crate::anim;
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
