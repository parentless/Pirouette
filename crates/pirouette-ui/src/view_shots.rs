//! The page with the screenshots: a heading with a filter, and a virtualised
//! grid of cards. Every picture keeps its own shape.
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, KeyDownEvent, ListOffset, MouseButton, MouseDownEvent, ObjectFit,
    SharedString, Stateful, StyledImage, Window, canvas, div, img, list, px,
};
use pirouette_core::clips::ClipInfo;
use pirouette_core::shots::title;

use crate::anim;
use crate::app::{Act, PirouetteApp, ThumbState};
use crate::backend;
use crate::fmt;
use crate::jobs::THUMB_W;
use crate::library::{self, GAP_X, GAP_Y};
use crate::settings::Hotkey;
use crate::shots::KINDS;
use crate::theme::*;
use crate::view_clips::PAD;
use crate::widgets::{Tnum, segment_option, segmented};

/// Where the first row of pictures starts, and the filter over them.
pub const HEAD_H: f32 = 140.0;
const FILTER_TOP: f32 = 94.0;
const KIND_W: f32 = 78.0;
const KIND_NARROW_W: f32 = 70.0;

impl PirouetteApp {
    /// Nothing clickable is under the drag strip.
    pub fn shots_at_top(&self) -> bool {
        let top = self.shots.list.logical_scroll_top();
        self.shots.visible.is_empty() || (top.item_ix == 0 && top.offset_in_item < px(FILTER_TOP - crate::view::TOP_H))
    }

    fn sync_shots(&mut self) {
        let rows = self.shots.visible.len().div_ceil(self.cols);
        let shape = (rows, self.cols, self.main_w.to_bits());
        let list = &self.shots.list;
        match self.shots.shape {
            None => list.reset(rows + 1),
            Some(old) if old != shape => {
                let top = list.logical_scroll_top();
                list.splice(0..list.item_count(), rows + 1);
                list.scroll_to(top);
            }
            _ => {}
        }
        self.shots.shape = Some(shape);
        match self.shots.reveal.take().map(|pos| pos / self.cols) {
            Some(0) => list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) }),
            Some(row) => list.scroll_to_reveal_item(row + 1),
            None => {}
        }
    }

    pub fn render_shots(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.cols = library::columns(self.main_w - 2.0 * PAD);
        self.sync_shots();
        let now = Instant::now();
        let filter = self.slide("shot_kind", now);
        if !self.slides["shot_kind"].done(now) {
            window.request_animation_frame();
        }
        list(self.shots.list.clone(), cx.processor(move |this, ix: usize, window, cx| {
            if ix == 0 { this.render_shots_head(filter, cx) } else { this.render_shots_row(ix - 1, window, cx) }
        }))
        .flex_1()
        .min_h_0()
        .w_full()
    }

    /// Why there's nothing to see.
    fn no_shots(&self) -> String {
        if !self.query.is_empty() {
            return format!("Nothing matches “{}”. Try a name or a game.", self.query);
        }
        if !self.shots.found.is_empty() {
            return "None of this kind.".into();
        }
        if !self.shots.loaded {
            return String::new();
        }
        if !self.config.screenshots {
            return "Nothing here. Taking screenshots is off, under Settings > Screenshots.".into();
        }
        if !self.config.shot_save {
            return "Nothing here. Screenshots are only copied, not saved, as set under Settings > Screenshots.".into();
        }
        let ways = [
            (Hotkey::ShotScreen, "for the full screen"),
            (Hotkey::ShotWindow, "for the window you're in"),
            (Hotkey::ShotPick, "to pick a part"),
        ];
        let ways = ways.into_iter().filter(|(hotkey, _)| self.hotkey(*hotkey).1 != 0).map(|(hotkey, what)| {
            let (modifiers, key) = self.hotkey(hotkey);
            format!("{} {what}", backend::hotkey_name(modifiers, key))
        });
        let ways: Vec<String> = ways.collect();
        match ways.split_last() {
            None => "Nothing here yet. Set a hotkey under Settings > Screenshots to take one.".into(),
            Some((one, [])) => format!("Nothing here yet. Press {one}."),
            Some((last, rest)) => format!("Nothing here yet. Press {}, or {last}.", rest.join(", ")),
        }
    }

    fn render_shots_head(&mut self, filter: f32, cx: &mut Context<Self>) -> AnyElement {
        let n = self.shots.visible.len();
        let line = if n == 0 {
            self.no_shots()
        } else if self.narrow {
            fmt::shots(n)
        } else {
            let size = fmt::total(self.shots.shown().map(|s| s.size).sum());
            let found = if self.query.is_empty() { String::new() } else { format!("  ·  Results for “{}”", self.query) };
            format!("{}  ·  {size}{found}", fmt::shots(n))
        };
        // Without pictures there's nothing to filter, and the line needs the room.
        let kinds = (!self.shots.found.is_empty()).then(|| {
            let w = if self.narrow { KIND_NARROW_W } else { KIND_W };
            let mut row = segmented(filter, w);
            for (i, (kind, name)) in KINDS.into_iter().enumerate() {
                let option = segment_option(("shot-kind", i), name, self.shots.kind == kind, w);
                row = row.child(option.on_click(cx.listener(move |this, _, _, cx| this.set_shot_kind(kind, cx))));
            }
            row
        });
        let title: SharedString = match self.shots.game.as_str() {
            library::ALL => "Screenshots".into(),
            game => format!("{} screenshots", fmt::game(game)).into(),
        };
        let title = div().text_size(px(27.)).line_height(px(34.)).font_weight(FontWeight::BOLD).truncate().child(title);
        div()
            .w_full()
            .h(px(HEAD_H))
            .pt(px(46.))
            .px(px(PAD))
            .child(title)
            .child(
                div()
                    .mt(px(if kinds.is_some() { FILTER_TOP - 80. } else { 5. }))
                    .flex()
                    .items_center()
                    .gap(px(20.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(c(SOFT))
                            .tnum()
                            .when(kinds.is_some(), |d| d.truncate())
                            .child(line),
                    )
                    .children(kinds),
            )
            .into_any_element()
    }

    fn render_shots_row(&mut self, row: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let cols = self.cols;
        let cw = library::card_width(self.main_w - 2.0 * PAD, cols).floor();
        let ch = library::card_height(cw);
        let last = (row + 1) * cols >= self.shots.visible.len();
        let mut line = div().flex().items_start().gap(px(GAP_X)).px(px(PAD)).w_full().h(px(ch + if last { 24. } else { GAP_Y }));
        for pos in row * cols..(row + 1) * cols {
            let Some(&i) = self.shots.visible.get(pos) else { break };
            let shot = self.shots.found[i].clone();
            line = line.child(self.render_shot_card(pos, &shot, (cw, ch), window, cx));
        }
        line.into_any_element()
    }

    /// The whole screenshot, whatever its shape. Fills its parent.
    pub fn shot_picture(&self, shot: &ClipInfo) -> AnyElement {
        match self.thumbs.get(&shot.path).map(|t| &t.state) {
            Some(ThumbState::Ready(i)) => {
                // One that's smaller than the card isn't blown up.
                let small = shot.width <= THUMB_W && shot.height <= THUMB_W * 9 / 16;
                let fit = if small { ObjectFit::ScaleDown } else { ObjectFit::Contain };
                img(i.clone()).absolute().top_0().left_0().size_full().rounded(px(7.)).object_fit(fit).into_any_element()
            }
            Some(ThumbState::Loading) => div().into_any_element(),
            _ => crate::widgets::missing_media(30.).into_any_element(),
        }
    }

    fn render_shot_card(&mut self, pos: usize, shot: &ClipInfo, (cw, ch): (f32, f32), window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        self.want_thumb(shot, &shot.path);
        let path = shot.path.clone();
        let selected = self.shots.selected.as_ref() == Some(&path);
        let grouped = self.is_grouped(&path);
        let group: SharedString = format!("shot-{pos}").into();
        let outline = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(7.))
            .group_hover(group.clone(), |s| s.bg(ca(0xffffff, 0x12)))
            .when(grouped, |d| d.bg(ca(RED, 0x30)))
            .map(|d| match selected || grouped {
                true => d.border(px(1.5)).border_color(c(RED)),
                false => d.border_1().border_color(ca(0xffffff, 0x12)),
            });
        let thumb = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px((cw * 9.0 / 16.0).round()))
            .rounded(px(7.))
            .bg(c(FIELD))
            .child(self.shot_picture(shot))
            .child(outline);

        // Not every file is a picture that can be read.
        let size = if shot.width > 0 { format!("{} × {}", shot.width, shot.height) } else { fmt::size(shot.size) };
        let when = fmt::stamp(shot.taken);
        let sub = if when.is_empty() { size } else { format!("{size}  ·  {when}") };

        let (p_click, p_menu) = (path.clone(), path.clone());
        let mut card = div()
            .id(("shot", pos))
            .cursor_pointer()
            .group(group)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .w(px(cw))
            .h(px(ch))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.click_card(&p_click, ev.modifiers());
                window.focus(&this.focus);
                if ev.click_count() >= 2 && ev.modifiers() == Default::default() {
                    this.run_act(Act::Edit, p_click.clone(), cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| this.open_menu(p_menu.clone(), ev.position, true, cx)),
            )
            .child(thumb)
            .child(div().mt(px(13.)).font_weight(FontWeight::MEDIUM).truncate().child(title(&shot.file_name)))
            .child(div().text_size(px(12.)).line_height(px(17.)).text_color(c(DIM)).tnum().truncate().child(sub));
        if selected {
            let cell = self.sel_bounds.clone();
            card = card.child(canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full());
        }
        card = self.draggable(card, &path);
        let card = anim::appear(card, self.fresh.get(&path).copied(), 0, 150, 0.0, window);
        anim::appear(card, self.entrance.epoch_at, 0, 160, 0.0, window)
    }

    pub fn shots_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        let act = match ev.keystroke.key.as_str() {
            "left" => return self.move_in_shots(-1, 0, m.shift, cx),
            "right" => return self.move_in_shots(1, 0, m.shift, cx),
            "up" => return self.move_in_shots(0, -1, m.shift, cx),
            "down" => return self.move_in_shots(0, 1, m.shift, cx),
            "menu" => return self.menu_from_keyboard(cx),
            "f10" if m.shift => return self.menu_from_keyboard(cx),
            // Holding a key down doesn't open or delete one after another.
            _ if ev.is_held => return,
            "escape" => {
                self.ungroup();
                return cx.notify();
            }
            "delete" => Act::Delete,
            "backspace" if cfg!(target_os = "macos") => Act::Delete,
            // The rest is for one at a time.
            _ if self.grouped() > 0 => return,
            "enter" => Act::Edit,
            "e" if !m.secondary() => Act::Edit,
            "c" if m.secondary() => Act::CopyPicture,
            _ => return,
        };
        // Only for one the user picked, and that's still listed.
        if let Some(path) = self.shots.focused_pos().and(self.shots.selected.clone()) {
            self.run_act(act, path, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Tab;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point};
    use pirouette_core::shots::Kind;
    use std::path::PathBuf;
    use std::time::Duration;

    const NAMES: [&str; 4] = [
        "cs2 2026-12-22 10-00-00.png",
        "desktop 2026-12-21 10-00-00 (window).png",
        "cs2 2026-12-20 10-00-00 (area).jpg",
        "apex 2026-12-19 10-00-00.png",
    ];

    /// The Screenshots page with real pictures in a folder of its own.
    fn open<'a>(name: &str, cx: &'a mut TestAppContext) -> (Entity<PirouetteApp>, &'a mut VisualTestContext, PathBuf) {
        backend::use_demo();
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("pirouette-shots-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, (w, h)) in NAMES.iter().zip([(640, 360), (400, 500), (90, 40), (640, 360)]) {
            image::RgbImage::from_pixel(w, h, image::Rgb([200, 40, 60])).save(dir.join(name)).unwrap();
        }
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let folder = dir.clone();
        app.update(cx, |app, cx| {
            app.config.shot_folder = folder.clone();
            app.config.save_folder = folder.join("clips");
            app.scan_again();
            app.show_side(Tab::Shots, cx);
        });
        until(&app, cx, |app| app.shots.found.len() == 4);
        (app, cx, dir)
    }

    /// The work happens on real threads.
    fn until(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, done: impl Fn(&PirouetteApp) -> bool) {
        let start = Instant::now();
        loop {
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            if cx.update(|_, cx| done(app.read(cx))) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "it never happened");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn names(app: &PirouetteApp) -> Vec<&str> {
        app.shots.shown().map(|s| s.file_name.as_str()).collect()
    }

    fn card(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, col: usize) -> gpui::Point<gpui::Pixels> {
        let (main, cols) = cx.update(|_, cx| (app.read(cx).main_w, app.read(cx).cols));
        let cw = library::card_width(main - 2.0 * PAD, cols).floor();
        let left = cx.update(|window, _| f32::from(window.viewport_size().width)) - main + PAD;
        point(px(left + col as f32 * (cw + GAP_X) + cw / 2.0), px(HEAD_H + 50.))
    }

    #[gpui::test]
    fn the_filter_and_the_search_work_together(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("filter", cx);
        assert_eq!(cx.update(|_, cx| names(app.read(cx)).join("|")), NAMES.join("|"));
        let w = cx.update(|window, _| f32::from(window.viewport_size().width));
        let mut pick = |i: usize| {
            let x = w - PAD - 3. - KIND_W * (KINDS.len() - i) as f32 + KIND_W / 2.;
            cx.simulate_click(point(px(x), px(FILTER_TOP + 16.)), Modifiers::default());
            cx.run_until_parked();
            cx.update(|_, cx| (app.read(cx).shots.kind, names(app.read(cx)).join("|")))
        };
        assert_eq!(pick(1), (Some(Kind::Screen), [NAMES[0], NAMES[3]].join("|")));
        assert_eq!(pick(2), (Some(Kind::Window), NAMES[1].into()));
        assert_eq!(pick(3), (Some(Kind::Area), NAMES[2].into()));
        app.update(cx, |app, cx| app.search.update(cx, |s, cx| s.set_text("apex", cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| app.read(cx).tab == Tab::Shots && names(app.read(cx)).is_empty()));
        assert_eq!(cx.update(|_, cx| app.read(cx).no_shots()), "Nothing matches “apex”. Try a name or a game.");
        app.update(cx, |app, cx| app.set_shot_kind(None, cx));
        assert_eq!(cx.update(|_, cx| names(app.read(cx)).join("|")), NAMES[3]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn pictures_keep_their_shape(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("shape", cx);
        app.update(cx, |_, cx| cx.notify());
        let ready = |app: &PirouetteApp| {
            let is = |t: &&crate::app::Thumb| matches!(t.state, ThumbState::Ready(_));
            app.thumbs.iter().filter(|(p, t)| p.starts_with(&app.config.shot_folder) && is(t)).count()
        };
        until(&app, cx, |app| ready(app) >= app.cols.min(4));
        let size = |name: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| match app.read(cx).thumbs.get(&dir.join(name)).map(|t| &t.state) {
                Some(ThumbState::Ready(i)) => Some((i.size(0).width.0, i.size(0).height.0)),
                _ => None,
            })
        };
        assert_eq!(size(NAMES[0], cx), Some((320, 180)));
        assert_eq!(size(NAMES[1], cx), Some((144, 180)));
        assert_eq!(size(NAMES[2], cx).unwrap_or((90, 40)), (90, 40), "never blown up");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_deleted_screenshot_comes_back(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("delete", cx);
        // With the mouse: select one, and open the menu on another.
        let (first, second) = (card(&app, cx, 0), card(&app, cx, 1));
        cx.simulate_click(first, Modifiers::default());
        assert_eq!(cx.update(|_, cx| app.read(cx).shots.selected.clone()), Some(dir.join(NAMES[0])));
        assert_eq!(cx.update(|_, cx| app.read(cx).selected.clone()), None, "that's for clips");
        cx.simulate_mouse_down(second, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        let menu = |cx: &mut VisualTestContext| cx.update(|_, cx| app.read(cx).menu.as_ref().map(|m| (m.items.len(), m.path.clone())));
        assert_eq!(menu(cx), Some((5, dir.join(NAMES[1]))));
        // Up from the top is Delete.
        cx.simulate_keystrokes("up enter");
        let undo = |app: &PirouetteApp| app.bin.undo.len() == 1 && app.bin.clips().len() == 1;
        until(&app, cx, undo);
        assert!(!dir.join(NAMES[1]).exists());
        assert_eq!(cx.update(|_, cx| (names(app.read(cx)).len(), app.read(cx).bin.clips().len())), (3, 1));
        assert_eq!(cx.update(|_, cx| app.read(cx).shots.selected.clone()), Some(dir.join(NAMES[2])), "the next one");
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
        until(&app, cx, |app| names(app).len() == 4 && app.shots.selected == Some(dir.join(NAMES[1])));
        assert!(dir.join(NAMES[1]).exists() && cx.update(|_, cx| app.read(cx).tab == Tab::Shots));

        // Again with the keys, and back from the drawer.
        cx.simulate_keystrokes("left delete");
        until(&app, cx, undo);
        app.update(cx, |app, cx| app.open_drawer(cx));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| bin_count(app.read(cx))), "1 screenshot");
        cx.simulate_keystrokes("right enter");
        until(&app, cx, |app| names(app).len() == 4 && app.bin.clips().is_empty());
        assert!(dir.join(NAMES[0]).exists());
        assert!(cx.update(|_, cx| !app.read(cx).bin.open), "nothing is left in it");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn several_are_deleted_together(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("group", cx);
        let (shift, ctrl) = (Modifiers::shift(), Modifiers::secondary_key());
        let left = |cx: &mut VisualTestContext| cx.update(|_, cx| names(app.read(cx)).join("|"));
        let picked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let app = app.read(cx);
                let on = app.shots.shown().map(|s| if app.is_grouped(&s.path) { '#' } else { '.' });
                (on.collect::<String>(), app.shots.focused_pos())
            })
        };
        let is = |on: &str, focus: usize| (on.to_string(), Some(focus));
        let at: Vec<_> = (0..3).map(|i| card(&app, cx, i)).collect();
        let click = |cx: &mut VisualTestContext, i: usize, keys: Modifiers| {
            cx.simulate_click(at[i], keys);
            cx.run_until_parked();
        };
        // Shift takes all in between, and starts again from the same one.
        click(cx, 0, Modifiers::default());
        assert_eq!(picked(cx), is("....", 0));
        click(cx, 2, shift);
        assert_eq!(picked(cx), is("###.", 2));
        click(cx, 1, shift);
        assert_eq!(picked(cx), is("##..", 1));
        // Ctrl takes one out or adds it, and one alone is no group.
        click(cx, 0, ctrl);
        assert_eq!(picked(cx), is("....", 1));
        click(cx, 2, ctrl);
        assert_eq!(picked(cx), is(".##.", 2));
        // The keys, and Esc.
        cx.simulate_keystrokes("shift-right");
        assert_eq!(picked(cx), is("..##", 3));
        cx.simulate_keystrokes("escape");
        assert_eq!(picked(cx), is("....", 3));
        // What the search hides isn't part of it any more.
        click(cx, 0, Modifiers::default());
        click(cx, 2, shift);
        app.update(cx, |app, cx| app.search.update(cx, |s, cx| s.set_text("cs2", cx)));
        cx.run_until_parked();
        assert_eq!(picked(cx), is("##", 1));
        app.update(cx, |app, cx| app.search.update(cx, |s, cx| s.set_text("", cx)));
        cx.run_until_parked();
        assert_eq!(picked(cx), is("#.#.", 2));

        // Enter is for one at a time. Right-click offers only to delete them.
        cx.simulate_keystrokes("enter");
        assert!(cx.update(|_, cx| app.read(cx).markup.is_none()));
        cx.simulate_mouse_down(at[0], MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| app.read(cx).menu.as_ref().map(|m| m.items.len())), Some(1));
        assert_eq!(picked(cx).0, "#.#.");
        cx.simulate_keystrokes("down enter");
        assert_eq!(left(cx), [NAMES[1], NAMES[3]].join("|"), "at once");
        until(&app, cx, |app| app.bin.clips().len() == 2 && app.deleting.is_empty());
        assert_eq!(picked(cx), is("..", 0));
        assert!(cx.update(|_, cx| app.read(cx).toast.is_none()));
        // One more, and then back in two steps.
        cx.simulate_keystrokes("delete");
        until(&app, cx, |app| app.bin.undo.len() == 2);
        let undo = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };
        cx.simulate_keystrokes(undo);
        until(&app, cx, |app| names(app).len() == 2 && app.bin.clips().len() == 2);
        cx.simulate_keystrokes(undo);
        until(&app, cx, |app| names(app).len() == 4 && app.bin.clips().is_empty());
        assert_eq!(left(cx), NAMES.join("|"));

        // With the line at the bottom, or dragged there.
        for drag in [false, true] {
            click(cx, 0, Modifiers::default());
            click(cx, 1, shift);
            let size = cx.update(|window, _| window.viewport_size());
            let middle = size.width - px(cx.update(|_, cx| app.read(cx).main_w) / 2.0);
            if drag {
                cx.simulate_mouse_down(at[1], MouseButton::Left, Modifiers::default());
                let to = point(middle, size.height - px(30.));
                for p in [at[1] + point(px(9.), px(9.)), to, to] {
                    cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::default());
                }
                cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
            } else {
                // "2 screenshots selected", then "Delete".
                cx.simulate_click(point(middle + px(65.), size.height - px(15.)), Modifiers::default());
            }
            cx.run_until_parked();
            assert_eq!(left(cx), [NAMES[2], NAMES[3]].join("|"), "drag: {drag}");
            until(&app, cx, |app| app.bin.clips().len() == 2 && app.deleting.is_empty());
            cx.simulate_keystrokes(undo);
            until(&app, cx, |app| names(app).len() == 4 && app.bin.clips().is_empty());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The cards fade in at first. A click counts, also when that ends between
    /// pressing the button and letting go of it.
    #[gpui::test]
    fn a_click_outlasts_the_fade(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("fade", cx);
        let press = |cx: &mut VisualTestContext, at| {
            app.update(cx, |app, cx| {
                app.entrance.first_at = Some(Instant::now() - Duration::from_secs(60));
                app.entrance.epoch_at = Some(Instant::now());
                cx.notify();
            });
            cx.run_until_parked();
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
            app.update(cx, |app, cx| {
                app.entrance.epoch_at = None;
                cx.notify();
            });
            cx.run_until_parked();
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        };
        let second = card(&app, cx, 1);
        press(cx, second);
        assert_eq!(cx.update(|_, cx| app.read(cx).shots.selected.clone()), Some(dir.join(NAMES[1])));
        // The clips too.
        std::fs::create_dir_all(dir.join("clips")).unwrap();
        for day in 1..4 {
            std::fs::write(dir.join(format!("clips/cs2 2026-12-0{day} 11-00-00.mp4")), b"x").unwrap();
        }
        app.update(cx, |app, cx| {
            app.scan_again();
            app.show_side(Tab::Clips, cx);
        });
        until(&app, cx, |app| app.clips.len() == 3);
        press(cx, point(second.x, px(crate::view_clips::CARDS_TOP + 50.)));
        assert_eq!(cx.update(|_, cx| app.read(cx).selected.clone()), Some(dir.join("clips/cs2 2026-12-02 11-00-00.mp4")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn those_on_their_way_out_stay_hidden(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("going", cx);
        app.update(cx, |app, cx| {
            let all = app.shots.found.clone();
            app.select(all[0].path.clone());
            app.reach(&all[2].path, false);
            app.delete_group(cx);
            // A look at the folder from before that comes in late.
            app.on_shots(dir.clone(), all, cx);
            assert_eq!(names(app), [NAMES[3]]);
        });
        until(&app, cx, |app| app.bin.clips().len() == 3 && app.deleting.is_empty());
        // One that can't be deleted comes back, and that's worth saying.
        app.update(cx, |app, cx| {
            std::fs::remove_file(dir.join(NAMES[3])).unwrap();
            app.delete(dir.join(NAMES[3]), cx);
        });
        until(&app, cx, |app| app.toast.as_ref().is_some_and(|t| t.error && t.text.starts_with("Couldn't delete it")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_switch_stays_with_the_game(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("side", cx);
        let clips = dir.join("clips");
        std::fs::create_dir_all(&clips).unwrap();
        for name in ["cs2 2026-12-22 11-00-00.mp4", "valorant 2026-12-21 11-00-00.mp4"] {
            std::fs::write(clips.join(name), b"x").unwrap();
        }
        app.update(cx, |app, _| app.scan_again());
        until(&app, cx, |app| app.clips.len() == 2);
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let app = app.read(cx);
                (app.tab == Tab::Shots, app.filter.clone(), app.shots.game.clone(), if app.side == Tab::Shots { app.shots.visible.len() } else { app.visible.len() })
            })
        };
        let is = |shots, clip: &str, shot: &str, n| (shots, clip.to_string(), shot.to_string(), n);
        // With the mouse: the first game below "All games", then the switch.
        let click = |cx: &mut VisualTestContext, x: f32, y: f32| {
            cx.simulate_click(point(px(x), px(y)), Modifiers::default());
            cx.run_until_parked();
        };
        let switch = 46. + 4. + 34. + 10. + 17.;
        let row = |i: f32| switch + 17. + 10. + 18. + 38. * i;
        assert_eq!(state(cx), is(true, "All", "All", 4));
        click(cx, 80., row(1.));
        assert_eq!(state(cx), is(true, "All", "cs2", 2));
        click(cx, 40., switch);
        assert_eq!(state(cx), is(false, "cs2", "cs2", 1));
        // There's no screenshot of this one.
        click(cx, 80., row(2.));
        assert_eq!(state(cx), is(false, "valorant", "cs2", 1));
        click(cx, 120., switch);
        assert_eq!(state(cx), is(true, "valorant", "All", 4));
        // Settings leaves it as it is, and so does the search.
        app.update(cx, |app, cx| app.show_settings(cx));
        cx.simulate_keystrokes("escape");
        assert_eq!(state(cx), is(true, "valorant", "All", 4));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn bin_count(app: &PirouetteApp) -> String {
        crate::bin::count(app.bin.shown())
    }

    #[gpui::test]
    fn says_how_to_take_the_first_one(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("none", cx);
        app.update(cx, |app, cx| {
            app.on_shots(dir.clone(), Vec::new(), cx);
            let name = backend::hotkey_name;
            let all = format!(
                "Nothing here yet. Press {} for the full screen, {} for the window you're in, or {} to pick a part.",
                name(1, 0x7a),
                name(1, 0x7b),
                name(3, 0x7a)
            );
            assert_eq!(app.no_shots(), all);
            (app.config.shot_screen_key, app.config.shot_window_key) = (0, 0);
            assert_eq!(app.no_shots(), format!("Nothing here yet. Press {} to pick a part.", name(3, 0x7a)));
            app.config.shot_pick_key = 0;
            assert!(app.no_shots().contains("Set a hotkey"));
            app.config.screenshots = false;
            assert!(app.no_shots().contains("is off"));
        });
        let _ = std::fs::remove_dir_all(dir);
    }
}
