//! Root view: the window's layout, window buttons, footer, context menu,
//! toast and keyboard handling.
use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, Context, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Render, Window, WindowControlArea, canvas, div, point, px,
};

use crate::anim;
use crate::app::{Act, PirouetteApp, Tab};
use crate::icons::Icon;
use crate::theme::{MENU as MENU_BG, *};
use crate::view_side::{NARROW_BELOW, SIDE_NARROW_W, SIDE_W, double_click_zooms};

/// Height of the drag strip along the top of the main area, and of the
/// editor's top row.
pub const TOP_H: f32 = 46.0;
pub const FOOT_H: f32 = 46.0;

#[derive(Clone, Copy)]
enum Glyph {
    Min,
    Max,
    Restore,
    Close,
}

/// The window button's picture, drawn on a 10 x 10 grid.
fn glyph(g: Glyph) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let col = c(0xe9dfdd);
            let o = crate::gfx::snap(b.origin, window.scale_factor());
            let at = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
            let mut rect = |x: f32, y: f32, w: f32, h: f32| {
                window.paint_quad(gpui::fill(gpui::Bounds::new(at(x, y), gpui::size(px(w), px(h))), col));
            };
            match g {
                Glyph::Min => rect(0., 5., 10., 1.),
                Glyph::Max => {
                    rect(0., 0., 10., 1.);
                    rect(0., 9., 10., 1.);
                    rect(0., 1., 1., 8.);
                    rect(9., 1., 1., 8.);
                }
                Glyph::Restore => {
                    // Front square, then the two visible edges of the back one.
                    rect(0., 2., 8., 1.);
                    rect(0., 9., 8., 1.);
                    rect(0., 3., 1., 6.);
                    rect(7., 3., 1., 6.);
                    rect(2., 0., 8., 1.);
                    rect(9., 1., 1., 7.);
                }
                Glyph::Close => {
                    for (a, z) in [((0.5, 0.5), (9.5, 9.5)), ((9.5, 0.5), (0.5, 9.5))] {
                        let mut p = PathBuilder::stroke(px(1.1));
                        p.move_to(at(a.0, a.1));
                        p.line_to(at(z.0, z.1));
                        if let Ok(path) = p.build() {
                            window.paint_path(path, col);
                        }
                    }
                }
            }
        },
    )
    .size(px(10.))
}

/// Minimise, maximise and close, over the top right of the content.
fn window_controls(window: &Window) -> AnyElement {
    let btn = |id: &'static str, g: Glyph, area: WindowControlArea, close: bool| {
        let mut el = div()
            .id(id)
            .flex_none()
            .w(px(44.))
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .window_control_area(area)
            .hover(move |s| if close { s.bg(c(CLOSE)) } else { s.bg(ca(0xffffff, 0x1c)) })
            .child(glyph(g));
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
    let max = if window.is_maximized() { Glyph::Restore } else { Glyph::Max };
    div()
        .absolute()
        .top_0()
        .right_0()
        .flex()
        .child(btn("win-min", Glyph::Min, WindowControlArea::Min, false))
        .child(btn("win-max", max, WindowControlArea::Max, false))
        .child(btn("win-close", Glyph::Close, WindowControlArea::Close, true))
        .into_any_element()
}

pub struct MenuItem {
    pub act: Act,
    pub label: &'static str,
    pub icon: Icon,
    pub kbd: &'static str,
    pub sep_before: bool,
}

const fn item(act: Act, label: &'static str, icon: Icon, kbd: &'static str) -> MenuItem {
    MenuItem { act, label, icon, kbd, sep_before: false }
}

pub const MENU: [MenuItem; 6] = [
    item(Act::Play, "Play", Icon::Play, "↵"),
    item(Act::Edit, "Edit", Icon::Cut, "E"),
    item(Act::Show, "Show in folder", Icon::Folder, ""),
    item(Act::Compress, "Compress for Discord", Icon::Shrink, ""),
    item(Act::Copy, "Copy file", Icon::Copy, "Ctrl C"),
    MenuItem { act: Act::Delete, label: "Delete", icon: Icon::Trash, kbd: "Del", sep_before: true },
];

const MENU_W: f32 = 236.0;
const ITEM_H: f32 = 32.0;
/// The item with a line of explanation under its name.
const ITEM2_H: f32 = 45.0;
const SEP_H: f32 = 11.0;
const MENU_PAD: f32 = 5.0;

fn item_height(it: &MenuItem) -> f32 {
    let h = if it.act == Act::Compress { ITEM2_H } else { ITEM_H };
    if it.sep_before { h + SEP_H } else { h }
}

/// The menu's real height, so it can be kept inside the window.
fn menu_height() -> f32 {
    MENU.iter().map(item_height).sum::<f32>() + 2.0 * MENU_PAD
}

/// The next item that can be chosen, going `dir` from `from`.
fn step_menu(from: Option<usize>, dir: i32, enabled: impl Fn(usize) -> bool) -> Option<usize> {
    let n = MENU.len() as i32;
    let mut i = from.map_or(if dir > 0 { -1 } else { n }, |s| s as i32);
    for _ in 0..n {
        i = (i + dir).rem_euclid(n);
        if enabled(i as usize) {
            return Some(i as usize);
        }
    }
    None
}

impl Render for PirouetteApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let playing = self.editor.as_ref().is_some_and(|e| e.playing);
        crate::gfx::begin_frame(playing, window, cx);
        self.follow_playback(window, cx);
        self.count_render();
        self.use_accent();
        self.drop_full(window);
        let w = f32::from(window.viewport_size().width);
        self.view_h = f32::from(window.viewport_size().height);
        self.narrow = w < NARROW_BELOW;
        self.main_w = (w - if self.narrow { SIDE_NARROW_W } else { SIDE_W }).max(100.0);

        let root = div()
            .id("root")
            .key_context("Pirouette")
            .on_key_down(cx.listener(Self::on_key))
            // Clicking anywhere that doesn't take the keyboard itself brings
            // it back here. Not with `track_focus`: that claims the click, and
            // Windows then won't move the window by its title bar.
            .on_any_mouse_down(cx.listener(|this, _, window, _| {
                this.stop_recording_hotkey();
                if !window.default_prevented() {
                    window.focus(&this.focus);
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.on_move(ev, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.on_up(cx)))
            .relative()
            .size_full()
            .flex()
            .bg(c(MAIN))
            .text_color(c(TEXT))
            .text_size(px(13.))
            .line_height(px(18.))
            .when(crate::has_inter(), |d| d.font_family("Inter"))
            // Holds the keyboard focus; its keys bubble up to `on_key`.
            .child(div().absolute().size_0().track_focus(&self.focus));
        if let Some(full) = self.render_full(cx) {
            return root.child(full).children(self.render_toast()).into_any_element();
        }

        let settings = self.editor.is_none() && self.tab == Tab::Settings;
        let (body, at_top): (AnyElement, bool) = if self.editor.is_some() {
            let at_top = self.editor_scroll.offset().y >= px(-1.);
            (self.render_editor(window, cx).into_any_element(), at_top)
        } else if settings {
            // Nothing scrolls into its top strip.
            (self.render_settings(window, cx).into_any_element(), true)
        } else {
            let at_top = self.clips_at_top();
            (self.render_clips(window, cx).into_any_element(), at_top)
        };
        let footer = self.editor.is_some().then(|| self.render_editor_footer(window, cx).into_any_element());

        let main = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            // The drag strip lies *behind* the content, so anything that
            // blocks the mouse (Back, the window buttons) wins over it. Once
            // scrolled it goes away, or it would swallow clicks on clips.
            .when(at_top, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(TOP_H))
                        .window_control_area(WindowControlArea::Drag)
                        .on_mouse_down(MouseButton::Left, double_click_zooms),
                )
            })
            .child(div().relative().flex_1().min_h_0().flex().flex_col().child(body))
            .children(footer)
            .child(window_controls(window));

        root.child(self.render_sidebar(window, cx))
            .child(main)
            .children(self.render_menu(window, cx))
            .children(self.render_pick(window, cx))
            .children(self.render_color(window, cx))
            .children(self.render_help(window, cx))
            .children(self.render_toast())
            // Outer frame, drawn last so it sits on top of everything.
            .child(div().absolute().top_0().left_0().size_full().border_1().border_color(c(EDGE)))
            .into_any_element()
    }
}

impl PirouetteApp {
    pub fn on_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.stir(Some(ev.position), cx);
        if self.full.is_some() && ev.pressed_button == Some(MouseButton::Left) {
            if self.editor.as_ref().is_some_and(|e| e.drag.is_some()) {
                self.full_seek(ev.position.x);
                cx.notify();
            }
            return;
        }
        if let Some(e) = self.editor.as_mut() {
            if e.drag.is_some() || e.volume_drag.is_some() {
                if ev.pressed_button != Some(MouseButton::Left) {
                    e.release();
                } else if let Some(i) = e.volume_drag {
                    let b = e.sliders[i].get();
                    e.set_volume(i, f32::from(ev.position.x - b.origin.x), f32::from(b.size.width));
                } else {
                    let b = e.bounds.get();
                    e.drag_to(f32::from(ev.position.x - b.origin.x), f32::from(b.size.width));
                }
                cx.notify();
            }
        }
    }

    pub fn on_up(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_mut() {
            if e.drag.is_some() || e.volume_drag.is_some() {
                e.release();
                cx.notify();
            }
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        let m = &ev.keystroke.modifiers;
        if self.recording.is_some() {
            self.hotkey_from_window(ev, cx);
            return;
        }
        if self.pick.is_some() {
            self.pick_key(k, cx);
            return;
        }
        if self.color.is_some() {
            self.color_key(k, m.shift, window, cx);
            return;
        }
        if self.help.is_some() {
            if k == "escape" {
                self.toggle_help(cx);
            }
            return;
        }
        if self.menu.as_ref().is_some_and(|m| !m.closing) {
            self.menu_key(k, cx);
            window.focus(&self.focus);
            return;
        }
        // While typing, none of the clip keys apply.
        if self.typing(window, cx) {
            return;
        }
        if k == "f" && m.secondary() && self.full.is_none() {
            if self.editor.as_ref().is_none_or(|e| e.busy.is_none()) {
                let focus = self.search.read(cx).focus.clone();
                window.focus(&focus);
                self.search.update(cx, |s, cx| s.select_all(cx));
                cx.notify();
            }
            return;
        }
        if self.editor.is_some() {
            if (k == "f" && !m.secondary()) || (k == "escape" && self.full.is_some()) {
                return self.toggle_full(window, cx);
            }
            self.editor_key(k, m.shift, cx);
            return;
        }
        if self.tab != Tab::Clips {
            if k == "escape" {
                self.tab = Tab::Clips;
                cx.notify();
            }
            return;
        }
        // Everything but Delete acts on the clip the hero shows.
        let shown = self.hero_clip().map(|c| c.path.clone());
        let act = match k {
            "enter" => Some(Act::Play),
            "e" if !m.secondary() => Some(Act::Edit),
            "d" if m.secondary() => Some(Act::Compress),
            "c" if m.secondary() => Some(Act::Copy),
            "delete" => return self.delete_selected(cx),
            "backspace" if cfg!(target_os = "macos") => return self.delete_selected(cx),
            "left" => return self.move_focus(-1, 0, cx),
            "right" => return self.move_focus(1, 0, cx),
            "up" => return self.move_focus(0, -1, cx),
            "down" => return self.move_focus(0, 1, cx),
            "menu" => return self.menu_from_keyboard(cx),
            "f10" if m.shift => return self.menu_from_keyboard(cx),
            _ => None,
        };
        if let (Some(act), Some(p)) = (act, shown) {
            self.run_act(act, p, cx);
        }
    }

    /// Delete needs a clip the user picked, and that is still listed.
    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if self.focused_pos().is_some()
            && let Some(p) = self.selected.clone()
        {
            self.run_act(Act::Delete, p, cx);
        }
    }

    fn menu_from_keyboard(&mut self, cx: &mut Context<Self>) {
        if self.focused_pos().is_none() {
            self.selected = None;
            self.move_focus(0, 0, cx);
        }
        if let Some(p) = self.selected.clone() {
            let b = self.sel_bounds.get();
            let pos = point(b.origin.x + px(28.), b.origin.y + px(28.));
            self.open_menu(p, pos, false, cx);
        }
    }

    /// Whether a menu item can be used on `path`.
    fn menu_enabled(&self, path: &std::path::Path, i: usize) -> bool {
        MENU[i].act != Act::Compress
            || self.clip(path).is_some_and(|c| !self.fits(c.size) && !self.jobs.contains_key(path))
    }

    fn menu_key(&mut self, k: &str, cx: &mut Context<Self>) {
        let Some(m) = self.menu.as_ref() else { return };
        let (sel, path) = (m.sel, m.path.clone());
        match k {
            "escape" => self.close_menu(true, cx),
            "down" | "up" => {
                let next = step_menu(sel, if k == "down" { 1 } else { -1 }, |i| self.menu_enabled(&path, i));
                if let Some(m) = self.menu.as_mut() {
                    m.sel = next;
                }
                cx.notify();
            }
            "enter" => {
                if let Some(s) = sel.filter(|&s| self.menu_enabled(&path, s)) {
                    self.run_act(MENU[s].act, path, cx);
                }
            }
            _ => {}
        }
    }

    fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.menu.as_ref()?;
        let (path, ver, closing, animate, sel) = (m.path.clone(), m.ver, m.closing, m.animate, m.sel);
        let vp = window.viewport_size();
        let x = f32::from(m.pos.x).min(f32::from(vp.width) - MENU_W - 8.0).max(4.0);
        let y = f32::from(m.pos.y).min(f32::from(vp.height) - menu_height() - 8.0).max(4.0);
        let size = self.clip(&path).map_or(0, |c| c.size);

        let mut panel = div()
            .id("menu")
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(MENU_W))
            .p(px(MENU_PAD))
            .flex()
            .flex_col()
            .bg(c(MENU_BG))
            .rounded(px(9.))
            .occlude()
            .shadow(vec![
                BoxShadow { color: ca(MENU_EDGE, 0xff).into(), offset: point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(1.) },
                BoxShadow { color: ca(0x000000, 0xaa).into(), offset: point(px(0.), px(14.)), blur_radius: px(34.), spread_radius: px(0.) },
            ]);
        for (i, it) in MENU.iter().enumerate() {
            if it.sep_before {
                panel = panel.child(div().flex_none().h(px(1.)).mx(px(4.)).my(px(5.)).bg(c(0x34262a)));
            }
            let enabled = self.menu_enabled(&path, i);
            let danger = it.act == Act::Delete;
            let two = it.act == Act::Compress;
            let note = two.then(|| {
                if size > 0 && self.fits(size) {
                    format!("Already under {}", self.limit())
                } else if !enabled {
                    "Already compressing".to_string()
                } else {
                    format!("Fits {}, best quality that fits", self.limit())
                }
            });
            let p = path.clone();
            let act = it.act;
            let row = div()
                .id(("mi", i))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(10.))
                .w_full()
                .h(px(if two { ITEM2_H } else { ITEM_H }))
                .px(px(9.))
                .rounded(px(6.))
                .text_color(c(if danger { DANGER } else { TEXT }))
                .child(crate::gfx::icon(it.icon, if danger { DANGER } else { SOFT }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().child(it.label))
                        .children(note.map(|n| {
                            div().text_size(px(11.5)).line_height(px(15.)).text_color(c(DIM)).truncate().child(n)
                        })),
                )
                .when(!it.kbd.is_empty(), |d| {
                    d.child(div().flex_none().text_size(px(11.5)).text_color(c(DIM)).child(it.kbd))
                });
            let row = if enabled {
                row.cursor_pointer()
                    .when(sel == Some(i), |d| d.bg(c(SEL)))
                    .hover(|s| s.bg(c(SEL)))
                    .on_click(cx.listener(move |this, _, _, cx| this.run_act(act, p.clone(), cx)))
            } else {
                row.opacity(0.45).cursor_not_allowed()
            };
            panel = panel.child(row);
        }

        let panel: AnyElement = if closing {
            anim::exit(panel, ("menu-out", ver), 100, -4.0).into_any_element()
        } else if animate {
            anim::enter(panel, ("menu-in", ver), 0, 130, -5.0).into_any_element()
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
        let bottom = if self.editor.is_some() { FOOT_H + 12.0 } else { 14.0 };
        let pill = div()
            .min_w_0()
            .px(px(14.))
            .py(px(9.))
            .rounded(px(9.))
            .bg(c(MENU_BG))
            .border_1()
            .border_color(c(MENU_EDGE))
            .text_color(c(if t.error { DANGER } else { TEXT }))
            .shadow(vec![BoxShadow {
                color: ca(0x000000, 0x80).into(),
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

/// The bar along the bottom of the editor.
pub fn foot() -> gpui::Div {
    div()
        .flex_none()
        .h(px(FOOT_H))
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(26.))
        .pr(px(14.))
        .border_t_1()
        .border_color(c(LINE))
        .bg(c(MAIN))
        .text_size(px(12.5))
        .text_color(c(SOFT))
        .whitespace_nowrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_arrows_skip_disabled_items() {
        let not_compress = |i: usize| MENU[i].act != Act::Compress;
        assert_eq!(step_menu(None, 1, not_compress), Some(0));
        assert_eq!(step_menu(None, -1, not_compress), Some(5));
        assert_eq!(step_menu(Some(2), 1, not_compress), Some(4));
        assert_eq!(step_menu(Some(4), -1, not_compress), Some(2));
        assert_eq!(step_menu(Some(5), 1, not_compress), Some(0));
        assert_eq!(menu_height(), 5.0 * 32.0 + 45.0 + 11.0 + 10.0);
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use gpui::{MouseDownEvent, TestAppContext};

    /// On Windows a click on the title bar only moves the window if nothing in
    /// it claims the click ("prevents default"), which GPUI does for whatever
    /// takes the keyboard focus.
    #[gpui::test]
    fn the_title_bar_leaves_clicks_to_windows(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (_, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        cx.run_until_parked();
        let width = cx.update(|window, _| f32::from(window.viewport_size().width));
        for (what, x) in [("brand", 60.0), ("strip", SIDE_W + 150.0), ("near the buttons", width - 150.0)] {
            let down = MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(x), px(12.)),
                click_count: 1,
                ..Default::default()
            };
            cx.simulate_event(down);
            let claimed = cx.update(|window, _| window.default_prevented());
            assert!(!claimed, "{what} claimed the click");
        }
    }

    #[gpui::test]
    fn clicks_and_keys_move_the_keyboard_between_window_and_search(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        cx.run_until_parked();
        let focus = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let app = app.read(cx);
                (app.focus.is_focused(window), app.search.read(cx).focus.is_focused(window))
            })
        };
        assert_eq!(focus(cx), (true, false));
        // The window's own keys work.
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-f" } else { "ctrl-f" });
        assert_eq!(focus(cx), (false, true));
        // A click on the title bar gives the keyboard back.
        cx.simulate_click(point(px(60.), px(12.)), Default::default());
        assert_eq!(focus(cx), (true, false));
        // A click into the search box takes it, and keeps it.
        cx.simulate_click(point(px(90.), px(TOP_H + 16.)), Default::default());
        assert_eq!(focus(cx), (false, true));
    }

    /// Click the middle of a button that opens a list.
    fn open_list(app: &gpui::Entity<PirouetteApp>, pick: crate::settings::Pick, cx: &mut gpui::VisualTestContext) {
        let at = cx.update(|_, cx| app.read(cx).pick_places.borrow()[&pick].center());
        cx.simulate_click(at, Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_list_changes_a_setting(cx: &mut TestAppContext) {
        use crate::settings::Pick;
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        app.update(cx, |app, cx| app.show_settings(cx));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| app.read(cx).config.replay_seconds), 60);

        // With the keyboard: from 1 minute two down.
        open_list(&app, Pick::Replay, cx);
        cx.simulate_keystrokes("down down enter");
        assert_eq!(cx.update(|_, cx| (app.read(cx).config.replay_seconds, app.read(cx).pick.is_some())), (120, false));
        // Escape closes the list, not the page.
        open_list(&app, Pick::Replay, cx);
        cx.simulate_keystrokes("down escape");
        assert!(cx.update(|_, cx| app.read(cx).pick.is_none() && app.read(cx).tab == Tab::Settings));
        assert_eq!(cx.update(|_, cx| app.read(cx).config.replay_seconds), 120);
        // With the mouse: the second choice (30 seconds) is one and a half rows down.
        open_list(&app, Pick::Replay, cx);
        let button = cx.update(|_, cx| app.read(cx).pick_places.borrow()[&Pick::Replay]);
        cx.simulate_click(point(button.center().x, button.bottom() + px(4. + 5. + 48.)), Default::default());
        assert_eq!(cx.update(|_, cx| app.read(cx).config.replay_seconds), 30);
        // A click elsewhere closes it and changes nothing.
        open_list(&app, Pick::Replay, cx);
        cx.simulate_click(point(px(300.), px(300.)), Default::default());
        assert!(cx.update(|_, cx| app.read(cx).pick.is_none() && app.read(cx).config.replay_seconds == 30));
    }

    #[gpui::test]
    fn the_window_gets_any_colour(cx: &mut TestAppContext) {
        use crate::view_settings::Part;
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        app.update(cx, |app, cx| {
            app.show_settings(cx);
            app.show_part(Part::App, cx);
        });
        cx.run_until_parked();
        let accent = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| app.read(cx).config.accent.clone());
        let open = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| app.read(cx).color.is_some());
        let texts = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| app.read(cx).color.as_ref().unwrap().fields.each_ref().map(|f| f.read(cx).text.clone()))
        };
        let button = cx.update(|_, cx| app.read(cx).color_place.get());
        cx.simulate_click(button.center(), Default::default());
        assert!(open(cx));
        assert_eq!((accent(cx).as_str(), texts(cx)), ("red", ["#f14d58", "241", "77", "88"].map(String::from)), "nothing changes yet");

        let (square, strip) = cx.update(|_, cx| app.read(cx).color.as_ref().unwrap().places());
        let at = |b: gpui::Bounds<gpui::Pixels>, x: f32, y: f32| point(b.origin.x + b.size.width * x, b.origin.y + b.size.height * y);
        // Top right: the pure hue. Then the strip, dragged on past its end and off it.
        cx.simulate_mouse_down(at(square, 0.5, 0.5), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(square, 1.3, -0.4), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at(square, 1.3, -0.4), MouseButton::Left, Default::default());
        assert_eq!(texts(cx)[1], "255");
        cx.simulate_mouse_move(at(square, 0.1, 0.9), None, Default::default());
        assert_eq!(texts(cx)[1], "255", "let go");
        cx.simulate_mouse_down(at(strip, 0.1, 0.5), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(strip, 2.0 / 3.0, 9.0), MouseButton::Left, Default::default());
        assert_eq!((accent(cx).as_str(), texts(cx)), ("#0000ff", ["#0000ff", "0", "0", "255"].map(String::from)));
        // Let go outside the window: the next move has no button down.
        cx.simulate_mouse_move(at(strip, 0.0, 0.5), None, Default::default());
        assert_eq!(accent(cx), "#0000ff");
        // Grey and black don't forget the hue.
        for (x, y, wanted) in [(-1.0, 2.0, "#000000"), (-1.0, -1.0, "#ffffff"), (2.0, -1.0, "#0000ff")] {
            cx.simulate_mouse_down(at(square, 0.5, 0.5), MouseButton::Left, Default::default());
            cx.simulate_mouse_move(at(square, x, y), MouseButton::Left, Default::default());
            cx.simulate_mouse_up(at(square, x, y), MouseButton::Left, Default::default());
            assert_eq!(accent(cx), wanted);
        }
        assert!(open(cx));

        // Typed: Tab goes to Hex, then R, G and B.
        cx.simulate_keystrokes("tab");
        cx.simulate_input("ff880");
        let before = accent(cx);
        assert_ne!(before, "#ff8800", "not complete yet");
        cx.simulate_input("0");
        assert_eq!((accent(cx).as_str(), &texts(cx)[1..]), ("#ff8800", &["255", "136", "0"].map(String::from)[..]));
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("999");
        assert_eq!(accent(cx), "#ffff00", "more than there is");
        cx.simulate_keystrokes("shift-tab shift-tab shift-tab");
        cx.simulate_input("x");
        assert_eq!(accent(cx), "#ffff00");
        // Escape keeps the colour, and the page.
        cx.simulate_keystrokes("escape");
        assert!(!open(cx) && cx.update(|_, cx| app.read(cx).tab == Tab::Settings));
        assert_eq!(accent(cx), "#ffff00");
        // It opens where it was, and a click elsewhere closes it.
        cx.simulate_click(button.center(), Default::default());
        assert_eq!(texts(cx)[0], "#ffff00");
        cx.simulate_click(point(px(300.), px(100.)), Default::default());
        assert!(!open(cx));
        // A ready-made one, two to the left, is still a click away.
        cx.simulate_click(button.center() - point(px(64.), px(0.)), Default::default());
        assert_eq!(accent(cx), "pink");
        app.update(cx, |app, _| app.config.accent = "red".into());
        crate::theme::set_accent(crate::theme::Accent::Red);
    }

    #[gpui::test]
    fn a_new_hotkey_is_recorded(cx: &mut TestAppContext) {
        use crate::settings::Hotkey;
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        app.update(cx, |app, cx| app.show_settings(cx));
        cx.run_until_parked();
        let now = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| (app.read(cx).hotkey(Hotkey::Save), app.read(cx).recording.is_some()))
        };
        // The first row of the card, at the right.
        let button = cx.update(|window, _| point(window.viewport_size().width - px(90.), px(TOP_H + 184.)));
        assert_eq!(now(cx), ((1, 0x79), false));
        cx.simulate_click(button, Default::default());
        assert_eq!(now(cx), ((1, 0x79), true));
        // Not without a modifier, and not what Record uses.
        cx.simulate_keystrokes("g ctrl-alt-f9");
        assert_eq!(now(cx), ((1, 0x79), true));
        cx.simulate_keystrokes("ctrl-shift-s");
        assert_eq!(now(cx), ((6, 0x53), false));
        // Escape, a second click and a click elsewhere all leave it alone.
        cx.simulate_click(button, Default::default());
        cx.simulate_keystrokes("escape");
        assert_eq!(now(cx), ((6, 0x53), false));
        cx.simulate_click(button, Default::default());
        cx.simulate_click(button, Default::default());
        assert_eq!(now(cx), ((6, 0x53), false));
        cx.simulate_click(button, Default::default());
        cx.simulate_click(point(px(400.), px(60.)), Default::default());
        assert_eq!(now(cx), ((6, 0x53), false));
        // Backspace turns it off.
        cx.simulate_click(button, Default::default());
        cx.simulate_keystrokes("backspace");
        assert_eq!(now(cx), ((0, 0), false));
    }

    #[gpui::test]
    fn app_tracks_come_and_go(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let tracks = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| app.read(cx).config.app_tracks.clone());
        app.update(cx, |app, cx| {
            app.show_audio_settings(cx);
            app.toggle_setting("separate_audio_tracks", cx);
            app.devices = crate::backend::devices(); // arrives from a thread
            app.track_field.update(cx, |f, cx| f.set_text("discord", cx));
        });
        cx.update(|window, cx| {
            let field = app.read(cx).track_field.read(cx).focus.clone();
            window.focus(&field);
        });
        cx.run_until_parked();
        // Enter adds what was typed and empties the field.
        cx.simulate_keystrokes("enter");
        assert_eq!(tracks(cx), ["discord: discord.exe"]);
        assert_eq!(cx.update(|_, cx| app.read(cx).track_field.read(cx).text.clone()), "");
        app.update(cx, |app, cx| {
            assert!(!app.add_track("Voice: Discord.exe", cx), "the same app twice");
            assert!(app.add_track("Spotify.exe", cx));
            app.remove_track(0, cx);
        });
        assert_eq!(tracks(cx), ["Spotify: Spotify.exe"]);
    }

    #[gpui::test]
    fn sounds_are_turned_down_and_off_with_the_mouse(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        app.update(cx, |app, cx| {
            let mut clip = crate::library::tests::clip("cs2");
            clip.path = path.clone();
            app.clips = vec![clip];
            app.open_editor(&path, cx);
            app.editor.as_mut().unwrap().on_probe(crate::backend::probe(&path).unwrap());
            cx.notify();
        });
        cx.run_until_parked();
        let voice = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let lane = &app.read(cx).editor.as_ref().unwrap().levels.lanes[1];
                (lane.percent, lane.on)
            })
        };
        let slider = cx.update(|_, cx| app.read(cx).editor.as_ref().unwrap().sliders[1].get());
        assert!(slider.size.width > px(60.), "{slider:?}");
        let at = |frac: f32| point(slider.origin.x + slider.size.width * frac, slider.center().y);
        cx.simulate_mouse_down(at(0.5), MouseButton::Left, Default::default());
        assert_eq!(voice(cx), (75, true));
        // Dragged past its end, and up into the video.
        cx.simulate_mouse_move(at(1.4) - point(px(0.), px(200.)), MouseButton::Left, Default::default());
        assert_eq!(voice(cx), (150, true));
        cx.simulate_mouse_move(at(0.2), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at(0.2), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(0.9), None, Default::default());
        assert_eq!(voice(cx), (30, true));
        // The button right of it, off and on.
        let button = point(slider.right() + px(5. + 9. + 13.), slider.center().y - px(8.));
        cx.simulate_click(button, Default::default());
        assert_eq!(voice(cx), (30, false));
        cx.simulate_click(button, Default::default());
        assert_eq!(voice(cx), (30, true));
        // A double click puts it back.
        cx.simulate_event(MouseDownEvent { button: MouseButton::Left, position: at(0.2), click_count: 2, ..Default::default() });
        assert_eq!(voice(cx), (100, true));
        // The lanes move the playhead too, like the strip.
        let lane = cx.update(|_, cx| app.read(cx).editor.as_ref().unwrap().bounds.get());
        assert_eq!(lane.size.height, px(62. + 3. * 52.));
        cx.simulate_click(point(lane.center().x, lane.bottom() - px(20.)), Default::default());
        let (head, length) = cx.update(|_, cx| {
            let e = app.read(cx).editor.as_ref().unwrap();
            (e.playhead, e.duration)
        });
        assert!((head - length / 2.0).abs() < 0.1, "{head} of {length}");
    }

    fn open_clip(app: &gpui::Entity<PirouetteApp>, cx: &mut gpui::VisualTestContext) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        app.update(cx, |app, cx| {
            let mut clip = crate::library::tests::clip("cs2");
            clip.path = path.clone();
            app.clips = vec![clip];
            app.open_editor(&path, cx);
            app.editor.as_mut().unwrap().on_probe(crate::backend::probe(&path).unwrap());
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn skipping_plays_from_there(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        open_clip(&app, cx);
        let now = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let e = app.read(cx).editor.as_ref().unwrap();
                (e.playing, e.playhead / e.duration)
            })
        };
        let b = cx.update(|_, cx| app.read(cx).editor.as_ref().unwrap().bounds.get());
        let at = |frac: f32| point(b.origin.x + b.size.width * frac, b.origin.y + px(30.));
        assert!(!now(cx).0);
        // Quiet while the button is down, and playing once it's up.
        cx.simulate_mouse_down(at(0.3), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(0.6), MouseButton::Left, Default::default());
        assert!(!now(cx).0 && (now(cx).1 - 0.6).abs() < 0.01);
        cx.simulate_mouse_up(at(0.6), MouseButton::Left, Default::default());
        assert!(now(cx).0 && (now(cx).1 - 0.6).abs() < 0.02);
        // Skipping on goes on playing.
        cx.simulate_click(at(0.2), Default::default());
        assert!(now(cx).0 && (now(cx).1 - 0.2).abs() < 0.02);
        // Trimming doesn't start it, and neither does stepping.
        cx.simulate_mouse_down(at(0.0), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(at(0.1), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at(0.1), MouseButton::Left, Default::default());
        cx.simulate_keystrokes("right");
        assert!(!now(cx).0);
    }

    #[gpui::test]
    fn the_clip_fills_the_screen_and_comes_back(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let full = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| (app.read(cx).full.is_some(), window.is_fullscreen(), app.read(cx).editor.is_some()))
        };
        // Nothing to show yet.
        cx.simulate_keystrokes("f");
        assert_eq!(full(cx), (false, false, false));
        open_clip(&app, cx);
        cx.simulate_keystrokes("f");
        assert_eq!(full(cx), (true, true, true));
        // The bar skips, within the trim.
        app.update(cx, |app, cx| {
            let e = app.editor.as_mut().unwrap();
            e.end = e.duration / 2.0;
            cx.notify();
        });
        cx.run_until_parked();
        let bar = cx.update(|_, cx| app.read(cx).full.as_ref().unwrap().bar.get());
        assert!(bar.size.width > px(100.), "{bar:?}");
        cx.simulate_click(bar.center(), Default::default());
        cx.update(|_, cx| {
            let e = app.read(cx).editor.as_ref().unwrap();
            assert!(e.playing && (e.playhead / e.duration - 0.25).abs() < 0.02, "{} of {}", e.playhead, e.duration);
        });
        // Dragging along it, and off it into the picture.
        let on_bar = |frac: f32| point(bar.origin.x + bar.size.width * frac, bar.center().y);
        cx.simulate_mouse_down(on_bar(0.1), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(on_bar(0.8), MouseButton::Left, Default::default());
        let head = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let e = app.read(cx).editor.as_ref().unwrap();
                (e.playing, (e.playhead / e.duration * 100.).round())
            })
        };
        assert_eq!(head(cx), (false, 40.));
        let off = point(on_bar(0.6).x, px(100.));
        cx.simulate_mouse_move(off, MouseButton::Left, Default::default());
        assert_eq!(head(cx), (false, 30.));
        cx.simulate_mouse_up(off, MouseButton::Left, Default::default());
        assert_eq!(head(cx), (true, 30.));
        // A click on the picture pauses it.
        cx.simulate_click(off, Default::default());
        assert!(!head(cx).0);
        // Escape goes back to the editor, not out of it.
        cx.simulate_keystrokes("escape");
        assert_eq!(full(cx), (false, false, true));
        // The button does the same, and closing the clip gives the window back.
        app.update_in(cx, |app, window, cx| app.toggle_full(window, cx));
        assert_eq!(full(cx), (true, true, true));
        app.update(cx, |app, cx| app.show_settings(cx));
        assert_eq!(full(cx), (false, false, false));
    }

    #[gpui::test]
    fn the_warning_sign_explains_missing_sound(cx: &mut TestAppContext) {
        use pirouette_core::settings::{AudioPart, AudioTrouble, RecorderStatus};
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let status = |troubles: Vec<AudioTrouble>| RecorderStatus { audio_troubles: troubles, replay_seconds: 60, ..Default::default() };
        let set = |s: RecorderStatus, cx: &mut gpui::VisualTestContext| {
            app.update(cx, |app, cx| {
                app.status = Some(s);
                cx.notify();
            });
            cx.run_until_parked();
        };
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| app.read(cx).help.is_some())
        };
        // Right above Settings, at the end of the line.
        let sign = cx.update(|window, _| point(px(SIDE_W - 28.), window.viewport_size().height - px(66.)));
        set(status(vec![]), cx);
        cx.simulate_click(sign, Default::default());
        assert!(!open(cx), "nothing is wrong");
        let gone = AudioTrouble { part: AudioPart::Mic, code: 0x8007_0490, device: String::new() };
        set(status(vec![gone]), cx);
        cx.simulate_click(sign, Default::default());
        assert!(open(cx));
        cx.simulate_keystrokes("escape");
        assert!(!open(cx));
        cx.simulate_click(sign, Default::default());
        cx.simulate_click(point(px(700.), px(100.)), Default::default());
        assert!(!open(cx), "a click elsewhere closes it");
        cx.simulate_click(sign, Default::default());
        assert!(open(cx));
        set(status(vec![]), cx);
        assert!(!open(cx), "it works again");
    }

    #[gpui::test]
    fn help_leads_to_the_audio_settings(cx: &mut TestAppContext) {
        use crate::settings::Pick;
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        app.update(cx, |app, cx| app.show_audio_settings(cx));
        for _ in 0..3 {
            app.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        let at = cx.update(|_, cx| app.read(cx).pick_places.borrow()[&Pick::Output]);
        assert!(at.top() > px(0.) && at.top() < px(TOP_H + 200.), "{at:?}");
    }

    #[gpui::test]
    fn a_click_on_a_tab_slides_its_highlight(cx: &mut TestAppContext) {
        use crate::settings::Pick;
        use crate::view_settings::Part;
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        app.update(cx, |app, cx| app.show_settings(cx));
        cx.run_until_parked();
        let state = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let app = app.read(cx);
                (app.part, app.part_pill.target(), app.pick_places.borrow().contains_key(&Pick::Fps))
            })
        };
        assert_eq!(state(cx), (Part::Saving, 0.0, false));
        app.update(cx, |app, _| app.settings_scroll.set_offset(point(px(0.), px(-50.))));
        // The second tab, whether it shows its name or only the icon.
        let named = cx.update(|_, cx| app.read(cx).main_w) >= 768.;
        let x = SIDE_W + 26. + if named { 116. + 4. + 58. } else { 44. + 4. + 22. };
        cx.simulate_click(point(px(x), px(TOP_H + 34. + 14. + 18.)), Default::default());
        cx.run_until_parked();
        assert_eq!(state(cx), (Part::Video, 1.0, true));
        assert_eq!(cx.update(|_, cx| app.read(cx).settings_scroll.offset().y), px(0.), "each tab starts at its top");
        // It stays there for the next visit.
        app.update(cx, |app, cx| {
            app.tab = Tab::Clips;
            app.show_settings(cx);
        });
        assert_eq!(state(cx).0, Part::Video);
    }

    #[gpui::test]
    fn the_compress_size_decides_what_fits(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        app.update(cx, |app, _| {
            assert!(app.fits(44_000_000) && !app.fits(50_000_001) && app.limit() == "50 MB");
            app.config.compress_mb = 20;
            assert!(app.fits(20_000_000) && !app.fits(44_000_000) && app.limit() == "20 MB");
        });
    }

    #[gpui::test]
    fn the_memory_switches_start_off_and_turn_on(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        for key in ["only_in_games", "tight_buffer", "less_video_memory", "log_memory"] {
            app.update(cx, |app, cx| {
                let start = app.config.clone();
                assert_eq!(app.config.flag(key).copied(), Some(false), "{key}");
                app.toggle_setting(key, cx);
                assert_eq!(app.config.flag(key).copied(), Some(true), "{key}");
                app.toggle_setting(key, cx);
                assert_eq!(app.config, start, "{key}");
            });
        }
    }

    #[gpui::test]
    fn start_with_windows_leaves_opening_the_window_alone(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let mut flip = || {
            app.update(cx, |app, cx| {
                let before = app.config.clone();
                app.toggle_setting("start_with_windows", cx);
                assert_eq!(app.config.open_window_on_start, before.open_window_on_start);
                assert_ne!(app.config.start_with_windows, before.start_with_windows);
            })
        };
        flip();
        flip();
    }
}
