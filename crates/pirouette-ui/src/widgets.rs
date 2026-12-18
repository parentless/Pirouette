//! Small reusable controls styled after the mockups.
use gpui::prelude::*;
use gpui::{Div, ElementId, FontWeight, Stateful, div, px};

use crate::anim;
use crate::theme::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Normal,
    Primary,
}

/// A rounded button. The caller adds `.on_click(..)`.
pub fn button(id: impl Into<ElementId>, label: &str, kind: Kind, enabled: bool) -> Stateful<Div> {
    let (bg, border, hover_bg, press_bg) = match kind {
        Kind::Primary => (GREEN, GREEN, GREEN_HOVER, 0x1a6a3c),
        Kind::Normal => (PANEL, LINE, PANEL, RAISE),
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
        .bg(c(bg))
        .text_color(c(if kind == Kind::Primary { 0xffffff } else { TEXT }))
        .when(kind == Kind::Primary, |d| d.font_weight(FontWeight::SEMIBOLD))
        .child(label.to_string());
    if enabled {
        b = b
            .cursor_pointer()
            .hover(move |s| {
                let s = s.bg(c(hover_bg));
                if kind == Kind::Normal { s.border_color(c(HOVER_EDGE)) } else { s }
            })
            .active(move |s| s.bg(c(press_bg)));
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
            .bg(c(GREEN))
            .border_color(c(GREEN))
            .font_weight(FontWeight::SEMIBOLD)
            .active(|s| s.bg(c(0x1a6a3c)))
    } else {
        d.text_color(c(DIM))
            .bg(c(PANEL))
            .border_color(c(LINE))
            .hover(|s| s.text_color(c(TEXT)).border_color(c(HOVER_EDGE)))
            .active(|s| s.bg(c(RAISE)))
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
        d.bg(c(GREEN)).text_color(c(0xffffff)).font_weight(FontWeight::SEMIBOLD)
    } else {
        d.text_color(c(DIM)).hover(|s| s.text_color(c(TEXT))).active(|s| s.bg(c(RAISE)))
    }
}

/// The dim, small caption under a row's label.
pub fn caption(text: &str) -> Div {
    div().text_size(px(12.)).text_color(c(DIM)).child(text.to_string())
}
