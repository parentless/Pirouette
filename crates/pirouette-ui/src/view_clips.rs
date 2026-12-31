//! Clips: the hero and a virtualised grid of cards, in one scrolling list.
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, ListOffset, MouseButton, MouseDownEvent, ObjectFit, SharedString,
    StyledImage, Window, canvas, div, img, list, px,
};
use pirouette_core::clips::ClipInfo;

use crate::anim::{self, Tween};
use crate::app::{Act, PirouetteApp, Tab, ThumbState};
use crate::fmt;
use crate::gfx;
use crate::hero::{ART_H, HERO_H, Source};
use crate::icons::Icon;
use crate::library::{self, Cell, GAP_X, GAP_Y};
use crate::theme::*;
use crate::view_side::Tip;
use crate::widgets::{Look, Tnum, action, bar, length_badge};

pub const PAD: f32 = 26.0;

/// Card entrance delays on first show, ms.
const DELAYS: [u64; 7] = [260, 300, 335, 365, 390, 410, 420];

pub fn recent(t: Option<Instant>, ms: u64) -> bool {
    t.is_some_and(|t| t.elapsed() < Duration::from_millis(ms))
}

impl PirouetteApp {
    /// The clip the hero shows: the selected one if listed, else the first.
    pub fn hero_clip(&self) -> Option<&ClipInfo> {
        let pos = self.focused_pos().unwrap_or(0);
        self.visible.get(pos).map(|&i| &self.clips[i])
    }

    /// Near enough the top that nothing clickable is under the drag strip.
    pub fn clips_at_top(&self) -> bool {
        let top = self.list.logical_scroll_top();
        // Without a hero, the heading and its switch are right under the strip.
        let room = if self.visible.is_empty() { 0. } else { 170. };
        self.cells.is_empty() || (top.item_ix == 0 && top.offset_in_item <= px(room))
    }

    /// How far a red button's dots are pushed right now.
    pub fn go_value(&self, id: &'static str, window: &mut Window) -> f32 {
        let now = Instant::now();
        let Some(t) = self.go_hover.get(id) else { return 0.0 };
        if !t.done(now) {
            window.request_animation_frame();
        }
        t.value(now)
    }

    pub fn set_go_hover(&mut self, id: &'static str, over: bool, cx: &mut Context<Self>) {
        self.go_hover
            .entry(id)
            .or_insert_with(|| Tween::gentle(0.0))
            .retarget(Instant::now(), if over { 1.0 } else { 0.0 }, Duration::from_millis(420));
        cx.notify();
    }

    /// Keep the list's items in step with the number of rows and their height.
    fn sync_list(&mut self) {
        let rows = self.cells.len().div_ceil(self.cols);
        let shape = (rows, self.cols, self.main_w.to_bits());
        match self.list_shape {
            None => self.list.reset(rows + 1),
            Some(old) if old != shape => {
                let top = self.list.logical_scroll_top();
                self.list.splice(0..self.list.item_count(), rows + 1);
                self.list.scroll_to(top);
            }
            _ => {}
        }
        self.list_shape = Some(shape);
        if let Some(jump) = self.reveal.take() {
            let Some(pos) = self.picked_cell(Tab::Clips) else { return };
            let row = pos / self.cols;
            if row == 0 {
                self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
            } else if jump {
                self.list.scroll_to(ListOffset { item_ix: row + 1, offset_in_item: px(0.) });
            } else {
                self.list.scroll_to_reveal_item(row + 1);
            }
        }
    }

    pub fn render_clips(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.cols = library::columns(self.main_w - 2.0 * PAD);
        self.sync_list();
        // Picture and buttons live on the view, not in the list's items, so
        // they keep moving even while item 0 is scrolled out.
        if let Some(c) = self.hero_clip() {
            let src = Source { path: c.path.clone(), modified: c.modified, size: c.size };
            self.sync_hero(src, window, cx);
        }
        let go = self.go_value("hero-play", window);
        let deleted = self.deleted_slide(window);
        // Cards are built while the list is borrowed, so they can't ask it.
        let top = self.list.logical_scroll_top();
        self.list_still = top.item_ix == 0 && top.offset_in_item == px(0.);
        let state = self.list.clone();
        list(state, cx.processor(move |this, ix: usize, _, cx| {
            if ix == 0 { this.render_top(go, deleted, cx) } else { this.render_row(ix - 1, cx) }
        }))
        .flex_1()
        .min_h_0()
        .w_full()
    }

    /// Item 0: hero, heading and, when there is nothing to list, why.
    fn render_top(&mut self, go: f32, deleted: f32, cx: &mut Context<Self>) -> AnyElement {
        let heading: SharedString = if !self.query.is_empty() {
            format!("Results for “{}”", self.query).into()
        } else if self.filter == library::ALL {
            "Recent clips".into()
        } else {
            fmt::game(&self.filter).into()
        };
        let hero = self.hero_clip().cloned();
        let has_hero = hero.is_some();
        let mut top = div().w_full().flex().flex_col();
        if let Some(clip) = hero {
            top = top.child(self.render_hero(&clip, go, cx));
        }
        top = top.child(
            div()
                .mt(px(if has_hero { 24. } else { 46. }))
                .mb(px(11.))
                .mx(px(PAD))
                .h(px(22.))
                .flex()
                .items_center()
                .gap(px(20.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(15.5))
                        .line_height(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(heading),
                )
                .children(self.deleted_switch(deleted, cx)),
        );
        if self.cells.is_empty() {
            let msg = if !self.loaded {
                "Loading clips…"
            } else if self.clips.is_empty() {
                "No clips yet. Press your save hotkey while a game is running."
            } else if !self.query.is_empty() {
                "No clips match. Try a clip name or a game."
            } else {
                "No clips for this game."
            };
            top = top.child(div().px(px(PAD)).py(px(4.)).text_color(c(DIM)).child(msg));
        }
        top.into_any_element()
    }

    fn render_hero(&mut self, clip: &ClipInfo, go: f32, cx: &mut Context<Self>) -> AnyElement {
        let path = clip.path.clone();
        let frame = self.hero.shown.as_ref().map(|f| (f.img.clone(), f.buf.width, f.buf.height));
        let art = div().absolute().top_0().left_0().w_full().h(px(ART_H)).overflow_hidden().child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    if let Some((img, w, h)) = &frame {
                        gfx::paint_exact(window, b.origin, *w, *h, Default::default(), img.clone());
                    }
                },
            )
            .size_full(),
        );
        let art = art.when(self.hero.shown.is_some() && self.hero.missing, |d| {
            d.child(crate::widgets::missing_media(44.))
        });

        let first = self.visible.first().is_some_and(|&i| self.clips[i].path == path);
        let kicker = if first && self.query.is_empty() {
            if self.filter == library::ALL { "Latest clip".to_string() } else { format!("Latest in {}", fmt::game(&clip.game)) }
        } else {
            let when = fmt::stamp(clip.taken);
            let game = fmt::game(&clip.game);
            if when.is_empty() { game } else { format!("{game} · {when}") }
        };

        let job = self.jobs.get(&path).map(|j| (j.shown, j.note.clone()));
        let fits = self.fits(clip.size);
        let limit = self.limit();
        let (progress, meter) = match &job {
            Some((shown, note)) => (Some(*shown), compressing(*shown, note.as_deref())),
            None => (
                None,
                format!(
                    "{}  ·  {}",
                    fmt::time_whole(clip.duration_secs),
                    fmt::size(clip.size)
                ),
            ),
        };

        let (play, edit, comp) = (path.clone(), path.clone(), path.clone());
        let mut buttons = div()
            .flex()
            .gap(px(9.))
            .child(
                action("hero-play", "Play", Some(Icon::Play), Look::Go(go), true, false)
                    .on_hover(cx.listener(|this, over: &bool, _, cx| this.set_go_hover("hero-play", *over, cx)))
                    .on_click(cx.listener(move |this, _, _, cx| this.run_act(Act::Play, play.clone(), cx))),
            )
            .child(
                action("hero-edit", "Edit", Some(Icon::Cut), Look::Mid, true, false)
                    .on_click(cx.listener(move |this, _, _, cx| this.run_act(Act::Edit, edit.clone(), cx))),
            );
        if job.is_some() {
            buttons = buttons.child(
                action("hero-cancel", "Cancel", None, Look::Quiet, true, false)
                    .on_click(cx.listener(move |this, _, _, _| this.cancel_compress(&comp))),
            );
        } else if !self.narrow {
            let b = action("hero-compress", "Compress", Some(Icon::Shrink), Look::Quiet, !fits, false);
            buttons = buttons.child(if fits {
                b.tooltip(move |_, cx| cx.new(|_| Tip::note(format!("Already under {limit}"))).into())
            } else {
                b.on_click(cx.listener(move |this, _, _, cx| this.run_act(Act::Compress, comp.clone(), cx)))
            });
        }

        let kick = div().text_color(c(SOFT)).text_size(px(12.5)).truncate().child(kicker);
        let title = div()
            .w_full()
            .text_size(px(27.))
            .line_height(px(34.))
            .font_weight(FontWeight::BOLD)
            .truncate()
            .child(fmt::stem(&clip.file_name).to_string());
        let meter = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .mt(px(5.))
            .mb(px(15.))
            .text_color(c(SOFT))
            .text_size(px(12.5))
            .whitespace_nowrap()
            .tnum()
            // Compressing, so there's something to wait for.
            .when_some(progress, |d, p| {
                d.child(div().flex_none().w(px(if self.narrow { 90. } else { 150. })).child(bar(p)))
            })
            .child(div().min_w_0().truncate().child(meter));

        let text = div().absolute().left(px(PAD)).right(px(PAD)).bottom_0().flex().flex_col();
        let text: AnyElement = if recent(self.entrance.first_at, 900) {
            text.child(anim::enter(kick, "intro-kick", 100, 400, 8.0))
                .child(anim::enter(title, "intro-title", 100, 500, 14.0))
                .child(anim::enter(meter, "intro-meter", 170, 420, 8.0))
                .child(anim::enter(buttons, "intro-buttons", 210, 420, 6.0))
                .into_any_element()
        } else {
            let text = text.child(kick).child(title).child(meter).child(buttons);
            if recent(self.entrance.epoch_at, 300) {
                anim::enter(text, ("hero-fade", self.entrance.epoch as usize), 0, 160, 0.0).into_any_element()
            } else {
                text.into_any_element()
            }
        };

        div().relative().flex_none().w_full().h(px(HERO_H)).child(art).child(text).into_any_element()
    }

    fn render_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let cols = self.cols;
        let cw = library::card_width(self.main_w - 2.0 * PAD, cols).floor();
        let ch = library::card_height(cw);
        let last = (row + 1) * cols >= self.cells.len();
        let mut line = div().flex().items_start().gap(px(GAP_X)).px(px(PAD)).w_full().h(px(ch + if last { 24. } else { GAP_Y }));
        for col in 0..cols {
            let pos = row * cols + col;
            let Some(&cell) = self.cells.get(pos) else { break };
            line = line.child(match cell {
                Cell::Live(i) => {
                    let clip = self.clips[i].clone();
                    self.render_card(pos, &clip, cw, ch, cx)
                }
                Cell::Gone(i) => self.render_gone_card(pos, i, cw, ch, cx),
            });
        }
        line.into_any_element()
    }

    /// The clip's picture, or a sign that there's none (yet). Fills its parent.
    pub fn thumb_picture(&self, path: &Path, grey: bool) -> AnyElement {
        match self.thumbs.get(path).map(|t| &t.state) {
            Some(ThumbState::Ready(i)) => {
                img(i.clone()).absolute().top_0().left_0().size_full().rounded(px(7.)).object_fit(ObjectFit::Cover).grayscale(grey).into_any_element()
            }
            _ => crate::widgets::missing_media(30.).into_any_element(),
        }
    }

    fn render_card(&mut self, pos: usize, clip: &ClipInfo, cw: f32, ch: f32, cx: &mut Context<Self>) -> AnyElement {
        self.want_thumb(clip, &clip.path);
        let path = clip.path.clone();
        let selected = self.selected.as_ref() == Some(&path);
        let job = self.jobs.get(&path).map(|j| (j.shown, j.note.clone()));
        let group: SharedString = format!("card-{pos}").into();
        let th = (cw * 9.0 / 16.0).round();

        let mut thumb = div().relative().flex_none().w_full().h(px(th)).rounded(px(7.)).bg(c(FIELD)).child(self.thumb_picture(&path, false));
        let mut outline = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(7.))
            .group_hover(group.clone(), |s| s.bg(ca(0xffffff, 0x12)));
        outline = if selected {
            outline.border(px(1.5)).border_color(c(RED))
        } else {
            outline.border_1().border_color(ca(0xffffff, 0x12))
        };
        thumb = thumb.child(outline).child(length_badge(fmt::time_whole(clip.duration_secs)));
        if job.is_some() {
            let p = path.clone();
            thumb = thumb.child(
                div()
                    .id(("cancel", pos))
                    .cursor_pointer()
                    .absolute()
                    .top(px(6.))
                    .right(px(6.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .bg(ca(0x0b0607, 0xd9))
                    .text_size(px(11.))
                    .hover(|s| s.bg(c(0x0b0607)))
                    .child("Cancel")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.cancel_compress(&p);
                    })),
            );
        }

        // Only a clip being compressed has a bar.
        let (progress, sub): (Option<f32>, AnyElement) = match &job {
            Some((shown, note)) => (Some(*shown), compressing(*shown, note.as_deref()).into_any_element()),
            None => {
                let when = fmt::stamp(clip.taken);
                let when = if when.is_empty() { fmt::game(&clip.game) } else { when };
                // Copies made by Compress stand out a little.
                let made = self.discord_ok.contains(&path);
                (
                    None,
                    div()
                        .flex()
                        .child(div().flex_none().when(made, |d| d.text_color(c(TEXT))).child(fmt::size(clip.size)))
                        .child(div().min_w_0().truncate().child(format!("  ·  {when}")))
                        .into_any_element(),
                )
            }
        };

        let (p_click, p_menu) = (path.clone(), path.clone());
        let mut card = div()
            .id(("card", pos))
            .cursor_pointer()
            .group(group)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .w(px(cw))
            .h(px(ch))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.select(p_click.clone());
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
            .child(div().flex_none().mt(px(5.)).h(px(4.)).children(progress.map(bar)))
            .child(
                div()
                    .mt(px(4.))
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(fmt::stem(&clip.file_name).to_string()),
            )
            .child(div().text_size(px(12.)).line_height(px(17.)).text_color(c(DIM)).tnum().whitespace_nowrap().overflow_hidden().child(sub));

        if selected {
            let cell = self.sel_bounds.clone();
            card = card.child(
                canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full(),
            );
        }

        card = self.draggable(card, &path);

        // Entrance: staggered rise on first show, quick fade on filter change
        // or for a clip that just appeared. Never once scrolled.
        let still = self.list_still;
        if still && recent(self.entrance.first_at, 900) {
            let delay = DELAYS[pos.min(DELAYS.len() - 1)];
            anim::enter(card, ("card-in", pos), delay, 420, 10.0).into_any_element()
        } else if still && recent(self.entrance.epoch_at, 300) {
            anim::enter(card, ("card-fade", self.entrance.epoch as usize * 4096 + pos), 0, 160, 0.0).into_any_element()
        } else if recent(self.fresh.get(&path).copied(), 400) {
            anim::enter(card, ("card-new", pos), 0, 150, 0.0).into_any_element()
        } else {
            card.into_any_element()
        }
    }
}

fn compressing(shown: f32, note: Option<&str>) -> String {
    let base = format!("Compressing {}%", (shown.clamp(0.0, 1.0) * 100.0).round() as u32);
    match note {
        Some(n) => format!("{base} · {n}"),
        None => base,
    }
}

const _: () = assert!(HERO_H > ART_H);
