//! The trim editor: preview, timeline with handles, facts and footer.
use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, ContentMask, Context, CursorStyle, FontWeight, MouseButton, MouseDownEvent, ObjectFit, Pixels,
    StyledImage, Window, canvas, div, img, point, px, relative, size,
};

use crate::app::PirouetteApp;
use crate::dither;
use crate::fmt;
use crate::gfx::{self, Kind};
use crate::icons::Icon;
use crate::msg::SaveKind;
use crate::theme::*;
use crate::timeline::{self, Grab};
use crate::view::{FOOT_H, TOP_H, foot};
use crate::widgets::{Look, Tnum, action, kbd};

const PAD: f32 = 26.0;
const STRIP_H: f32 = 62.0;
/// Heights under the preview: play row, timeline, facts, note, bottom padding.
const BELOW_PREVIEW: f32 = (16. + 34. + 14.) + STRIP_H + (20. + 36.) + (10. + 18.) + 20.;
/// The extra "Trim + compress" button, and a second row of facts when narrow.
const COMPRESS_H: f32 = 14. + 34.;
const FACTS_ROW_H: f32 = 36. + 10.;
const MIN_PREVIEW: f32 = 140.0;
/// Length of the dots that thicken away from a handle.
const FADE_W: f32 = 70.0;

/// The dots over the trimmed footage. Only moves and clips cached textures, so
/// dragging a handle creates none.
fn cuts(start: f32, end: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, cx| {
            let scale = window.scale_factor();
            let cell = dither::cell_px(scale);
            let (w, h) = (gfx::dev(b.size.width, scale), gfx::dev(b.size.height, scale));
            let fade = gfx::dev(px(FADE_W), scale).div_ceil(cell) * cell;
            let origin = gfx::snap(b.origin, scale);
            // Device pixels from the left, on a whole dither cell.
            let on_cell = |frac: f32| (frac * w as f32 / cell as f32).round() as i64 * cell as i64;
            let at = |x: i64| point(origin.x + px(x as f32 / scale), origin.y);
            let mask = |from: i64, to: i64| {
                (to > from).then(|| ContentMask {
                    bounds: Bounds::new(at(from), size(px((to - from) as f32 / scale), px(h as f32 / scale))),
                })
            };
            let mut piece = |kind: Kind, x: i64, width: u32, from: i64, to: i64| {
                if let Some(m) = mask(from, to) {
                    window.with_content_mask(Some(m), |window| gfx::paint(window, cx, kind, at(x), (width, h), 0.0));
                }
            };
            let (s, e, f) = (on_cell(start), on_cell(end), fade as i64);
            if start > 0.0 {
                piece(Kind::CutLeft, s - f, fade, 0, s);
                piece(Kind::CutFlat, 0, w, 0, s - f);
            }
            if end < 1.0 {
                piece(Kind::CutRight, e, fade, e, w as i64);
                piece(Kind::CutFlat, e + f, w, e + f, w as i64);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// One red trim handle with its grab zone.
fn handle(at: f32, start: bool, dragging: bool) -> gpui::Stateful<gpui::Div> {
    let (w, out) = (timeline::HANDLE_W, timeline::GRAB_OUT);
    let zone = timeline::GRAB_OUT + timeline::GRAB_IN;
    let group = if start { "handle-start" } else { "handle-end" };
    // Offset of the visible bar inside the grab zone.
    let inner = if start { out } else { zone - out - w };
    let bar = div()
        .id(group)
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(inner))
        .w(px(w))
        .bg(c(if dragging { 0xff6b74 } else { RED }))
        .group_hover(group, |s| s.bg(c(0xff6b74)))
        .map(|d| if start { d.rounded_l(px(7.)) } else { d.rounded_r(px(7.)) })
        .child(
            div()
                .absolute()
                .top(px(24.))
                .h(px(14.))
                .w(px(1.5))
                .left(px(if start { 4. } else { w - 4. - 1.5 }))
                .bg(ca(0xffffff, 0xd9)),
        );
    div()
        .id(if start { "zone-start" } else { "zone-end" })
        .group(group)
        .absolute()
        .top_0()
        .bottom_0()
        .left(relative(at))
        .ml(px(if start { -out } else { out - zone }))
        .w(px(zone))
        .cursor(CursorStyle::ResizeLeftRight)
        .child(bar)
}

impl PirouetteApp {
    pub fn editor_key(&mut self, k: &str, shift: bool, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        match k {
            "escape" => self.close_editor(cx),
            "space" => e.toggle_play(),
            "i" => e.mark_in(),
            "o" => e.mark_out(),
            "left" => e.nudge(-1, shift),
            "right" => e.nudge(1, shift),
            _ => return,
        }
        cx.notify();
    }

    fn toggle_editor_play(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_mut() {
            e.toggle_play();
        }
        cx.notify();
    }

    pub fn render_editor(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(e) = self.editor.as_ref() else { return div().into_any_element() };
        let dur = e.duration;
        let ready = e.ready() && dur > 0.0;
        let busy = e.busy;
        let narrow = self.narrow;
        let (sf, ef, pf) = (
            timeline::time_to_frac(e.start, dur),
            timeline::time_to_frac(e.end, dur),
            timeline::time_to_frac(e.playhead, dur),
        );
        let (fits, limit) = (self.fits(e.est_size()), self.limit());

        // ------------------------------------------------------ preview
        // The clip's own shape, as large as the window allows.
        let (cw, ch) = match e.probe.as_ref() {
            Some(p) if p.width > 0 && p.height > 0 => (p.width, p.height),
            _ if e.clip.width > 0 && e.clip.height > 0 => (e.clip.width, e.clip.height),
            _ => (16, 9),
        };
        let aspect = (cw as f32 / ch as f32).clamp(0.4, 3.0);
        let col_w = (self.main_w - 2.0 * PAD).max(100.0);
        let below = BELOW_PREVIEW + if fits { 0.0 } else { COMPRESS_H } + if narrow { FACTS_ROW_H } else { 0.0 };
        let avail = self.view_h - TOP_H - FOOT_H - below;
        let ph = (col_w / aspect).min(avail.max(MIN_PREVIEW)).round();
        let pw = (ph * aspect).min(col_w).round();
        let mut view = div()
            .id("preview")
            .relative()
            .flex_none()
            .mx_auto()
            .w(px(pw))
            .h(px(ph))
            .rounded(px(8.))
            .overflow_hidden()
            .bg(c(if e.frame.is_some() { 0x000000 } else { FIELD }))
            .when(ready, |d| d.cursor_pointer())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_editor_play(cx)));
        match e.frame.clone() {
            None => view = view.child(crate::widgets::missing_media(44.)),
            Some(f) => {
                view = view.child(
                    img(f).absolute().top_0().left_0().size_full().rounded(px(8.)).object_fit(ObjectFit::Contain),
                )
            }
        }
        view = view.child(
            div().absolute().top_0().left_0().size_full().rounded(px(8.)).border_1().border_color(ca(0xffffff, 0x12)),
        );

        // ------------------------------------------------------ play row
        let transport = div()
            .flex_none()
            .flex()
            .items_center()
            .mt(px(16.))
            .mb(px(14.))
            .text_color(c(DIM))
            .tnum()
            .child(
                div()
                    .id("ed-play")
                    .cursor_pointer()
                    .flex_none()
                    .size(px(34.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(c(BTN))
                    .hover(|s| s.bg(c(BTN_HOVER)))
                    .active(|s| s.bg(c(BTN_PRESS)))
                    .child(gfx::icon(if e.playing { Icon::Pause } else { Icon::Play }, TEXT))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_editor_play(cx))),
            )
            .child(
                div()
                    .flex()
                    // Its own margin: a row `gap` collapses next to an `ml_auto` child.
                    .ml(px(12.))
                    .gap(px(4.))
                    .whitespace_nowrap()
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(c(TEXT)).child(fmt::time_tenths(e.playhead)))
                    .child(format!("/ {}", fmt::time_tenths(dur))),
            )
            .when(!narrow, |d| {
                d.child(
                    div()
                        .ml_auto()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .text_size(px(12.))
                        .whitespace_nowrap()
                        .child(kbd("I"))
                        .child(kbd("O"))
                        .child("set start and end"),
                )
            });

        // ------------------------------------------------------ timeline
        let mut strip = div().absolute().top_0().left_0().size_full().flex().rounded(px(7.)).overflow_hidden();
        let last_cell = e.strip.len().saturating_sub(1);
        for (idx, cell) in e.strip.iter().enumerate() {
            let (first, last) = (idx == 0, idx == last_cell);
            let mut d = div()
                .flex_1()
                .h_full()
                .when(first, |d| d.rounded_l(px(7.)))
                .when(last, |d| d.rounded_r(px(7.)))
                .bg(c(FIELD));
            if let Some(i) = cell {
                d = d.child(
                    img(i.clone())
                        .size_full()
                        .when(first, |im| im.rounded_l(px(7.)))
                        .when(last, |im| im.rounded_r(px(7.)))
                        .object_fit(ObjectFit::Cover),
                );
            }
            strip = strip.child(d);
        }
        let bounds = e.bounds.clone();
        let dragging = |g: Grab| matches!(e.drag, Some((x, _)) if x == g);
        let inner = div()
            .relative()
            .h(px(STRIP_H))
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .child(strip)
            .child(cuts(sf, ef))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(sf))
                    .w(relative((ef - sf).max(0.0)))
                    .border_t(px(1.5))
                    .border_b(px(1.5))
                    .border_color(c(RED)),
            )
            .child(handle(sf, true, dragging(Grab::Start)))
            .child(handle(ef, false, dragging(Grab::End)))
            // The playhead, last so the handles never hide it.
            .child(
                div()
                    .absolute()
                    .top(px(-4.))
                    .bottom(px(-4.))
                    .left(relative(pf))
                    .ml(px(-1.))
                    .w(px(2.))
                    .rounded(px(1.))
                    .bg(c(0xffffff)),
            );
        // The grab zones reach a little past the strip's ends, so the clickable
        // area is wider than the strip; margin and padding cancel out.
        // A trim handle keeps its cursor while dragged, wherever the pointer goes.
        let trimming = matches!(e.drag, Some((Grab::Start | Grab::End, _)));
        let timeline_el = div()
            .id("timeline")
            .flex_none()
            .mx(px(-8.))
            .px(px(8.))
            .when(ready, |d| d.cursor(if trimming { CursorStyle::ResizeLeftRight } else { CursorStyle::PointingHand }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if let Some(e) = this.editor.as_mut() {
                        let b: Bounds<Pixels> = e.bounds.get();
                        e.press(f32::from(ev.position.x - b.origin.x), f32::from(b.size.width));
                        cx.notify();
                    }
                }),
            )
            .child(inner);

        // ------------------------------------------------------ facts
        let fact = |label: String, value: String| {
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .w(relative(if narrow { 0.5 } else { 0.25 }))
                .child(div().text_size(px(12.)).text_color(c(DIM)).truncate().child(label))
                .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).truncate().child(value))
        };
        let est = e.est_size();
        let facts = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .gap_y(px(10.))
            .mt(px(20.))
            .tnum()
            .child(fact("Start".into(), fmt::time_tenths(e.start)))
            .child(fact("End".into(), fmt::time_tenths(e.end)))
            .child(fact("Length".into(), fmt::time_tenths(e.len())))
            .child(fact(format!("Size, {} {limit}", if fits { "fits" } else { "over" }), fmt::size(est)));

        let compress: Option<AnyElement> = (!fits).then(|| {
            let on = busy.is_none() && ready;
            let b = action("discord-trim", "Trim + compress for Discord", Some(Icon::Shrink), Look::Quiet, on, false);
            let b = if on {
                b.on_click(cx.listener(|this, _, _, cx| this.editor_save(SaveKind::Discord, cx)))
            } else {
                b
            };
            div().flex_none().flex().mt(px(14.)).child(b).into_any_element()
        });

        let back = div()
            .id("ed-close")
            .occlude()
            .cursor_pointer()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .h(px(28.))
            .ml(px(-7.))
            .pl(px(7.))
            .pr(px(9.))
            .rounded(px(6.))
            .text_color(c(SOFT))
            .hover(|s| s.bg(ca(0xffffff, 0x0b)).text_color(c(TEXT)))
            .child(gfx::icon(Icon::Back, SOFT))
            .child("Clips")
            .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx)));

        div()
            .id("editor")
            .when(trimming, |d| d.cursor(CursorStyle::ResizeLeftRight))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.editor_scroll)
            .flex()
            .flex_col()
            .px(px(PAD))
            .pb(px(20.))
            .child(div().flex_none().h(px(TOP_H)).flex().items_center().child(back))
            .child(view)
            .child(transport)
            .child(timeline_el)
            .child(facts)
            .children(compress)
            .child(
                div()
                    .flex_none()
                    .mt(px(10.))
                    .text_size(px(12.))
                    .text_color(c(DIM))
                    .child("Start snaps to a whole second; the preview has no sound."),
            )
            .into_any_element()
    }

    /// The clip's name and Cancel / Save as copy / Save.
    pub fn render_editor_footer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let go = self.go_value("ed-save", window);
        let Some(e) = self.editor.as_ref() else { return foot() };
        let name = fmt::stem(&e.clip.file_name).to_string();
        let busy = e.busy;
        let can = busy.is_none() && e.ready() && e.duration > 0.0;
        let label = |kind: SaveKind, idle: &'static str| if busy == Some(kind) { "Saving…" } else { idle };
        let cancel = action("ed-cancel", "Cancel", None, Look::Quiet, busy.is_none(), true);
        let mut copy = action("ed-copy", label(SaveKind::Copy, "Save as copy"), None, Look::Mid, can, true);
        let mut save = action("ed-save", label(SaveKind::Replace, "Save"), None, Look::Go(go), can, true);
        if can {
            copy = copy.on_click(cx.listener(|this, _, _, cx| this.editor_save(SaveKind::Copy, cx)));
            save = save
                .on_hover(cx.listener(|this, over: &bool, _, cx| this.set_go_hover("ed-save", *over, cx)))
                .on_click(cx.listener(|this, _, _, cx| this.editor_save(SaveKind::Replace, cx)));
        }
        foot()
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(cancel.when(busy.is_none(), |d| d.on_click(cx.listener(|this, _, _, cx| this.close_editor(cx)))))
            .child(copy)
            .child(save)
    }
}
