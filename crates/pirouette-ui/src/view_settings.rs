//! Settings: the recorder knobs that matter for performance.
use std::time::Instant;

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, Window, div, px};

use crate::app::PirouetteApp;
use crate::theme::*;
use crate::update;
use crate::widgets::{Look, Tnum, action, segment_option, segmented, toggle};

/// A label with its explanation, and a control on the right.
pub fn option(title: impl Into<gpui::SharedString>, note: impl Into<gpui::SharedString>, narrow: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(if narrow { 12. } else { 22. }))
        .py(px(13.))
        .border_b_1()
        .border_color(c(LINE))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().font_weight(FontWeight::MEDIUM).child(title.into()))
                .child(div().mt(px(1.)).text_size(px(12.5)).text_color(c(DIM)).child(note.into())),
        )
}

fn group(name: &'static str) -> Div {
    div()
        .flex_none()
        .mt(px(20.))
        .mb(px(4.))
        .text_size(px(15.5))
        .line_height(px(22.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(name)
}

impl PirouetteApp {
    pub fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        if !(self.segment.done(now) && self.switch_low.done(now) && self.switch_boot.done(now) && self.switch_open.done(now)) {
            window.request_animation_frame();
        }
        let narrow = self.narrow;

        let level = self.config.gpu_priority.as_str();
        let mut seg = segmented(self.segment.value(now));
        for (i, (key, label)) in [("low", "Low"), ("normal", "Normal"), ("high", "High")].into_iter().enumerate() {
            seg = seg.child(
                segment_option(("gpu", i), label, level == key)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_gpu_priority(key, cx))),
            );
        }
        let gpu_note = if self.config.low_impact {
            "Low-impact mode is on, so the recorder is using Low whatever you pick here."
        } else {
            "Lower never steals frames from your game; higher keeps recording smooth when the GPU is maxed out."
        };

        div()
            .id("settings")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.settings_scroll)
            .flex()
            .flex_col()
            .px(px(26.))
            .child(
                div()
                    .flex_none()
                    .mt(px(44.))
                    .mb(px(4.))
                    .text_size(px(27.))
                    .line_height(px(34.))
                    .font_weight(FontWeight::BOLD)
                    .child("Settings"),
            )
            .child(group("Performance"))
            .child(option("GPU priority", gpu_note, narrow).child(seg))
            .child(
                option(
                    "Low-impact mode",
                    "Skips repeated frames and lowers the capture thread's priority. Lighter on your PC; recordings of still scenes can look less smooth.",
                    narrow,
                )
                .child(
                    toggle("low-impact", self.switch_low.value(now))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_low_impact(cx))),
                ),
            )
            .child(group("Startup"))
            .child(
                option(
                    "Start with Windows",
                    "Starts in the tray when you sign in, without opening this window.",
                    narrow,
                )
                .child(
                    toggle("start-with-windows", self.switch_boot.value(now))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_start_with_windows(cx))),
                ),
            )
            .child(
                option(
                    "Open this window at sign-in",
                    "When Pirouette starts with Windows, open this window too instead of only the tray icon.",
                    narrow,
                )
                .child(
                    toggle("open-on-start", self.switch_open.value(now))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_open_on_start(cx))),
                ),
            )
            .child(group("Recording"))
            .child(
                option("Replay length", "How much footage a save keeps. Change it in the full settings.", narrow).child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .tnum()
                        .child(format!("{} s", self.config.replay_seconds)),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .my(px(18.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        action("full-settings", "Open full settings", None, Look::Mid, true, false)
                            .on_click(cx.listener(|this, _, _, cx| this.open_full_settings(cx))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(c(DIM))
                            .child("Hotkeys, audio and folders live there."),
                    ),
            )
            .child(group("Updates"))
            .child(self.render_update(narrow, cx))
    }

    fn render_update(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        use update::State;
        let title = match update::VERSION {
            Some(v) => format!("Version {v}"),
            None => "Development build".to_string(),
        };
        let note: gpui::SharedString = match &self.update {
            State::Idle => "See whether a newer Pirouette is out.".into(),
            State::Checking => "Checking…".into(),
            State::UpToDate => "You're on the newest version.".into(),
            State::Available(v) => {
                format!("Version {v} is out. Installing restarts Pirouette, so the replay buffer starts over.").into()
            }
            State::Installing(v) => format!("Downloading {v}…").into(),
            State::Ready if self.working() => "Installed. Restarts by itself once the current job is done.".into(),
            State::Ready => "Installed. Restart Pirouette to use it.".into(),
            State::Restarting => "Restarting…".into(),
            State::Failed(why) => format!("Update failed: {why}").into(),
        };
        let (label, enabled) = match &self.update {
            State::Idle | State::UpToDate | State::Failed(_) => ("Check for updates", true),
            State::Checking => ("Checking…", false),
            State::Available(_) => ("Install and restart", true),
            State::Installing(_) => ("Installing…", false),
            State::Ready => ("Restart now", true),
            State::Restarting => ("Restarting…", false),
        };
        option(title, note, narrow).child(
            action("update", label, None, Look::Mid, enabled, false).on_click(cx.listener(|this, _, _, cx| {
                match this.update {
                    State::Idle | State::UpToDate | State::Failed(_) => this.check_for_updates(cx),
                    State::Available(_) => this.install_update(cx),
                    State::Ready if this.working() => {
                        this.say("Pirouette restarts by itself once the job is done", false, cx)
                    }
                    State::Ready => this.restart_to_update(cx),
                    State::Checking | State::Installing(_) | State::Restarting => {}
                }
            })),
        )
    }
}
