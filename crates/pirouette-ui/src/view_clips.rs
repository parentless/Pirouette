//! The Clips tab: filter chips and a virtualised card grid.
use std::ops::Range;
use std::time::Duration;

use pirouette_core::clips::ClipInfo;
use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent, ObjectFit, StyledImage, canvas,
    div, img, linear_color_stop, linear_gradient, px, uniform_list,
};

use crate::anim;
use crate::app::{Act, PirouetteApp, ThumbState};
use crate::fmt;
use crate::library::{self, GAP, META_H};
use crate::theme::*;
use crate::widgets::{badge, chip};

impl PirouetteApp {
    pub fn render_clips(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.visible.len().div_ceil(self.cols.max(1));
        let total: usize = self.clips.len();
        let list: AnyElement = if self.visible.is_empty() {
            let msg = if !self.loaded {
                "Loading clips…"
            } else if total == 0 {
                "No clips yet. Press your save hotkey while a game is running."
            } else {
                "No clips for this game."
            };
            div().py(px(30.)).flex().justify_center().text_color(c(DIM)).child(msg).into_any_element()
        } else {
            uniform_list("clip-rows", rows, cx.processor(|this, range, _window, cx| this.render_rows(range, cx)))
                .track_scroll(self.list_scroll.clone())
                .flex_1()
                .into_any_element()
        };

        let mut chips = div().flex().flex_wrap().gap(px(6.)).mb(px(12.));
        let mut names = vec![(library::ALL.to_string(), total)];
        names.extend(self.games.iter().cloned());
        for (i, (name, n)) in names.into_iter().enumerate() {
            let active = name.eq_ignore_ascii_case(&self.filter);
            let target = name.clone();
            chips = chips.child(
                chip(("chip", i), &name, n, active)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_filter(&target, cx))),
            );
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(px(14.))
            .pt(px(14.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_baseline()
                    .mb(px(10.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(DIM))
                            .child("RECENT CLIPS"),
                    )
                    .child(div().text_size(px(12.)).text_color(c(DIM)).child("Right-click a clip for options")),
            )
            .child(chips)
            .child(list)
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let cols = self.cols.max(1);
        let cw = library::card_width(self.avail_w, cols);
        let ch = library::card_height(cw);
        let mut out = Vec::with_capacity(range.len());
        for r in range {
            let mut row = div().flex().gap(px(GAP)).h(px(ch + GAP)).w_full();
            for col in 0..cols {
                let pos = r * cols + col;
                let Some(&i) = self.visible.get(pos) else { break };
                let clip = self.clips[i].clone();
                row = row.child(self.render_card(pos, &clip, cw, ch, cx));
            }
            out.push(row.into_any_element());
        }
        out
    }

    fn render_card(&mut self, pos: usize, clip: &ClipInfo, cw: f32, ch: f32, cx: &mut Context<Self>) -> AnyElement {
        self.want_thumb(clip);
        let path = clip.path.clone();
        let selected = self.selected.as_ref() == Some(&path);
        let job = self.jobs.get(&path).map(|j| (j.shown, j.note.clone()));
        let thumb_img = match self.thumbs.get(&path).map(|t| &t.state) {
            Some(ThumbState::Ready(i)) => Some(i.clone()),
            _ => None,
        };
        let (g0, g1) = game_gradient(&clip.game);
        let ok_size = self.discord_ok.contains(&path);

        let mut thumb = div()
            .relative()
            .w_full()
            .h(px(ch - META_H))
            .rounded_t(px(9.))
            .overflow_hidden()
            .bg(linear_gradient(135., linear_color_stop(hsla(g0), 0.), linear_color_stop(hsla(g1), 1.)));
        if let Some(i) = thumb_img {
            thumb = thumb.child(
                img(i)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded_t(px(9.))
                    .object_fit(ObjectFit::Cover),
            );
        }
        thumb = thumb
            .child(div().absolute().left(px(6.)).bottom(px(6.)).child(badge(
                fmt::size(clip.size),
                if ok_size { OK } else { TEXT },
            )))
            .child(div().absolute().right(px(6.)).bottom(px(6.)).child(badge(fmt::time_whole(clip.duration_secs), TEXT)));
        if let Some((shown, _)) = &job {
            let pct = shown.clamp(0.0, 1.0);
            thumb = thumb.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .bottom_0()
                    .w(gpui::relative(pct))
                    .rounded_tl(px(9.))
                    .when(pct >= 0.98, |d| d.rounded_tr(px(9.)))
                    .bg(ca(0x2fbf71, 0x33))
                    .border_b_2()
                    .border_color(c(GREEN_HI)),
            );
            let p = path.clone();
            thumb = thumb.child(
                div()
                    .id(("cancel", pos))
                    .absolute()
                    .top(px(6.))
                    .right(px(6.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(ca(0x000000, 0xcc))
                    .text_size(px(11.))
                    .cursor_pointer()
                    .hover(|s| s.bg(ca(0x000000, 0xff)))
                    .child("Cancel")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.cancel_compress(&p);
                    })),
            );
        }

        let sub = match &job {
            Some((shown, note)) => {
                let base = format!("Compressing {}%", (shown * 100.0).round() as u32);
                match note {
                    Some(n) => format!("{base} · {n}"),
                    None => base,
                }
            }
            None => {
                let when = fmt::stamp(clip.taken);
                if when.is_empty() { clip.game.clone() } else { format!("{} · {when}", clip.game) }
            }
        };
        let meta = div()
            .h(px(META_H))
            .px(px(10.))
            .py(px(8.))
            .flex()
            .flex_col()
            .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(fmt::stem(&clip.file_name).to_string()))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(c(if job.is_some() { GREEN_HI } else { DIM }))
                    .truncate()
                    .child(sub),
            );

        let (p_click, p_menu) = (path.clone(), path.clone());
        let mut card = div()
            .id(("card", pos))
            .flex_none()
            .w(px(cw))
            .h(px(ch))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(c(PANEL))
            .border_1()
            .border_color(c(if selected { GREEN_HI } else { LINE }))
            .cursor_pointer()
            .hover(|s| s.border_color(c(if selected { GREEN_HI } else { HOVER_EDGE })))
            .active(|s| s.bg(c(RAISE)))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.selected = Some(p_click.clone());
                window.focus(&this.focus);
                if ev.click_count() >= 2 {
                    this.run_act(Act::Edit, p_click.clone(), cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.open_menu(p_menu.clone(), ev.position, true, cx);
                }),
            )
            .child(thumb)
            .child(meta);

        if selected {
            let cell = self.sel_bounds.clone();
            card = card.child(
                canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full(),
            );
        }

        // Entrance: staggered rise on first show, quick fade on filter change
        // or for a clip that just appeared. Never while scrolling.
        let now_recent = |t: Option<std::time::Instant>, ms: u64| t.is_some_and(|t| t.elapsed() < Duration::from_millis(ms));
        if now_recent(self.entrance.first_at, 800) && pos < anim::STAGGER_MAX {
            anim::enter(card, ("card-in", pos), pos as u64 * anim::STAGGER_MS, 300, 8.0).into_any_element()
        } else if now_recent(self.entrance.epoch_at, 300) {
            anim::enter(card, ("card-fade", self.entrance.epoch as usize * 4096 + pos), 0, 150, 0.0).into_any_element()
        } else if now_recent(self.fresh.get(&path).copied(), 400) {
            anim::enter(card, ("card-new", pos), 0, 150, 0.0).into_any_element()
        } else {
            card.into_any_element()
        }
    }
}
