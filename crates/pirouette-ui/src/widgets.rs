//! Small controls of the dithered design.
use gpui::prelude::*;
use std::sync::{Arc, OnceLock};

use gpui::{
    App, Bounds, Div, ElementId, FontFeatures, FontWeight, Image, ImageFormat, ObjectFit, SharedString, Stateful, Styled,
    StyledImage, TextStyle, canvas, div, font, img, px, size,
};

use crate::gfx::{self, Kind};
use crate::icons::Icon;
use crate::theme::*;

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

/// Digits of equal width, for times, sizes and counts.
pub trait Tnum: Styled + Sized {
    fn tnum(mut self) -> Self {
        self.text_style().get_or_insert_with(Default::default).font_features =
            Some(FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));
        self
    }
}

impl<T: Styled> Tnum for T {}

/// Checkered tile with a pixel icon, `size` wide.
pub fn tile(icon: Icon, size: f32) -> Div {
    let inset = (size - crate::icons::GRID as f32) / 2.0;
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(gfx::fill(Kind::Tile, 6.).absolute().top_0().left_0().size_full())
        .child(div().absolute().top_0().left_0().size_full().rounded(px(6.)).border_1().border_color(c(TILE_EDGE)))
        .child(div().absolute().left(px(inset)).top(px(inset)).child(gfx::icon(icon, 0xfbeeec)))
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
        // The red button is wider, to give its dots room; equal sides keep
        // the label in the middle.
        .pl(px(match (go, small) {
            (true, false) => 27.,
            (true, true) => 23.,
            (false, true) => 12.,
            (false, false) => if icon.is_some() { 13. } else { 15. },
        }))
        .pr(px(match (go, small) {
            (true, false) => 27.,
            (true, true) => 23.,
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
            .child(gfx::fill(Kind::Go(step), 7.).absolute().top_0().left_0().size_full())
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
        return b.opacity(0.45).cursor_not_allowed();
    }
    let b = b.cursor_pointer();
    if go {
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
        .cursor_pointer()
        .child(div().absolute().top_0().left_0().size_full().opacity(v).child(gfx::fill(Kind::Switch, 7.).size_full()))
        .child(div().absolute().top(px(3.)).left(px(3. + 18. * v)).size(px(16.)).rounded(px(5.)).bg(c(knob)))
}

pub const SEGMENT_W: f32 = 62.0;

/// The segmented control's box with its highlight at `slide` (in options),
/// each option `width` wide. Add them as children with [`segment_option`].
pub fn segmented(slide: f32, width: f32) -> Div {
    div()
        .relative()
        .flex_none()
        .flex()
        .p(px(3.))
        .rounded(px(8.))
        .bg(c(BTN2))
        .child(div().absolute().top_0().left_0().size_full().rounded(px(8.)).border_1().border_color(c(MENU_EDGE)))
        .child(
            gfx::fill(Kind::Segment, 6.)
                .absolute()
                .left(px(3. + width * slide))
                .top(px(3.))
                .w(px(width))
                .h(px(26.)),
        )
}

pub fn segment_option(id: impl Into<ElementId>, label: &'static str, on: bool, width: f32) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .w(px(width))
        .h(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(if on { TEXT } else { DIM }))
        .cursor_pointer()
        .hover(|s| s.text_color(c(TEXT)))
        .child(label)
}

/// `text`, ending in "…" if it's wider than `width`. GPUI's own way (`truncate`)
/// only works where it doesn't measure the text at full length first, which it
/// does in a row like a button's.
pub fn shorten(text: impl Into<SharedString>, width: f32, cx: &App) -> SharedString {
    let font = if crate::has_inter() { font("Inter") } else { TextStyle::default().font() };
    cx.text_system().line_wrapper(font, px(13.)).truncate_line(text.into(), px(width), "…", &mut Vec::new())
}

/// How much of a dropdown's width isn't its label.
pub const DROPDOWN_EXTRA: f32 = 48.0;

/// A button that shows a setting and opens the list to change it.
pub fn dropdown(id: impl Into<ElementId>, label: impl Into<SharedString>, open: bool, width: f32) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .w(px(width))
        .h(px(32.))
        .pl(px(12.))
        .pr(px(9.))
        .rounded(px(7.))
        .bg(c(if open { BTN2_HOVER } else { BTN2 }))
        .border_1()
        .border_color(c(if open { TILE_EDGE } else { MENU_EDGE }))
        .cursor_pointer()
        .hover(|s| s.bg(c(BTN2_HOVER)))
        .child(div().flex_none().whitespace_nowrap().child(label.into()))
        .child(gfx::icon(Icon::Down, DIM))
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
            gfx::paint(window, cx, Kind::Track, b.origin, (w, h), 0.0);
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
