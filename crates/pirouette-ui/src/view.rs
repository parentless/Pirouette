//! Root view: the window's layout, window buttons, footer, context menu,
//! toast and keyboard handling.
use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, Context, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Render, Window, WindowControlArea, canvas, div, point, px,
};

use std::time::Instant;

use pirouette_core::settings::COMPRESS_SIZES;

use crate::anim;
use crate::app::{Act, PirouetteApp, Tab};
use crate::icons::Icon;
use crate::settings::Pick;
use crate::theme::{MENU as MENU_BG, *};
use crate::view_side::{NARROW_BELOW, SIDE_NARROW_W, SIDE_W, Tip, double_click_zooms};
use crate::widgets::Tnum;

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

pub const MENU: [MenuItem; 7] = [
    item(Act::Play, "Play", Icon::Play, "↵"),
    item(Act::Edit, "Edit", Icon::Cut, "E"),
    item(Act::Show, "Show in folder", Icon::Folder, ""),
    item(Act::Compress, "Compress", Icon::Shrink, "Ctrl D"),
    item(Act::CompressTo, "Compress to", Icon::Shrink, ""),
    item(Act::Copy, "Copy file", Icon::Copy, "Ctrl C"),
    MenuItem { act: Act::Delete, label: "Delete", icon: Icon::Trash, kbd: "Del", sep_before: true },
];

pub const SHOT_MENU: [MenuItem; 5] = [
    item(Act::Edit, "Edit", Icon::Pen, "↵"),
    item(Act::Open, "Open in default app", Icon::Full, ""),
    item(Act::CopyPicture, "Copy picture", Icon::Copy, "Ctrl C"),
    item(Act::Show, "Show in folder", Icon::Folder, ""),
    MenuItem { act: Act::Delete, label: "Delete", icon: Icon::Trash, kbd: "Del", sep_before: true },
];

/// For several at once.
pub const GROUP_MENU: [MenuItem; 1] = [item(Act::Delete, "Delete", Icon::Trash, "Del")];

const MENU_W: f32 = 236.0;
const ITEM_H: f32 = 32.0;
/// The item with a line of explanation under its name.
const ITEM2_H: f32 = 45.0;
const SEP_H: f32 = 11.0;
const MENU_PAD: f32 = 5.0;
/// The menu of sizes next to "Compress to".
const SIZES_W: f32 = 156.0;
const SIZES_GAP: f32 = 5.0;
const SIZES_H: f32 = COMPRESS_SIZES.len() as f32 * ITEM_H + 2.0 * MENU_PAD;

/// Items with a line of explanation under their name.
fn two_lines(act: Act) -> bool {
    matches!(act, Act::Compress | Act::CompressTo)
}

fn item_height(it: &MenuItem) -> f32 {
    let h = if two_lines(it.act) { ITEM2_H } else { ITEM_H };
    if it.sep_before { h + SEP_H } else { h }
}

/// A menu's real height, so it can be kept inside the window.
fn menu_height(items: &[MenuItem]) -> f32 {
    items.iter().map(item_height).sum::<f32>() + 2.0 * MENU_PAD
}

/// Where the sizes go when the menu is at `x`, `y`: to the right of "Compress
/// to", or to the left if there's no room.
fn sizes_place(x: f32, y: f32, (w, h): (f32, f32)) -> (f32, f32) {
    let right = x + MENU_W + SIZES_GAP;
    let left = x - SIZES_GAP - SIZES_W;
    let most = w - SIZES_W - 8.0;
    let at = if right <= most || left < 4.0 { right.min(most) } else { left };
    // The first size is level with the item.
    let above: f32 = MENU.iter().take_while(|it| it.act != Act::CompressTo).map(item_height).sum();
    (at, (y + above).min(h - SIZES_H - 8.0).max(4.0))
}

/// The next of `items` (as in `Menu::sel`) that can be chosen, going `dir`
/// from `from`.
fn step_menu(items: std::ops::Range<usize>, from: Option<usize>, dir: i32, enabled: impl Fn(usize) -> bool) -> Option<usize> {
    let (first, n) = (items.start as i32, items.len() as i32);
    let mut i = from.filter(|s| items.contains(s)).map_or(if dir > 0 { -1 } else { n }, |s| s as i32 - first);
    for _ in 0..n {
        i = (i + dir).rem_euclid(n);
        let item = (first + i) as usize;
        if enabled(item) {
            return Some(item);
        }
    }
    None
}

/// The clips' items, or the sizes.
fn menu_items(sizes: bool) -> std::ops::Range<usize> {
    if sizes { MENU.len()..MENU.len() + COMPRESS_SIZES.len() } else { 0..MENU.len() }
}

/// The box around a menu's items.
fn menu_box(id: &'static str, x: f32, y: f32, w: f32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .p(px(MENU_PAD))
        .flex()
        .flex_col()
        .bg(c(MENU_BG))
        .rounded(px(9.))
        .occlude()
        .shadow(vec![
            BoxShadow { color: ca(MENU_EDGE, 0xff).into(), offset: point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(1.) },
            BoxShadow { color: ca(0x000000, 0xaa).into(), offset: point(px(0.), px(14.)), blur_radius: px(34.), spread_radius: px(0.) },
        ])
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
            .relative()
            .size_full()
            .flex()
            .bg(c(MAIN))
            .text_color(c(TEXT))
            .text_size(px(13.))
            .line_height(px(18.))
            .when(crate::has_inter(), |d| d.font_family("Inter"))
            .child(self.follow_pointer(cx))
            // Holds the keyboard focus; its keys bubble up to `on_key`.
            .child(div().absolute().size_0().track_focus(&self.focus));
        if let Some(full) = self.render_full(cx) {
            return root.child(full).children(self.render_toast()).into_any_element();
        }

        let settings = !self.editing() && self.tab == Tab::Settings;
        let (body, at_top): (AnyElement, bool) = if self.editor.is_some() {
            let at_top = self.editor_scroll.offset().y >= px(-1.);
            (self.render_editor(window, cx).into_any_element(), at_top)
        } else if self.markup.is_some() {
            (self.render_markup(window, cx), true)
        } else if settings {
            // Nothing scrolls into its top strip.
            (self.render_settings(window, cx).into_any_element(), true)
        } else if self.tab == Tab::Shots {
            let at_top = self.shots_at_top();
            (self.render_shots(window, cx).into_any_element(), at_top)
        } else {
            let at_top = self.clips_at_top();
            (self.render_clips(window, cx).into_any_element(), at_top)
        };
        let hint = self.hint_space();
        let deleted = self.render_deleted(window, cx);
        let footer = if self.markup.is_some() {
            Some(self.render_markup_footer(window, cx).into_any_element())
        } else {
            self.editor.is_some().then(|| self.render_editor_footer(window, cx).into_any_element())
        };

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
            .child(div().relative().flex_1().min_h_0().flex().flex_col().pb(px(hint)).child(body))
            .children(footer)
            .children(deleted)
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
    /// Hears every move of the pointer and every release, whatever is under it:
    /// a drag goes on over buttons, menus and the drawer.
    fn follow_pointer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let app = cx.entity();
        let listen = move |_, _, window: &mut Window, _: &mut gpui::App| {
            let on_move = app.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase.capture() {
                    on_move.update(cx, |this, cx| this.on_move(ev, cx));
                }
            });
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase.capture() && ev.button == MouseButton::Left {
                    app.update(cx, |this, cx| this.on_up(cx));
                }
            });
        };
        canvas(|_, _, _| {}, listen).absolute().size_0()
    }

    pub fn on_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.stir(Some(ev.position), cx);
        if self.bin.pull.is_some() {
            match ev.pressed_button {
                Some(MouseButton::Left) => self.pull_drawer(f32::from(ev.position.y), self.drawer_travel(), cx),
                _ => self.drop_drawer(cx),
            }
            return;
        }
        if self.full.is_some() && ev.pressed_button == Some(MouseButton::Left) {
            if self.editor.as_ref().is_some_and(|e| e.drag.is_some()) {
                self.full_seek(ev.position.x);
                cx.notify();
            }
            return;
        }
        if self.move_picture(ev.position, ev.pressed_button, cx) {
            return;
        }
        if self.markup.as_ref().is_some_and(|m| m.live.is_some()) {
            match ev.pressed_button {
                Some(MouseButton::Left) => self.drag_mark(ev.position, cx),
                _ => self.drop_mark(cx),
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
        self.drop_drawer(cx);
        self.drop_mark(cx);
        if let Some(m) = self.markup.as_mut().filter(|m| m.view.grab.is_some_and(|(_, button)| button == MouseButton::Left)) {
            m.view.grab = None;
        }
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
            if self.editor.as_ref().is_none_or(|e| e.busy.is_none()) && self.markup.as_ref().is_none_or(|m| m.busy.is_none()) {
                let focus = self.search.read(cx).focus.clone();
                window.focus(&focus);
                self.search.update(cx, |s, cx| s.select_all(cx));
                cx.notify();
            }
            return;
        }
        if self.markup.is_some() {
            return self.markup_key(ev, cx);
        }
        if self.bin.open {
            if k == "z" && m.secondary() {
                return self.undo_delete(cx);
            }
            return self.drawer_key(ev, cx);
        }
        if self.editor.is_some() {
            if (k == "f" && !m.secondary()) || (k == "escape" && self.full.is_some()) {
                return self.toggle_full(window, cx);
            }
            self.editor_key(k, m.shift, cx);
            return;
        }
        if k == "z" && m.secondary() {
            return self.undo_delete(cx);
        }
        if self.tab == Tab::Shots {
            return self.shots_key(ev, cx);
        }
        if self.tab != Tab::Clips {
            if k == "escape" {
                self.tab = self.side;
                cx.notify();
            }
            return;
        }
        let many = self.grouped() > 0;
        // Everything but Delete acts on the clip the hero shows, and on nothing
        // with several picked.
        let shown = self.hero_clip().map(|c| c.path.clone());
        let act = match k {
            "enter" => Some(Act::Play),
            "e" if !m.secondary() => Some(Act::Edit),
            "d" if m.secondary() => Some(Act::Compress),
            "c" if m.secondary() => Some(Act::Copy),
            // Holding the key down doesn't delete one after another.
            "delete" | "backspace" if ev.is_held => None,
            "delete" => return self.delete_selected(cx),
            "backspace" if cfg!(target_os = "macos") => return self.delete_selected(cx),
            "left" => return self.move_focus(-1, 0, m.shift, cx),
            "right" => return self.move_focus(1, 0, m.shift, cx),
            "up" => return self.move_focus(0, -1, m.shift, cx),
            "down" => return self.move_focus(0, 1, m.shift, cx),
            "escape" if many => {
                self.ungroup();
                cx.notify();
                None
            }
            "menu" => return self.menu_from_keyboard(cx),
            "f10" if m.shift => return self.menu_from_keyboard(cx),
            _ => None,
        };
        if let (Some(act), Some(p), false) = (act, shown, many) {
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

    pub fn menu_from_keyboard(&mut self, cx: &mut Context<Self>) {
        let path = if self.tab == Tab::Shots {
            if self.shots.focused_pos().is_none() {
                self.shots.selected = None;
                self.move_in_shots(0, 0, false, cx);
            }
            self.shots.selected.clone()
        } else {
            if self.focused_pos().is_none() {
                self.selected = None;
                self.move_focus(0, 0, false, cx);
            }
            self.selected.clone()
        };
        if let Some(p) = path {
            let b = self.sel_bounds.get();
            let pos = point(b.origin.x + px(28.), b.origin.y + px(28.));
            self.open_menu(p, pos, false, cx);
        }
    }

    /// Whether something in the menu (as in `Menu::sel`) can be used on `path`.
    fn menu_enabled(&self, path: &std::path::Path, i: usize) -> bool {
        let items = self.menu.as_ref().map_or(&MENU[..], |m| m.items);
        let act = items.get(i).map_or(Act::CompressTo, |it| it.act);
        if !two_lines(act) {
            return true;
        }
        let Some(clip) = self.clip(path).filter(|_| !self.jobs.contains_key(path)) else { return false };
        match (act, i.checked_sub(MENU.len())) {
            (_, Some(size)) => Self::can_get_to(clip, COMPRESS_SIZES[size]).is_ok(),
            (Act::Compress, _) => !self.fits(clip.size),
            _ => COMPRESS_SIZES.iter().any(|&mb| Self::can_get_to(clip, mb).is_ok()),
        }
    }

    fn menu_key(&mut self, k: &str, cx: &mut Context<Self>) {
        let Some(m) = self.menu.as_ref() else { return };
        let (sel, path, items) = (m.sel, m.path.clone(), m.items);
        let size = sel.and_then(|s| s.checked_sub(MENU.len()));
        let choose = |this: &mut Self, sel: Option<usize>, cx: &mut Context<Self>| {
            if let Some(m) = this.menu.as_mut() {
                m.sel = sel;
            }
            cx.notify();
        };
        match k {
            "escape" => self.close_menu(true, cx),
            "down" | "up" => {
                let dir = if k == "down" { 1 } else { -1 };
                let range = if size.is_some() { menu_items(true) } else { 0..items.len() };
                let next = step_menu(range, sel, dir, |i| self.menu_enabled(&path, i));
                if size.is_none() {
                    self.show_sizes(false, cx);
                }
                choose(self, next, cx);
            }
            "left" if size.is_some() => {
                self.show_sizes(false, cx);
                choose(self, MENU.iter().position(|it| it.act == Act::CompressTo), cx);
            }
            "enter" | "right" => {
                let Some(s) = sel.filter(|&s| self.menu_enabled(&path, s)) else { return };
                match (items.get(s).map(|it| it.act), size) {
                    (Some(Act::CompressTo), _) => {
                        self.show_sizes(true, cx);
                        let first = step_menu(menu_items(true), None, 1, |i| self.menu_enabled(&path, i));
                        choose(self, first, cx);
                    }
                    (Some(act), _) if k == "enter" => self.run_act(act, path, cx),
                    (_, Some(size)) if k == "enter" => self.pick_size(path, COMPRESS_SIZES[size], cx),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn pick_size(&mut self, path: std::path::PathBuf, mb: u32, cx: &mut Context<Self>) {
        self.close_menu(false, cx);
        self.compress(&path, mb, cx);
    }

    /// The menu of sizes. It comes out of the first one, as far as it's open.
    fn render_sizes(&self, path: &std::path::Path, (x, y): (f32, f32), open: f32, sel: Option<usize>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let away = if anim::reduced_motion() { 0.0 } else { (1.0 - open) * 6.0 };
        let sizes = COMPRESS_SIZES.iter().enumerate().map(|(i, &mb)| {
            let (name, note) = Pick::CompressSize.describe(mb);
            let row = div()
                .id(("size", i))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .w_full()
                .h(px(ITEM_H))
                .px(px(9.))
                .rounded(px(6.))
                .whitespace_nowrap()
                .tnum()
                .child(name)
                .child(div().text_size(px(11.5)).text_color(c(DIM)).child(note));
            let can = self.clip(path).map_or(Err(""), |clip| Self::can_get_to(clip, mb));
            let p = path.to_path_buf();
            match can {
                Ok(()) => row
                    .cursor_pointer()
                    .when(sel == Some(MENU.len() + i), |d| d.bg(c(SEL)))
                    .hover(|s| s.bg(c(SEL)))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_size(p.clone(), mb, cx))),
                Err(why) => row
                    .opacity(0.45)
                    .cursor_not_allowed()
                    .tooltip(move |_, cx| cx.new(|_| Tip::note(why)).into()),
            }
        });
        menu_box("sizes", x - away, y, SIZES_W)
            .opacity(open)
            // The mouse got here: stay, whatever it crossed on the way.
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if *over {
                    this.rest_on(true, cx);
                }
            }))
            .children(sizes)
    }

    fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.menu.as_ref()?;
        let now = Instant::now();
        let (sizes, open) = (m.sizes.value(now), m.sizes.target() == 1.0);
        if !m.sizes.done(now) {
            window.request_animation_frame();
        }
        let (path, items, ver, closing, animate, sel) = (m.path.clone(), m.items, m.ver, m.closing, m.animate, m.sel);
        let vp = window.viewport_size();
        let x = f32::from(m.pos.x).min(f32::from(vp.width) - MENU_W - 8.0).max(4.0);
        let y = f32::from(m.pos.y).min(f32::from(vp.height) - menu_height(items) - 8.0).max(4.0);
        let size = self.clip(&path).map_or(0, |c| c.size);

        let many = self.is_grouped(&path).then(|| format!("Delete {}", self.group_count()));
        let mut panel = menu_box("menu", x, y, MENU_W);
        for (i, it) in items.iter().enumerate() {
            if it.sep_before {
                panel = panel.child(div().flex_none().h(px(1.)).mx(px(4.)).my(px(5.)).bg(c(0x34262a)));
            }
            let enabled = self.menu_enabled(&path, i);
            let danger = it.act == Act::Delete;
            let two = two_lines(it.act);
            let note = two.then(|| {
                if it.act == Act::CompressTo {
                    if enabled || self.jobs.contains_key(&path) {
                        "Pick another size".to_string()
                    } else {
                        "No size here fits this clip".to_string()
                    }
                } else if size > 0 && self.fits(size) {
                    format!("Already under {}", self.limit())
                } else if !enabled {
                    "Already compressing".to_string()
                } else {
                    format!("Down to {}", self.limit())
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
                        .child(div().child(many.clone().unwrap_or_else(|| it.label.into())))
                        .children(note.map(|n| {
                            div().text_size(px(11.5)).line_height(px(15.)).text_color(c(DIM)).truncate().child(n)
                        })),
                )
                .when(!it.kbd.is_empty(), |d| {
                    d.child(div().flex_none().text_size(px(11.5)).text_color(c(DIM)).child(it.kbd))
                })
                .when(act == Act::CompressTo, |d| {
                    d.child(crate::gfx::icon(Icon::Right, SOFT)).when(open, |d| d.bg(c(SEL)))
                })
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if *over {
                        this.rest_on(act == Act::CompressTo && enabled, cx);
                    }
                }));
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
        let place = sizes_place(x, y, (f32::from(vp.width), f32::from(vp.height)));
        let sizes = (sizes > 0.0).then(|| {
            let sizes = self.render_sizes(&path, place, sizes, sel, cx);
            if closing {
                anim::exit(sizes, ("sizes-out", ver), 100, -4.0).into_any_element()
            } else {
                sizes.into_any_element()
            }
        });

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
        Some(layer.child(panel).children(sizes).into_any_element())
    }

    fn render_toast(&self) -> Option<AnyElement> {
        let t = self.toast.as_ref()?;
        // Not over the line about deleted ones either.
        let bottom = if self.editing() { FOOT_H + 12.0 } else { 14.0 + self.hint_space() };
        let pill = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.))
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
            .child(div().min_w_0().child(t.text.clone()));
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
        assert_eq!(step_menu(0..7, None, 1, not_compress), Some(0));
        assert_eq!(step_menu(0..7, None, -1, not_compress), Some(6));
        assert_eq!(step_menu(0..7, Some(2), 1, not_compress), Some(4));
        assert_eq!(step_menu(0..7, Some(4), -1, not_compress), Some(2));
        assert_eq!(step_menu(0..7, Some(6), 1, not_compress), Some(0));
        assert_eq!(menu_height(&MENU), 5.0 * 32.0 + 2.0 * 45.0 + 11.0 + 10.0);
        assert_eq!(menu_height(&SHOT_MENU), 5.0 * 32.0 + 11.0 + 10.0);
    }

    #[test]
    fn the_sizes_have_keys_of_their_own() {
        // 25, 50 and 100 MB are more than the clip has.
        let small = |i: usize| i < MENU.len() + 4;
        assert_eq!(step_menu(menu_items(true), None, 1, small), Some(7));
        assert_eq!(step_menu(menu_items(true), Some(10), 1, small), Some(7));
        assert_eq!(step_menu(menu_items(true), Some(7), -1, small), Some(10));
        assert_eq!(step_menu(menu_items(true), None, 1, |_| false), None);
    }

    #[test]
    fn the_sizes_open_where_there_is_room() {
        let size = (1120.0, 760.0);
        let above = 3.0 * ITEM_H + ITEM2_H;
        assert_eq!(sizes_place(100.0, 200.0, size), (100.0 + MENU_W + SIZES_GAP, 200.0 + above));
        // At the right edge, and at the bottom.
        assert_eq!(sizes_place(870.0, 200.0, size).0, 870.0 - SIZES_GAP - SIZES_W);
        assert_eq!(sizes_place(100.0, 740.0, size).1, 760.0 - SIZES_H - 8.0);
        // No room on either side in the smallest window: over the menu, but whole.
        let (x, _) = sizes_place(150.0, 10.0, (520.0, 520.0));
        assert_eq!(x + SIZES_W, 512.0);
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
        assert_eq!(accent(cx), "blue");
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
        // Not without a modifier, and not what Record or a screenshot uses.
        cx.simulate_keystrokes("g ctrl-alt-f9 alt-f12");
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
            assert!(app.config.separate_audio_tracks && app.config.detect_apps);
            app.toggle_setting("detect_apps", cx);
            assert!(!app.config.detect_apps);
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
    fn only_a_change_of_a_tracks_app_redraws(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let running = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        app.update(cx, |app, cx| {
            app.config.app_tracks = vec!["Voice: Discord.exe".into(), "Game: cs2".into()];
            app.config.separate_audio_tracks = false;
            app.show_audio_settings(cx);
            assert!(!app.on_running(running(&["discord.exe"])), "the list isn't shown");
            app.config.separate_audio_tracks = true;
            app.running = None;
            assert!(!app.on_running(running(&["discord.exe", "cs2.exe"])), "both open, as assumed");
            assert!(app.on_running(running(&["discord.exe"])), "the game was closed");
            assert!(!app.on_running(running(&["discord.exe", "notepad.exe"])), "not a track");
            assert!(app.on_running(running(&["cs2.exe"])));
        });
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
                (app.part, app.part_pill[0].target(), app.pick_places.borrow().contains_key(&Pick::Fps))
            })
        };
        assert_eq!(state(cx), (Part::Saving, 0.0, false));
        app.update(cx, |app, _| app.settings_scroll.set_offset(point(px(0.), px(-50.))));
        // The second tab, whether it shows its name or only the icon.
        let (left, width) = cx.update(|window, cx| crate::view_settings::tabs(app.read(cx).main_w, window).places[1]);
        let x = SIDE_W + 26. + left + width / 2.;
        cx.simulate_click(point(px(x), px(TOP_H + 34. + 14. + 18.)), Default::default());
        cx.run_until_parked();
        assert_eq!(state(cx), (Part::Video, left, true));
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
            assert!(app.fits(50 << 20) && !app.fits((50 << 20) + 1) && app.limit() == "50 MB");
            app.config.compress_mb = 20;
            assert!(app.fits(20 << 20) && !app.fits((20 << 20) + 1) && app.limit() == "20 MB");
        });
    }

    #[gpui::test]
    fn compress_to_offers_the_sizes_that_make_sense(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        cx.run_until_parked();
        let size = |mb: u32| MENU.len() + COMPRESS_SIZES.iter().position(|&s| s == mb).unwrap();
        let path = std::path::PathBuf::from("a.mp4");
        app.update(cx, |app, cx| {
            let mut clip = crate::library::tests::clip("a");
            (clip.size, clip.duration_secs) = (44 << 20, 60.0);
            app.clips = vec![clip];
            app.open_menu(path.clone(), point(px(300.), px(300.)), false, cx);
            assert!(app.menu_enabled(&path, size(8)) && app.menu_enabled(&path, size(25)));
            assert!(!app.menu_enabled(&path, size(50)), "it can't get bigger");
            // It fits the usual 50 MB, but can still go to a smaller size.
            let item = |act| MENU.iter().position(|it| it.act == act).unwrap();
            assert!(!app.menu_enabled(&path, item(Act::Compress)) && app.menu_enabled(&path, item(Act::CompressTo)));
            app.clips[0].duration_secs = 1200.0;
            assert!(!app.menu_enabled(&path, size(8)), "nothing would be left of it");
            app.clips[0].duration_secs = 60.0;

            // Down to "Compress to", open it, on to 10 MB, and back.
            app.menu.as_mut().unwrap().sel = Some(item(Act::CompressTo));
            app.menu_key("right", cx);
            let state = |app: &PirouetteApp| app.menu.as_ref().map(|m| (m.sizes.target(), m.sel)).unwrap();
            assert_eq!(state(app), (1.0, Some(size(8))));
            app.menu_key("down", cx);
            assert_eq!(state(app), (1.0, Some(size(10))));
            app.menu_key("left", cx);
            assert_eq!(state(app), (0.0, Some(item(Act::CompressTo))));
        });

        // With the mouse: it opens once it rests there, stays open on the way
        // over another item, and closes when that's where it stays.
        app.update(cx, |app, cx| app.open_menu(path.clone(), point(px(300.), px(300.)), true, cx));
        let mut rest = |on: &[bool], ms: u64| {
            for &on in on {
                app.update(cx, |app, cx| app.rest_on(on, cx));
            }
            cx.executor().advance_clock(std::time::Duration::from_millis(ms));
            cx.run_until_parked();
            app.update(cx, |app, _| app.menu.as_ref().unwrap().sizes.target() == 1.0)
        };
        assert!(!rest(&[true, false], 500), "only passing");
        assert!(rest(&[true], 100));
        assert!(rest(&[false, true], 500), "on its way to the sizes");
        assert!(rest(&[false], 100) && !rest(&[], 200));
    }

    #[gpui::test]
    fn screenshot_settings_work_unless_they_are_off(cx: &mut TestAppContext) {
        use crate::settings::Hotkey;
        use crate::view_settings::Part;
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        app.update(cx, |app, cx| {
            app.show_settings(cx);
            app.show_part(Part::Shots, cx);
        });
        cx.run_until_parked();
        // The rows of the first card, at the right: the switch for all of it,
        // then the hotkey for the full screen.
        let right = cx.update(|window, _| window.viewport_size().width);
        let (switch, hotkey) = (point(right - px(64.), px(TOP_H + 184.)), point(right - px(90.), px(TOP_H + 184. + 59.)));
        let state = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let app = app.read(cx);
                (app.config.screenshots, app.hotkey(Hotkey::ShotScreen), app.recording.is_some())
            })
        };
        assert_eq!(state(cx), (true, (1, 0x7a), false));
        cx.simulate_click(hotkey, Default::default());
        assert_eq!(state(cx), (true, (1, 0x7a), true));
        // Taken by the window screenshot, by "Save clip", and then a free one.
        cx.simulate_keystrokes("alt-f12 alt-f10");
        assert_eq!(state(cx), (true, (1, 0x7a), true));
        cx.simulate_keystrokes("ctrl-f12");
        assert_eq!(state(cx), (true, (2, 0x7b), false));
        // Off: its hotkeys can't be changed, and on again they're the same.
        cx.simulate_click(switch, Default::default());
        cx.run_until_parked();
        cx.simulate_click(hotkey, Default::default());
        assert_eq!(state(cx), (false, (2, 0x7b), false));
        cx.simulate_click(switch, Default::default());
        cx.run_until_parked();
        assert_eq!(state(cx), (true, (2, 0x7b), false));
        app.update(cx, |app, cx| {
            app.set_word("shot_format", "jpg", cx);
            assert_eq!(app.config.shot_format, "jpg");
            for key in ["shot_resize", "shot_cursor", "shot_copy", "shot_sound", "shot_notifications"] {
                let before = app.config.flag(key).copied().unwrap();
                app.toggle_setting(key, cx);
                assert_eq!(app.config.flag(key).copied(), Some(!before), "{key}");
            }
            // Not saved and not copied either would be no screenshot at all.
            assert!(app.config.shot_save && !app.config.shot_copy);
            app.toggle_setting("shot_save", cx);
            assert!(!app.config.shot_save && app.config.shot_copy);
            app.toggle_setting("shot_save", cx);
            assert!(app.config.shot_save && app.config.shot_copy);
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
    fn the_administrator_switch_moves_once_windows_agrees(cx: &mut TestAppContext) {
        crate::backend::use_demo();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        app.update(cx, |app, cx| {
            app.toggle_setting("admin_games", cx);
            assert!(app.admin_asking && !app.config.admin_games);
            app.on_admin_games(Err("Windows needs your permission for this".into()), cx);
            assert!(!app.admin_asking && !app.config.admin_games);
            assert!(app.toast.as_ref().is_some_and(|t| t.error));
            app.toggle_setting("admin_games", cx);
            app.on_admin_games(Ok(true), cx);
            assert!(!app.admin_asking && app.config.admin_games);
        });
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
