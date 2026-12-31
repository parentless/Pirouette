//! The sidebar: brand, search, the switch between clips and screenshots, games
//! with their sliding highlight, the recorder's status, Settings and the bin.
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, FontWeight, MouseButton, MouseDownEvent, SharedString, Window, WindowControlArea, div, px,
};

use pirouette_core::settings::AudioTrouble;

use crate::anim::Tween;
use crate::app::{PirouetteApp, Tab};
use crate::fmt;
use crate::gfx::{self, Kind};
use crate::icons::Icon;
use crate::library;
use crate::theme::*;
use crate::trouble;
use crate::widgets::{Tnum, tile};

pub const SIDE_W: f32 = 182.0;
pub const SIDE_NARROW_W: f32 = 58.0;
/// Below this window width the sidebar shows icons only.
pub const NARROW_BELOW: f32 = 600.0;
const ROW_H: f32 = 36.0;
const ROW_STEP: f32 = ROW_H + 2.0;
/// The switch between clips and screenshots: its two sides, one with a longer
/// name, or one above the other with icons only.
const SWITCH_W: [f32; 2] = [55.0, 99.0];
const SWITCH_H: f32 = 28.0;
const SWITCH_NARROW_W: f32 = 34.0;

pub fn double_click_zooms(ev: &MouseDownEvent, window: &mut Window, _: &mut App) {
    if cfg!(target_os = "macos") && ev.click_count == 2 {
        window.titlebar_double_click();
    }
}

/// A small tooltip.
pub struct Tip {
    text: SharedString,
    color: u32,
}

impl Tip {
    pub fn note(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), color: SOFT }
    }

    pub fn warn(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), color: WARN }
    }
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(260.))
            .px(px(9.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(c(MENU))
            .border_1()
            .border_color(c(MENU_EDGE))
            .text_size(px(12.))
            .text_color(c(self.color))
            .child(self.text.clone())
    }
}

impl PirouetteApp {
    /// Where the filter highlight belongs, as a row number.
    fn filter_row(&self) -> usize {
        let (games, filter) = self.side_games();
        games.iter().position(|(g, _)| g.eq_ignore_ascii_case(filter)).map_or(0, |i| i + 1)
    }

    /// The games of the clips or of the screenshots, and the one that's picked.
    fn side_games(&self) -> (&[(String, usize)], &str) {
        match self.side {
            Tab::Shots => (&self.shots.games, &self.shots.game),
            _ => (&self.games, &self.filter),
        }
    }

    /// Slide the highlight to the clicked row and spread its dots.
    fn slide_pill(&mut self, row: usize) {
        let now = Instant::now();
        self.nav_pill.retarget(now, row as f32, Duration::from_millis(260));
        self.pill_spread = Tween::new(0.0, 1.0, Duration::from_millis(300), now);
    }

    fn pick_filter(&mut self, row: usize, name: &str, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.busy.is_some()) {
            return; // saving
        }
        self.go_hover.clear();
        let elsewhere = self.tab != self.side || self.editor.is_some();
        let same = self.side_games().1 == name;
        if self.editor.is_some() {
            self.close_editor(cx);
        }
        self.close_menu(false, cx);
        self.close_tray(cx);
        self.tab = self.side;
        if elsewhere || !same {
            self.slide_pill(row);
        }
        self.set_filter(name, cx);
        cx.notify();
    }

    /// Clips or screenshots. Everything below it is about the one that's on.
    fn render_side_switch(&mut self, now: Instant, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let (narrow, at) = (self.narrow, self.slide("side", now));
        if !self.slides["side"].done(now) {
            window.request_animation_frame();
        }
        let highlight = gfx::fill(Kind::Segment, 6.).absolute().h(px(SWITCH_H));
        let highlight = if narrow {
            highlight.left(px(3.)).top(px(3. + SWITCH_H * at)).w(px(SWITCH_NARROW_W))
        } else {
            highlight.top(px(3.)).left(px(3. + SWITCH_W[0] * at)).w(px(SWITCH_W[0] + (SWITCH_W[1] - SWITCH_W[0]) * at))
        };
        let mut switch = div()
            .relative()
            .flex_none()
            .flex()
            .when(narrow, |d| d.flex_col())
            .mb(px(10.))
            .p(px(3.))
            .rounded(px(8.))
            .bg(c(FIELD))
            .child(div().absolute().top_0().left_0().size_full().rounded(px(8.)).border_1().border_color(c(EDGE)))
            .child(highlight);
        for (i, (side, icon, name)) in [(Tab::Clips, Icon::Play, "Clips"), (Tab::Shots, Icon::Camera, "Screenshots")].into_iter().enumerate() {
            let on = self.side == side;
            let color = if on { TEXT } else { DIM };
            switch = switch.child(
                div()
                    .id(("side", i))
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(if narrow { SWITCH_NARROW_W } else { SWITCH_W[i] }))
                    .h(px(SWITCH_H))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(color))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(TEXT)))
                    .map(|d| match narrow {
                        true => d.child(gfx::icon(icon, color)).tooltip(move |_, cx| cx.new(|_| Tip::note(name)).into()),
                        false => d.child(name),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.show_side(side, cx))),
            );
        }
        switch
    }

    pub fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = self.narrow;
        self.search.update(cx, |s, _| s.narrow = narrow);
        let now = Instant::now();
        let on_page = self.tab == Tab::Settings && self.editor.is_none();

        // Highlight positions. Anything but a click (a game vanishing) jumps.
        let row = self.filter_row();
        if self.nav_pill.target() != row as f32 {
            self.nav_pill = Tween::at(row as f32);
        }
        let shade = if on_page { 1.0 } else { 0.0 };
        if self.settings_fade.target() != shade {
            self.settings_fade.retarget(now, shade, Duration::from_millis(150));
        }
        if ![self.nav_pill, self.pill_spread, self.settings_fade].iter().all(|t| t.done(now)) {
            window.request_animation_frame();
        }
        // Not for those who don't want screenshots and have none.
        let two = self.config.screenshots || !self.shots.found.is_empty() || self.side == Tab::Shots;
        let switch = two.then(|| self.render_side_switch(now, window, cx));

        let brand = div()
            .id("brand")
            .flex_none()
            .h(px(46.))
            .flex()
            .items_center()
            .gap(px(9.))
            .pl(px(if narrow { 8. } else { 6. }))
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(13.5))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, double_click_zooms)
            .child(gfx::logo())
            .when(!narrow, |d| d.child("Pirouette"));

        let all = if self.side == Tab::Shots { self.shots.found.len() } else { self.clips.len() };
        let mut entries: Vec<(String, SharedString, Icon, usize)> =
            vec![(library::ALL.into(), if two { "All games" } else { "All clips" }.into(), Icon::Grid, all)];
        for (g, n) in self.side_games().0 {
            let label = if g.eq_ignore_ascii_case("Apex Legends") { "Apex".to_string() } else { fmt::game(g) };
            entries.push((g.clone(), label.into(), Icon::for_game(g), *n));
        }

        let mut nav = div().relative().flex().flex_col().gap(px(2.));
        if !on_page {
            let step = (self.pill_spread.value(now) * gfx::PILL_STEPS as f32).round() as u8;
            nav = nav.child(
                gfx::fill(Kind::Pill(step), 7.)
                    .absolute()
                    .left_0()
                    .top(px(self.nav_pill.value(now) * ROW_STEP))
                    .w_full()
                    .h(px(ROW_H)),
            );
        }
        for (i, (name, label, icon, count)) in entries.into_iter().enumerate() {
            let on = !on_page && i == row;
            nav = nav.child(
                nav_row(("nav", i), icon, label, on, narrow)
                    .when(!narrow, |d| d.child(nav_count(count, on)))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_filter(i, &name, cx))),
            );
        }

        // Settings has a highlight of its own, which only fades.
        let settings = div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .opacity(self.settings_fade.value(now))
                    .child(gfx::fill(Kind::Pill(gfx::PILL_STEPS), 7.).size_full()),
            )
            .child(
                nav_row("set-row", Icon::Gear, "Settings".into(), on_page, narrow)
                    .on_click(cx.listener(|this, _, _, cx| this.show_settings(cx))),
            );
        let bin = self.render_bin(narrow, cx);
        let last = div().flex_none().flex().gap(px(2.));
        let last = if narrow { last.flex_col().child(bin).child(settings.flex_none()) } else { last.child(settings).child(bin) };

        div()
            .flex_none()
            .w(px(if narrow { SIDE_NARROW_W } else { SIDE_W }))
            .h_full()
            .flex()
            .flex_col()
            .bg(c(SIDE))
            .px(px(if narrow { 9. } else { 11. }))
            .pb(px(11.))
            .child(brand)
            .child(div().flex_none().mt(px(4.)).mb(px(if two { 10. } else { 14. })).child(self.search.clone()))
            .children(switch)
            .child(div().id("nav-scroll").flex_1().min_h_0().overflow_y_scroll().child(nav))
            .child(self.render_status(cx))
            .child(last)
    }

    /// (recording, text, sound that isn't recorded)
    pub fn status_line(&self) -> (bool, String, Vec<AudioTrouble>) {
        match &self.status {
            Some(s) if s.waiting() => (false, s.video.clone(), s.audio_troubles.clone()),
            Some(s) => (true, format!("Buffering · {} s", s.replay_seconds), s.audio_troubles.clone()),
            _ => (false, "Recorder not running".into(), Vec::new()),
        }
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let (running, text, troubles) = self.status_line();
        let warn = !troubles.is_empty();
        let sign = || div().flex_none().child(gfx::icon(Icon::Warn, WARN));
        let dot = div()
            .flex_none()
            .w(px(24.))
            .h(px(18.))
            .flex()
            .items_center()
            .justify_center()
            // Without room for words, the sign takes the dot's place.
            .child(if warn && self.narrow {
                sign()
            } else {
                div().size(px(6.)).rounded_full().bg(c(if running { RED } else { DIM }))
            });
        let body = div()
            .id("status")
            .flex_none()
            .mb(px(4.))
            .h(px(30.))
            .px(px(if self.narrow { 8. } else { 6. }))
            .rounded(px(7.))
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(12.))
            .text_color(c(DIM))
            .tnum()
            .child(dot)
            .when(!self.narrow, |d| d.child(div().flex_1().min_w_0().truncate().child(text)));
        if !warn {
            return body.into_any_element();
        }
        let tip: SharedString = trouble::tip(&troubles).into();
        body.cursor_pointer()
            .hover(|s| s.bg(ca(0xffffff, 0x08)).text_color(c(TEXT)))
            .tooltip(move |_, cx| cx.new(|_| Tip::warn(tip.clone())).into())
            .when(!self.narrow, |d| d.child(sign()))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_help(cx)))
            .into_any_element()
    }
}

/// How many files a row stands for.
fn nav_count(n: usize, on: bool) -> gpui::Div {
    div().ml_auto().flex_none().text_size(px(11.5)).text_color(c(if on { 0xd8a9ab } else { DIM })).tnum().child(n.to_string())
}

fn nav_row(
    id: impl Into<gpui::ElementId>,
    icon: Icon,
    label: SharedString,
    on: bool,
    narrow: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .relative()
        .flex()
        .items_center()
        .w_full()
        .h(px(ROW_H))
        .pl(px(if narrow { 8. } else { 6. }))
        .pr(px(if narrow { 8. } else { 10. }))
        .rounded(px(7.))
        .cursor_pointer()
        .text_color(c(if on { TEXT } else { SOFT }))
        .when(!on, |d| d.hover(|s| s.text_color(c(TEXT)).bg(ca(0xffffff, 0x08))))
        .child(tile(icon, 24.))
        .when(!narrow, |d| d.child(div().min_w_0().ml(px(10.)).mr(px(8.)).truncate().child(label)))
}
