//! Root view: header, tabs, context menu, toast and keyboard handling.
use std::sync::{Arc, OnceLock};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, BoxShadow, Context, FontWeight, Image, ImageFormat, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, Window, WindowControlArea, div,
    img, point, px,
};

use crate::anim;
use crate::app::{Act, PirouetteApp, Tab};
use crate::library;
use crate::theme::*;

pub const TITLEBAR_H: f32 = 40.0;

pub fn titlebar_left_pad(_window: &Window) -> Pixels {
    px(14.)
}

/// Window controls rendered inline on the far right of the header bar.
pub fn window_controls(window: &Window) -> Option<AnyElement> {
    let btn = |id: &'static str, label: &'static str, area: WindowControlArea, close: bool| {
        let mut el = div()
            .id(id)
            .flex_none()
            .w(px(40.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .text_color(c(DIM))
            .cursor_pointer()
            .window_control_area(area)
            .hover(move |s| {
                if close {
                    s.bg(c(0xc42b1c)).text_color(c(0xffffff))
                } else {
                    s.bg(ca(0xffffff, 0x14)).text_color(c(TEXT))
                }
            })
            .child(label);
        if !cfg!(target_os = "windows") {
            el = el
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, _| match area {
                    WindowControlArea::Min => window.minimize_window(),
                    WindowControlArea::Max => window.zoom_window(),
                    WindowControlArea::Close => window.remove_window(),
                    WindowControlArea::Drag => {}
                });
        }
        el
    };
    let max_glyph = if window.is_maximized() { "❐" } else { "□" };
    Some(
        div()
            .flex_none()
            .h_full()
            .flex()
            .items_center()
            .child(btn("win-min", "—", WindowControlArea::Min, false))
            .child(btn("win-max", max_glyph, WindowControlArea::Max, false))
            .child(btn("win-close", "✕", WindowControlArea::Close, true))
            .into_any_element(),
    )
}

static ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn icon() -> Arc<Image> {
    static ICON: OnceLock<Arc<Image>> = OnceLock::new();
    ICON.get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, ICON_PNG.to_vec()))).clone()
}

pub struct MenuItem {
    pub act: Act,
    pub label: &'static str,
    pub kbd: &'static str,
    pub sub: &'static str,
    pub sep_before: bool,
}

pub const MENU: [MenuItem; 6] = [
    MenuItem { act: Act::Play, label: "Play", kbd: "", sub: "", sep_before: false },
    MenuItem { act: Act::Edit, label: "Edit", kbd: "Enter", sub: "", sep_before: false },
    MenuItem { act: Act::Show, label: "Show in folder", kbd: "", sub: "", sep_before: false },
    MenuItem {
        act: Act::Compress,
        label: "Compress for Discord",
        kbd: "≤ 50 MB",
        sub: "Fits 50 MB · best quality that fits",
        sep_before: true,
    },
    MenuItem { act: Act::Copy, label: "Copy file", kbd: "Ctrl+C", sub: "", sep_before: false },
    MenuItem { act: Act::Delete, label: "Delete", kbd: "Del", sub: "", sep_before: true },
];

impl Render for PirouetteApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let w = f32::from(window.viewport_size().width);
        self.view_h = f32::from(window.viewport_size().height);
        self.avail_w = (w - 28.0).max(library::CARD_MIN_W);
        self.cols = library::columns(self.avail_w);

        let body: AnyElement = if self.editor.is_some() {
            self.render_editor(window, cx).into_any_element()
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.render_header(window, cx))
                .child(match self.tab {
                    Tab::Clips => self.render_clips(cx).into_any_element(),
                    Tab::Settings => self.render_settings(cx).into_any_element(),
                })
                .into_any_element()
        };

        div()
            .id("root")
            .key_context("Pirouette")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.on_move(ev, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.on_up(cx)))
            .relative()
            .size_full()
            .bg(c(BG))
            .text_color(c(TEXT))
            .text_size(px(13.))
            .child(body)
            .children(self.render_menu(window, cx))
            .children(self.render_toast())
            // Outer frame, drawn last so it sits on top of everything.
            .child(div().absolute().top_0().left_0().size_full().border_1().border_color(c(FRAME)))
    }
}

impl PirouetteApp {
    fn on_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_mut() {
            if e.drag.is_some() {
                if ev.pressed_button != Some(MouseButton::Left) {
                    e.release();
                } else {
                    let b = e.bounds.get();
                    e.drag_to(f32::from(ev.position.x - b.origin.x), f32::from(b.size.width));
                }
                cx.notify();
            }
        }
    }

    fn on_up(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_mut() {
            if e.drag.is_some() {
                e.release();
                cx.notify();
            }
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        let m = &ev.keystroke.modifiers;
        if self.menu.as_ref().is_some_and(|m| !m.closing) {
            self.menu_key(k, cx);
            window.focus(&self.focus);
            return;
        }
        if self.editor.is_some() {
            self.editor_key(k, m.shift, cx);
            return;
        }
        if self.tab != Tab::Clips {
            return;
        }
        match k {
            "enter" => {
                if let Some(p) = self.selected.clone() {
                    self.run_act(Act::Edit, p, cx);
                }
            }
            "delete" => self.act_selected(Act::Delete, cx),
            "backspace" if cfg!(target_os = "macos") => self.act_selected(Act::Delete, cx),
            "c" if m.secondary() => self.act_selected(Act::Copy, cx),
            "left" => self.move_focus(-1, 0, cx),
            "right" => self.move_focus(1, 0, cx),
            "up" => self.move_focus(0, -1, cx),
            "down" => self.move_focus(0, 1, cx),
            "menu" => self.menu_from_keyboard(cx),
            "f10" if m.shift => self.menu_from_keyboard(cx),
            _ => {}
        }
    }

    fn act_selected(&mut self, act: Act, cx: &mut Context<Self>) {
        if let Some(p) = self.selected.clone() {
            self.run_act(act, p, cx);
        }
    }

    fn menu_from_keyboard(&mut self, cx: &mut Context<Self>) {
        if self.selected.is_none() {
            self.move_focus(0, 0, cx);
        }
        if let Some(p) = self.selected.clone() {
            let b = self.sel_bounds.get();
            let pos = point(b.origin.x + px(28.), b.origin.y + px(28.));
            self.open_menu(p, pos, false, cx);
        }
    }

    fn menu_key(&mut self, k: &str, cx: &mut Context<Self>) {
        let n = MENU.len();
        let Some(m) = self.menu.as_mut() else { return };
        match k {
            "escape" => self.close_menu(true, cx),
            "down" => {
                m.sel = Some(m.sel.map_or(0, |s| (s + 1) % n));
                cx.notify();
            }
            "up" => {
                m.sel = Some(m.sel.map_or(n - 1, |s| (s + n - 1) % n));
                cx.notify();
            }
            "enter" => {
                if let Some(s) = m.sel {
                    let (act, path) = (MENU[s].act, m.path.clone());
                    self.run_act(act, path, cx);
                }
            }
            _ => {}
        }
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (dot, text, problem) = self.status_line();
        let double_click = |ev: &MouseDownEvent, window: &mut Window, _: &mut App| {
            if cfg!(target_os = "macos") && ev.click_count == 2 {
                window.titlebar_double_click();
            }
        };
        // Logo + name: part of the drag area.
        let brand = div()
            .flex_none()
            .h_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(titlebar_left_pad(window))
            .pr(px(14.))
            .font_weight(FontWeight::BOLD)
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, double_click)
            .child(img(icon()).size(px(22.)))
            .child("Pirouette");
        // Everything right of the tabs is drag area too, with the status on the right.
        let drag = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(12.))
            .pl(px(14.))
            .pr(px(14.))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, double_click)
            .when(!problem.is_empty(), |d| {
                d.child(div().min_w_0().truncate().text_size(px(11.)).text_color(c(WARN)).child(problem.clone()))
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(12.))
                    .text_color(c(DIM))
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(c(dot)))
                    .child(text),
            );
        div()
            .h(px(TITLEBAR_H))
            .flex_none()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(c(LINE))
            .child(brand)
            .child(self.render_tabs(cx))
            .child(drag)
            .children(window_controls(window))
    }

    /// (dot colour, text, audio problem)
    fn status_line(&self) -> (u32, String, String) {
        let now = crate::backend::now_unix();
        match &self.status {
            Some(s) if now.saturating_sub(s.updated_unix) <= 10 => {
                (OK, format!("Buffering · {} s", s.replay_seconds), s.audio_problem.clone())
            }
            _ => (0x5c574f, "Recorder not running".into(), String::new()),
        }
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |id: &'static str, label: &'static str, t: Tab| {
            let on = self.tab == t;
            // Flat text tab: no box, just a thin underline under the current one.
            div()
                .id(id)
                .h(px(28.))
                .flex()
                .items_center()
                .px(px(10.))
                .text_size(px(12.5))
                .cursor_pointer()
                .border_b_2()
                .border_color(if on { c(0xb4b8c0) } else { ca(0, 0) })
                .text_color(c(if on { 0xffffff } else { DIM }))
                .when(!on, |d| d.hover(|s| s.text_color(c(TEXT))))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = t;
                    this.close_menu(false, cx);
                    cx.notify();
                }))
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(tab("tab-clips", "Clips", Tab::Clips))
            .child(tab("tab-settings", "Settings", Tab::Settings))
    }

    fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.menu.as_ref()?;
        let (path, ver, closing, animate, sel) = (m.path.clone(), m.ver, m.closing, m.animate, m.sel);
        let vp = window.viewport_size();
        let menu_w = 276.0;
        let x = f32::from(m.pos.x).min(f32::from(vp.width) - (menu_w + 12.0)).max(4.0);
        let y = f32::from(m.pos.y).min(f32::from(vp.height) - 244.0).max(4.0);

        let mut panel = div()
            .id("menu")
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(menu_w))
            .p(px(5.))
            .flex()
            .flex_col()
            .bg(c(RAISE))
            .border_1()
            .border_color(c(MENU_LINE))
            .rounded(px(10.))
            .occlude()
            .shadow(vec![BoxShadow {
                color: ca_hsla(0x000000, 0xaa),
                offset: point(px(0.), px(10.)),
                blur_radius: px(30.),
                spread_radius: px(0.),
            }]);
        for (i, it) in MENU.iter().enumerate() {
            if it.sep_before {
                panel = panel.child(div().h(px(1.)).mx(px(2.)).my(px(4.)).bg(c(MENU_LINE)));
            }
            let active = sel == Some(i);
            let p = path.clone();
            let act = it.act;
            let row = div()
                .id(("mi", i))
                .flex()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .cursor_pointer()
                .bg(if active { ca(0xffffff, 0x10) } else { ca(0, 0) })
                .text_color(c(if act == Act::Delete { DANGER } else { TEXT }))
                .hover(|s| s.bg(ca(0xffffff, 0x10)))
                .on_click(cx.listener(move |this, _, _, cx| this.run_act(act, p.clone(), cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().child(it.label))
                        .when(!it.sub.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(c(DIM))
                                    .child(it.sub),
                            )
                        }),
                )
                .when(!it.kbd.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .text_color(c(DIM))
                            .child(it.kbd),
                    )
                });
            panel = panel.child(row);
        }

        let panel: AnyElement = if closing {
            anim::exit(panel, ("menu-out", ver), 100, -4.0).into_any_element()
        } else if animate {
            anim::enter(panel, ("menu-in", ver), 0, 125, -4.0).into_any_element()
        } else {
            panel.into_any_element()
        };

        let mut layer = div().absolute().top_0().left_0().size_full();
        if !closing {
            layer = layer.child(
                div()
                    .id("menu-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_menu(true, cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_menu(true, cx))),
            );
        }
        Some(layer.child(panel).into_any_element())
    }

    fn render_toast(&self) -> Option<AnyElement> {
        let t = self.toast.as_ref()?;
        let bottom = if self.editor.is_some() { 62.0 } else { 14.0 };
        let pill = div()
            .px(px(14.))
            .py(px(9.))
            .rounded(px(10.))
            .bg(c(RAISE))
            .border_1()
            .border_color(c(EDGE))
            .text_color(c(if t.error { DANGER } else { TEXT }))
            .shadow(vec![BoxShadow {
                color: ca_hsla(0x000000, 0x80),
                offset: point(px(0.), px(6.)),
                blur_radius: px(20.),
                spread_radius: px(0.),
            }])
            .child(t.text.clone());
        let pill: AnyElement = if t.closing {
            anim::exit(pill, ("toast-out", t.id), 150, 6.0).into_any_element()
        } else {
            anim::enter(pill, ("toast-in", t.id), 0, 250, 12.0).into_any_element()
        };
        Some(
            div()
                .absolute()
                .bottom(px(bottom))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .px(px(14.))
                .child(pill)
                .into_any_element(),
        )
    }
}

fn ca_hsla(v: u32, a: u8) -> gpui::Hsla {
    ca(v, a).into()
}
