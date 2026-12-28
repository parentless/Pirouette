//! The card that explains why sound isn't recorded. It opens from the warning
//! sign in the sidebar.
use gpui::prelude::*;
use gpui::{AnyElement, BoxShadow, ClipboardItem, Context, FontWeight, MouseButton, Window, div, point, px};

use crate::anim;
use crate::app::PirouetteApp;
use crate::gfx;
use crate::icons::Icon;
use crate::platform;
use crate::theme::*;
use crate::trouble::{self, Fix, Help};
use crate::update;
use crate::widgets::{Look, Tnum, action};

const WIDTH: f32 = 372.0;
/// Room for the Deleted and Settings rows and the status line under the card.
const BOTTOM: f32 = 128.0;
const LEFT: f32 = 11.0;

impl PirouetteApp {
    pub fn toggle_help(&mut self, cx: &mut Context<Self>) {
        self.help = if self.help.is_some() { None } else { Some(self.next_id()) };
        cx.notify();
    }

    fn fix(&mut self, fix: Fix, cx: &mut Context<Self>) {
        match fix {
            Fix::Ours => {
                self.help = None;
                self.show_audio_settings(cx);
            }
            Fix::Windows(file, args) => {
                if let Err(e) = platform::open_system(file, args) {
                    self.say(e, true, cx);
                }
            }
        }
    }

    fn copy_details(&mut self, cx: &mut Context<Self>) {
        let troubles = self.status.as_ref().map(|s| s.audio_troubles.clone()).unwrap_or_default();
        let text = trouble::details(&troubles, update::VERSION.unwrap_or("development build"));
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.say("Details copied. Paste them to whoever helps you.", false, cx);
    }

    fn render_problem(&self, i: usize, h: Help, cx: &mut Context<Self>) -> gpui::Div {
        let (label, fix) = h.button;
        let mut steps = div().flex().flex_col().gap(px(7.)).mt(px(12.));
        for (n, step) in h.steps.into_iter().enumerate() {
            steps = steps.child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(18.))
                            .rounded(px(5.))
                            .bg(c(KBD))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(c(SOFT))
                            .tnum()
                            .child((n + 1).to_string()),
                    )
                    .child(div().flex_1().min_w_0().text_color(c(TEXT)).child(step)),
            );
        }
        div()
            .flex()
            .flex_col()
            .when(i > 0, |d| d.mt(px(16.)).pt(px(16.)).border_t_1().border_color(c(LINE)))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(div().flex_none().h(px(18.)).flex().items_center().child(gfx::icon(Icon::Warn, WARN)))
                    .child(div().flex_1().min_w_0().pr(px(24.)).font_weight(FontWeight::SEMIBOLD).child(h.title)),
            )
            .child(div().mt(px(4.)).pl(px(25.)).text_color(c(SOFT)).child(h.why))
            .child(steps)
            .child(
                div()
                    .mt(px(14.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        action(["fix-0", "fix-1"][i.min(1)], label, None, Look::Mid, true, true)
                            .on_click(cx.listener(move |this, _, _, cx| this.fix(fix, cx))),
                    )
                    .child(div().text_size(px(11.5)).text_color(c(DIM)).tnum().child(format!("Error {}", h.code))),
            )
    }

    pub fn render_help(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ver = self.help?;
        let helps = trouble::helps(self.status.as_ref().map_or(&[], |s| &s.audio_troubles));
        if helps.is_empty() {
            self.help = None; // it works again
            return None;
        }
        let view = window.viewport_size();
        let mut problems = div().id("help-scroll").flex_1().min_h_0().overflow_y_scroll().px(px(16.)).pt(px(15.));
        for (i, h) in helps.into_iter().enumerate() {
            problems = problems.child(self.render_problem(i, h, cx));
        }
        let card = div()
            .id("help")
            .absolute()
            .left(px(LEFT))
            .bottom(px(BOTTOM))
            .w(px(WIDTH.min(f32::from(view.width) - 2. * LEFT)))
            .max_h(px(f32::from(view.height) - BOTTOM - 50.))
            .flex()
            .flex_col()
            .bg(c(MENU))
            .rounded(px(10.))
            .occlude()
            .shadow(vec![
                BoxShadow { color: ca(MENU_EDGE, 0xff).into(), offset: point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(1.) },
                BoxShadow { color: ca(0x000000, 0xaa).into(), offset: point(px(0.), px(14.)), blur_radius: px(34.), spread_radius: px(0.) },
            ])
            .child(problems)
            .child(
                div()
                    .flex_none()
                    .mt(px(14.))
                    .px(px(16.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(c(LINE))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .text_size(px(12.))
                    .text_color(c(DIM))
                    .child(div().flex_1().min_w_0().child("Pirouette keeps trying. This goes away once it works."))
                    .child(
                        action("copy-details", "Copy details", None, Look::Quiet, true, true)
                            .on_click(cx.listener(|this, _, _, cx| this.copy_details(cx))),
                    ),
            )
            .child(
                div()
                    .id("help-close")
                    .absolute()
                    .top(px(9.))
                    .right(px(9.))
                    .size(px(28.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(ca(0xffffff, 0x10)))
                    .child(gfx::icon(Icon::Close, DIM))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_help(cx))),
            );
        let backdrop = div()
            .id("help-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.toggle_help(cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.toggle_help(cx)));
        let card = anim::enter(card, ("help-in", ver), 0, 160, 6.0);
        Some(div().absolute().top_0().left_0().size_full().child(backdrop).child(card).into_any_element())
    }
}
