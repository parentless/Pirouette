//! The Settings tab: the recorder knobs that matter for performance.
use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};

use crate::app::PirouetteApp;
use crate::theme::*;
use crate::widgets::{self, Kind, button, caption, segment, switch};

impl PirouetteApp {
    pub fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let row = |title: &str, note: &str, control: gpui::AnyElement| {
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(24.))
                .py(px(10.))
                .border_b_1()
                .border_color(c(LINE))
                .child(div().flex().flex_col().flex_1().min_w_0().child(title.to_string()).child(caption(note)))
                .child(div().flex_none().child(control))
        };

        let level = self.config.gpu_priority.as_str();
        let mut seg = div().flex().gap(px(2.)).p(px(3.)).rounded(px(8.)).bg(c(PANEL)).border_1().border_color(c(LINE));
        for (i, (key, label)) in [("low", "Low"), ("normal", "Normal"), ("high", "High")].into_iter().enumerate() {
            seg = seg.child(
                segment(("gpu", i), label, level == key)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_gpu_priority(key, cx))),
            );
        }
        let animate = self.toggled_at.is_some_and(|t| t.elapsed().as_millis() < 300);
        let sw = switch("low-impact", self.config.low_impact, self.toggles, animate && self.toggled_id == "low-impact")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_low_impact(cx)));
        let open_sw = switch(
            "open-on-start",
            self.config.open_window_on_start,
            self.toggles,
            animate && self.toggled_id == "open-on-start",
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_open_on_start(cx)));

        let gpu_note = if self.config.low_impact {
            "Low-impact mode is on, so the recorder is using Low whatever you pick here."
        } else {
            "Lower never steals frames from your game; higher keeps recording smooth when the GPU is maxed out."
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(px(14.))
            .pt(px(14.))
            .child(
                div()
                    .mb(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(DIM))
                    .child("PERFORMANCE"),
            )
            .child(row("GPU priority", gpu_note, seg.into_any_element()))
            .child(row(
                "Low-impact mode",
                "Skips repeated frames and lowers the capture thread's priority. Lighter on your PC; recordings of still scenes can look less smooth.",
                sw.into_any_element(),
            ))
            .child(row(
                "Open this window on start",
                "Off: Pirouette starts quietly in the tray and records. On: this window opens every time it starts.",
                open_sw.into_any_element(),
            ))
            .child(row(
                "Replay length",
                "How much footage a save keeps. Change it in the full settings.",
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} s", self.config.replay_seconds))
                    .into_any_element(),
            ))
            .child(
                div()
                    .mt(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        button("full-settings", "Open full settings", Kind::Normal, true)
                            .on_click(cx.listener(|this, _, _, cx| this.open_full_settings(cx))),
                    )
                    .child(widgets::caption("Hotkeys, audio and folders live there.")),
            )
    }
}
