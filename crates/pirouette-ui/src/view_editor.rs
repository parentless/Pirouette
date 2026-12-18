//! The trim editor: preview, timeline with handles, estimate and footer.
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, ObjectFit, PathBuilder,
    StyledImage, Window, WindowControlArea, canvas, div, img,
    point, px, relative,
};

use crate::app::PirouetteApp;
use crate::fmt;
use crate::msg::SaveKind;
use crate::theme::*;
use crate::timeline;
use crate::view::{TITLEBAR_H, titlebar_left_pad, window_controls};
use crate::widgets::{Kind, button};

impl PirouetteApp {
    pub fn editor_key(&mut self, k: &str, shift: bool, cx: &mut Context<Self>) {
        match k {
            "escape" => self.close_editor(cx),
            "space" => {
                if let Some(e) = self.editor.as_mut() {
                    e.toggle_play();
                }
            }
            "i" => {
                if let Some(e) = self.editor.as_mut() {
                    e.mark_in();
                }
            }
            "o" => {
                if let Some(e) = self.editor.as_mut() {
                    e.mark_out();
                }
            }
            "left" => {
                if let Some(e) = self.editor.as_mut() {
                    e.nudge(-1, shift);
                }
            }
            "right" => {
                if let Some(e) = self.editor.as_mut() {
                    e.nudge(1, shift);
                }
            }
            _ => return,
        }
        cx.notify();
    }

    pub fn render_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(e) = self.editor.as_ref() else { return div().into_any_element() };
        let dur = e.duration;
        let ready = e.ready() && dur > 0.0;
        let busy = e.busy;
        let (sf, ef, pf) = (
            timeline::time_to_frac(e.start, dur),
            timeline::time_to_frac(e.end, dur),
            timeline::time_to_frac(e.playhead, dur),
        );
        let name = fmt::stem(&e.clip.file_name).to_string();
        let info = format!(
            "{}p{} · {} · {}",
            e.clip.height,
            e.clip.fps.round() as u32,
            fmt::size(e.clip.size),
            fmt::time_whole(dur)
        );

        // ------------------------------------------------------ preview
        // The preview is the clip's own shape, as wide as the window allows, so
        // there are no side bars unless the clip itself has an odd resolution.
        let (cw, ch) = match e.probe.as_ref() {
            Some(p) if p.width > 0 && p.height > 0 => (p.width, p.height),
            _ if e.clip.width > 0 && e.clip.height > 0 => (e.clip.width, e.clip.height),
            _ => (16, 9),
        };
        let aspect = (cw as f32 / ch as f32).clamp(0.4, 3.0);
        let col_w = (self.avail_w.min(652.0)).max(200.0);
        // Everything below the preview takes about this much height.
        const BELOW_PREVIEW: f32 = 350.0;
        let ph = (col_w / aspect).min((self.view_h - BELOW_PREVIEW).max(120.0)).max(120.0);
        let pw = (ph * aspect).min(col_w);
        let mut view = div()
            .id("preview")
            .relative()
            .flex_none()
            .mx_auto()
            .w(px(pw))
            .h(px(ph))
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(c(LINE))
            .bg(c(PLACEHOLDER))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(e) = this.editor.as_mut() {
                    e.toggle_play();
                }
                cx.notify();
            }));
        if e.frame.is_none() {
            view = view.child(crate::widgets::missing_media(44.));
        }
        if let Some(f) = e.frame.clone() {
            view = view.child(
                img(f)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(9.))
                    .object_fit(ObjectFit::Contain),
            );
        }
        view = view
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .top(px(8.))
                    .text_size(px(11.))
                    .text_color(ca(0xffffff, 0x99))
                    .child(e.clip.game.clone()),
            )
            .child(
                div()
                    .absolute()
                    .right(px(8.))
                    .bottom(px(8.))
                    .px(px(7.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(ca(0x000000, 0xbb))
                    .text_size(px(11.))
                    .child(format!("{} / {}", fmt::time_tenths(e.playhead), fmt::time_whole(dur))),
            );
        if !e.playing {
            view = view.child(
                div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(
                    div()
                        .size(px(52.))
                        .rounded(px(26.))
                        .bg(ca(0x000000, 0xaa))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            canvas(
                                |_, _, _| {},
                                |b, _, window, _| {
                                    let mut p = PathBuilder::fill();
                                    let (x, y) = (b.origin.x, b.origin.y);
                                    p.move_to(point(x, y));
                                    p.line_to(point(x + px(18.), y + px(10.)));
                                    p.line_to(point(x, y + px(20.)));
                                    p.close();
                                    if let Ok(path) = p.build() {
                                        window.paint_path(path, gpui::white());
                                    }
                                },
                            )
                            .w(px(18.))
                            .h(px(20.))
                            .ml(px(3.)),
                        ),
                ),
            );
        }

        // ------------------------------------------------------ timeline
        let mut strip = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .rounded(px(8.))
            .overflow_hidden()
            .border_1()
            .border_color(c(LINE));
        let last_cell = e.strip.len().saturating_sub(1);
        for (idx, cell) in e.strip.iter().enumerate() {
            let first = idx == 0;
            let last = idx == last_cell;
            let mut d = div()
                .flex_1()
                .h_full()
                .when(first, |d| d.rounded_l(px(7.)))
                .when(last, |d| d.rounded_r(px(7.)))
                .bg(c(PLACEHOLDER))
                .opacity(if cell.is_some() { 1.0 } else { 0.5 });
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
        let grip = || div().w(px(2.)).h(px(16.)).rounded(px(1.)).bg(ca(0xffffff, 0x99));
        let drag_start = matches!(e.drag, Some((timeline::Grab::Start, _)));
        let drag_end = matches!(e.drag, Some((timeline::Grab::End, _)));
        let timeline_inner = div()
            .relative()
            .h(px(54.))
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .child(strip)
            .child(div().absolute().top_0().bottom_0().left_0().w(relative(sf)).bg(ca(0, 0x99)).rounded_l(px(8.)))
            .child(div().absolute().top_0().bottom_0().right_0().w(relative(1.0 - ef)).bg(ca(0, 0x99)).rounded_r(px(8.)))
            .child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .bottom(px(-2.))
                    .left(relative(sf))
                    .w(relative((ef - sf).max(0.0)))
                    .border_t_2()
                    .border_b_2()
                    .border_color(c(TRIM_EDGE)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .bottom(px(-2.))
                    .left(relative(sf))
                    .ml(px(-14.))
                    .w(px(14.))
                    .rounded_l(px(7.))
                    .bg(c(if drag_start { TRIM_HANDLE_HI } else { TRIM_HANDLE }))
                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(grip()),
            )
            .child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .bottom(px(-2.))
                    .left(relative(ef))
                    .w(px(14.))
                    .rounded_r(px(7.))
                    .bg(c(if drag_end { TRIM_HANDLE_HI } else { TRIM_HANDLE }))
                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(grip()),
            )
            .child(
                div()
                    .absolute()
                    .top(px(-6.))
                    .bottom(px(-6.))
                    .left(relative(pf))
                    .ml(px(-1.))
                    .w(px(2.))
                    .rounded(px(1.))
                    .bg(gpui::white())
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(-4.))
                            .w(px(10.))
                            .h(px(6.))
                            .rounded_t(px(2.))
                            .rounded_b(px(5.))
                            .bg(gpui::white()),
                    ),
            );
        // The handles stick out past the strip (and past it entirely at 0 and
        // at the end), so the clickable area is bigger than the strip itself.
        // Margin and padding cancel out: the strip sits where it always did.
        let timeline_el = div()
            .id("timeline")
            .mx(px(-8.))
            .mt(px(8.))
            .px(px(16.))
            .py(px(6.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if let Some(e) = this.editor.as_mut() {
                        let b = e.bounds.get();
                        e.press(f32::from(ev.position.x - b.origin.x), f32::from(b.size.width));
                        cx.notify();
                    }
                }),
            )
            .child(timeline_inner);

        let mut ticks = div().relative().h(px(14.)).mx(px(8.)).text_size(px(10.5)).text_color(c(DIM));
        if ready {
            let step = tick_step(dur);
            let mut t = 0.0;
            while t <= dur + 1e-6 {
                ticks = ticks.child(
                    div()
                        .absolute()
                        .left(relative(timeline::time_to_frac(t, dur)))
                        .ml(px(-14.))
                        .w(px(28.))
                        .flex()
                        .justify_center()
                        .child(fmt::time_whole(t)),
                );
                t += step;
            }
        }

        // ------------------------------------------------------ numbers
        let cell = |label: &str, value: String| {
            div()
                .flex_1()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(8.))
                .bg(c(BOX))
                .border_1()
                .border_color(c(BOX_EDGE))
                .child(div().text_size(px(10.5)).text_color(c(DIM)).child(label.to_uppercase()))
                .child(div().child(value))
        };
        let info_row = div()
            .flex()
            .gap(px(8.))
            .mt(px(10.))
            .child(cell("Start", fmt::time_tenths(e.start)))
            .child(cell("End", fmt::time_tenths(e.end)))
            .child(cell("Length", fmt::time_tenths(e.len())));

        let est = e.est_size();
        let fits = e.fits();
        let tag: AnyElement = if fits {
            div().ml_auto().text_color(c(TEXT)).child("Fits Discord as-is").into_any_element()
        } else {
            button("discord-trim", "Trim + compress for Discord", Kind::Normal, busy.is_none() && ready)
                .ml_auto()
                .py(px(3.))
                .on_click(cx.listener(|this, _, _, cx| this.editor_save(SaveKind::Discord, cx)))
                .into_any_element()
        };
        let fit_row = div()
            .mt(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .bg(c(BOX))
            .border_1()
            .border_color(c(BOX_EDGE))
            .text_size(px(12.5))
            .text_color(c(DIM))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child("Trimmed size ≈")
                    .child(div().text_color(c(TEXT)).child(fmt::size(est))),
            )
            .child(tag);

        // ------------------------------------------------------ footer
        let label = |kind: SaveKind, idle: &str| {
            if busy == Some(kind) { "Saving…".to_string() } else { idle.to_string() }
        };
        let can = ready && busy.is_none();
        let footer = div()
            .w_full()
            .flex_none()
            .mt(px(10.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(c(DIM))
                    .child("Space play · I / O trim · ←→ nudge"),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        button("ed-cancel", "Cancel", Kind::Normal, busy.is_none()).px(px(10.)).py(px(5.)).text_size(px(12.))
                            .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))),
                    )
                    .child(
                        button("ed-copy", &label(SaveKind::Copy, "Save as copy"), Kind::Normal, can).px(px(10.)).py(px(5.)).text_size(px(12.))
                            .on_click(cx.listener(|this, _, _, cx| this.editor_save(SaveKind::Copy, cx))),
                    )
                    .child(
                        button("ed-save", &label(SaveKind::Replace, "Save"), Kind::Light, can).px(px(10.)).py(px(5.)).text_size(px(12.))
                            .on_click(cx.listener(|this, _, _, cx| this.editor_save(SaveKind::Replace, cx))),
                    ),
            );

        let back = div()
            .id("ed-close")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .text_size(px(12.5))
            .text_color(c(DIM))
            .cursor_pointer()
            .hover(|s| s.bg(ca(0xffffff, 0x10)).text_color(c(TEXT)))
            .child("← Clips")
            .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx)));

        let drag = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |ev, window, _| {
                if cfg!(target_os = "macos") && ev.click_count == 2 {
                    window.titlebar_double_click();
                }
            })
            .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(name))
            .child(div().ml_auto().flex_none().text_size(px(12.)).text_color(c(DIM)).child(info));

        let bar = div()
            .h(px(TITLEBAR_H))
            .flex_none()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(c(LINE))
            .child(div().flex_none().pl(titlebar_left_pad(window)).child(back))
            .child(drag)
            .children(window_controls(window));

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(680.))
                    .mx_auto()
                    .px(px(14.))
                    .pt(px(12.))
                    .pb(px(14.))
                    .child(view)
                    .child(timeline_el)
                    .child(ticks)
                    .child(info_row)
                    .child(fit_row)
                    .child(
                        div()
                            .flex_none()
                            .mt(px(8.))
                            .text_size(px(11.))
                            .text_color(c(DIM))
                            .child("The start snaps back to the previous keyframe (a whole second), which is what makes trimming lossless and instant. The preview has no sound."),
                    )
                    .child(footer),
            )
            .into_any_element()
    }
}

/// A readable tick spacing for the ruler (about 5-8 labels).
pub fn tick_step(duration: f64) -> f64 {
    const STEPS: [f64; 8] = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0];
    STEPS.into_iter().find(|s| duration / s <= 8.0).unwrap_or(300.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks() {
        assert_eq!(tick_step(58.0), 10.0);
        assert_eq!(tick_step(8.0), 1.0);
        assert_eq!(tick_step(300.0), 60.0);
    }
}
