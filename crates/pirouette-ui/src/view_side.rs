//! The sidebar: brand, search, filters with their sliding highlight, the
//! recorder's status and the Settings row.
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, FontWeight, MouseButton, MouseDownEvent, SharedString, Window, WindowControlArea, div, px,
};

use crate::anim::Tween;
use crate::app::{PirouetteApp, Tab};
use crate::fmt;
use crate::gfx::{self, Kind};
use crate::icons::Icon;
use crate::library;
use crate::theme::*;
use crate::widgets::{Tnum, tile};

pub const SIDE_W: f32 = 182.0;
pub const SIDE_NARROW_W: f32 = 58.0;
/// Below this window width the sidebar shows icons only.
pub const NARROW_BELOW: f32 = 600.0;
const ROW_H: f32 = 36.0;
const ROW_STEP: f32 = ROW_H + 2.0;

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
        self.games.iter().position(|(g, _)| g.eq_ignore_ascii_case(&self.filter)).map_or(0, |i| i + 1)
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
        let elsewhere = self.tab != Tab::Clips || self.editor.is_some();
        if self.editor.is_some() {
            self.close_editor(cx);
        }
        self.close_menu(false, cx);
        self.tab = Tab::Clips;
        if elsewhere || self.filter != name {
            self.slide_pill(row);
        }
        self.set_filter(name, cx);
        cx.notify();
    }

    fn open_settings_tab(&mut self, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.busy.is_some()) {
            return;
        }
        if self.editor.is_some() {
            self.close_editor(cx);
        }
        self.close_menu(false, cx);
        self.go_hover.clear();
        self.tab = Tab::Settings;
        cx.notify();
    }

    pub fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = self.narrow;
        self.search.update(cx, |s, _| s.narrow = narrow);
        let now = Instant::now();
        let in_settings = self.tab == Tab::Settings && self.editor.is_none();

        // Highlight positions. Anything but a click (a game vanishing) jumps.
        let row = self.filter_row();
        if self.nav_pill.target() != row as f32 {
            self.nav_pill = Tween::at(row as f32);
        }
        let shade = if in_settings { 1.0 } else { 0.0 };
        if self.settings_fade.target() != shade {
            self.settings_fade.retarget(now, shade, Duration::from_millis(150));
        }
        if !(self.nav_pill.done(now) && self.pill_spread.done(now) && self.settings_fade.done(now)) {
            window.request_animation_frame();
        }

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

        let mut entries: Vec<(String, SharedString, Icon, usize)> =
            vec![(library::ALL.into(), "All clips".into(), Icon::Grid, self.clips.len())];
        for (g, n) in &self.games {
            let label = if g.eq_ignore_ascii_case("Apex Legends") { "Apex".to_string() } else { fmt::game(g) };
            entries.push((g.clone(), label.into(), Icon::for_game(g), *n));
        }

        let mut nav = div().relative().flex().flex_col().gap(px(2.));
        if !in_settings {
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
            let on = !in_settings && i == row;
            nav = nav.child(
                nav_row(("nav", i), icon, label, on, narrow)
                    .when(!narrow, |d| {
                        d.child(
                            div()
                                .ml_auto()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(c(if on { 0xd8a9ab } else { DIM }))
                                .tnum()
                                .child(count.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_filter(i, &name, cx))),
            );
        }

        let settings = div()
            .relative()
            .flex_none()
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
                nav_row("set-row", Icon::Gear, "Settings".into(), in_settings, narrow)
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings_tab(cx))),
            );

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
            .child(self.search.clone())
            .child(div().id("nav-scroll").flex_1().min_h_0().overflow_y_scroll().child(nav))
            .child(self.render_status())
            .child(settings)
    }

    /// (recorder running, text, audio problem)
    pub fn status_line(&self) -> (bool, String, String) {
        let now = crate::backend::now_unix();
        match &self.status {
            Some(s) if now.saturating_sub(s.updated_unix) <= 10 => {
                (true, format!("Buffering · {} s", s.replay_seconds), s.audio_problem.clone())
            }
            _ => (false, "Recorder not running".into(), String::new()),
        }
    }

    fn render_status(&self) -> AnyElement {
        let (running, text, problem) = self.status_line();
        let warn = !problem.is_empty();
        let dot_color = if warn && self.narrow { WARN } else if running { RED } else { DIM };
        let dot = div()
            .flex_none()
            .w(px(24.))
            .h(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(6.)).rounded_full().bg(c(dot_color)));
        let line = div()
            .flex()
            .items_start()
            .gap(px(10.))
            .child(dot)
            .when(!self.narrow, |d| d.child(div().flex_1().min_w_0().child(text.clone())));
        let body = div()
            .id("status")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(if self.narrow { 8. } else { 6. }))
            .pt(px(6.))
            .pb(px(10.))
            .text_size(px(12.))
            .text_color(c(DIM))
            .tnum()
            .child(line);
        if !warn {
            body.into_any_element()
        } else if self.narrow {
            let problem: SharedString = problem.into();
            body.tooltip(move |_, cx| cx.new(|_| Tip::warn(problem.clone())).into()).into_any_element()
        } else {
            body.child(div().pl(px(34.)).text_color(c(WARN)).child(problem)).into_any_element()
        }
    }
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
        .child(tile(icon))
        .when(!narrow, |d| d.child(div().min_w_0().ml(px(10.)).mr(px(8.)).truncate().child(label)))
}
