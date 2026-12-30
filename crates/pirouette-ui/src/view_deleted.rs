//! The page with what was deleted, clips and screenshots: a heading and a virtualised grid of cards,
//! each with buttons to restore it and to delete it for good.
use std::path::PathBuf;
use std::time::SystemTime;

use gpui::prelude::*;
use gpui::{AnyElement, ClickEvent, Context, Div, FontWeight, KeyDownEvent, ListOffset, SharedString, Stateful, div, list, px};
use pirouette_core::recycled::Deleted;
use pirouette_core::shots::title;

use crate::anim;
use crate::app::{PirouetteApp, Tab};
use crate::bin::{self, Ask};
use crate::fmt;
use crate::gfx;
use crate::icons::Icon;
use crate::library::{self, GAP_X, GAP_Y};
use crate::theme::*;
use crate::view_clips::{PAD, recent};
use crate::view_side::Tip;
use crate::widgets::{Tnum, length_badge};

/// Where the first row of cards starts, and how far the page can be scrolled
/// before the button in the heading gets under the drag strip.
const HEAD_H: f32 = 128.0;
const BUTTON_TOP: f32 = 62.0;

/// The buttons that ask and the ones that answer are as wide, so the pointer
/// is on "Keep" after the first click, not on what can't be undone.
const ALL_W: f32 = 166.0;
const RESTORE_W: f32 = 86.0;
const TRASH_W: f32 = 30.0;
const DELETE_W: f32 = 66.0;
const KEEP_W: f32 = RESTORE_W + TRASH_W - DELETE_W;

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Plain,
    Danger,
    /// Danger, but it's on the page all the time.
    Quiet,
}

fn button(id: impl Into<gpui::ElementId>, icon: Option<Icon>, label: impl Into<SharedString>, tone: Tone, w: f32, h: f32) -> Stateful<Div> {
    let label = label.into();
    let color = if tone == Tone::Plain { TEXT } else { DANGER };
    let (rest, hover, press) = match tone {
        Tone::Quiet => (BTN2, BTN2_HOVER, BTN2_PRESS),
        _ => (BTN, BTN_HOVER, BTN_PRESS),
    };
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .w(px(w))
        .h(px(h))
        .rounded(px(7.))
        .bg(c(rest))
        .text_color(c(color))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(c(hover)))
        .active(move |s| s.bg(c(press)))
        .children(icon.map(|i| gfx::icon(i, color)))
        .when(!label.is_empty(), |d| d.child(label))
}

/// Tells a screenshot from a clip, where a clip has its length.
fn camera_badge() -> Div {
    div().absolute().right(px(6.)).bottom(px(6.)).p(px(3.)).rounded(px(4.)).bg(ca(0x0b0607, 0xd9)).child(gfx::icon(Icon::Camera, TEXT))
}

impl PirouetteApp {
    /// Nothing clickable is under the drag strip.
    pub fn deleted_at_top(&self) -> bool {
        let top = self.bin.list.logical_scroll_top();
        self.bin.visible.is_empty() || (top.item_ix == 0 && top.offset_in_item < px(BUTTON_TOP - crate::view::TOP_H))
    }

    fn sync_deleted(&mut self) {
        let rows = self.bin.visible.len().div_ceil(self.cols);
        let shape = (rows, self.cols, self.main_w.to_bits());
        match self.bin.shape {
            None => self.bin.list.reset(rows + 1),
            Some(old) if old != shape => {
                let top = self.bin.list.logical_scroll_top();
                self.bin.list.splice(0..self.bin.list.item_count(), rows + 1);
                self.bin.list.scroll_to(top);
            }
            _ => {}
        }
        self.bin.shape = Some(shape);
        match self.bin.reveal.take().map(|pos| pos / self.cols) {
            Some(0) => self.bin.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) }),
            Some(row) => self.bin.list.scroll_to_reveal_item(row + 1),
            None => {}
        }
    }

    pub fn render_deleted(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.cols = library::columns(self.main_w - 2.0 * PAD);
        self.sync_deleted();
        list(self.bin.list.clone(), cx.processor(|this, ix: usize, _, cx| {
            if ix == 0 { this.render_deleted_head(cx) } else { this.render_deleted_row(ix - 1, cx) }
        }))
        .flex_1()
        .min_h_0()
        .w_full()
    }

    fn render_deleted_head(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let n = self.bin.visible.len();
        let size = self.bin.shown().map(|d| d.clip.size).sum();
        let asking = self.bin.ask == Some(Ask::All);
        let searching = !self.query.is_empty();
        let line = if asking {
            "This can't be undone".to_string()
        } else if n == 0 && searching {
            format!("Nothing matches “{}”. Try a clip name or a game.", self.query)
        } else if n == 0 {
            "Nothing here. Clips and screenshots you delete go to your Windows Recycle Bin and show up here.".to_string()
        } else if searching {
            format!("{}  ·  {}  ·  Results for “{}”", bin::count(self.bin.shown()), fmt::total(size), self.query)
        } else {
            format!("{}  ·  {}  ·  In your Windows Recycle Bin", bin::count(self.bin.shown()), fmt::total(size))
        };
        let words = div()
            .flex_1()
            .min_w_0()
            .child(div().text_size(px(27.)).line_height(px(34.)).font_weight(FontWeight::BOLD).truncate().child("Deleted"))
            .child(
                div()
                    .mt(px(5.))
                    .text_size(px(12.5))
                    .text_color(c(if asking { DANGER } else { SOFT }))
                    .tnum()
                    .truncate()
                    .child(line),
            );
        let mut buttons = div().flex_none().flex().gap(px(9.)).mt(px(BUTTON_TOP - 46.));
        if asking {
            let yes = format!("Delete {} for good", if n == 1 { "it".into() } else { n.to_string() });
            buttons = buttons
                .child(button("erase-all", None, yes, Tone::Danger, ALL_W, 34.).on_click(cx.listener(|this, _, _, cx| this.erase_asked(cx))))
                .child(button("keep-all", None, "Keep", Tone::Plain, ALL_W, 34.).on_click(cx.listener(|this, _, _, cx| this.ask_erase(None, cx))));
        } else if n > 0 {
            let label = if searching { "Delete these for good" } else { "Delete all for good" };
            let w = if searching { ALL_W + 16. } else { ALL_W };
            buttons = buttons.child(
                button("ask-all", Some(Icon::Trash), label, Tone::Quiet, w, 34.)
                    .on_click(cx.listener(|this, _, _, cx| this.ask_erase(Some(Ask::All), cx))),
            );
        }
        div()
            .w_full()
            .h(px(HEAD_H))
            .pt(px(46.))
            .px(px(PAD))
            .flex()
            .items_start()
            .gap(px(20.))
            .child(words)
            .child(buttons)
            .into_any_element()
    }

    fn render_deleted_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let cols = self.cols;
        let cw = library::card_width(self.main_w - 2.0 * PAD, cols).floor();
        let ch = library::card_height(cw);
        let last = (row + 1) * cols >= self.bin.visible.len();
        let clips: Vec<Deleted> = self.bin.shown().skip(row * cols).take(cols).cloned().collect();
        let mut line = div().flex().items_start().gap(px(GAP_X)).px(px(PAD)).w_full().h(px(ch + if last { 24. } else { GAP_Y }));
        for (col, d) in clips.iter().enumerate() {
            line = line.child(self.render_deleted_card(row * cols + col, d, cw, ch, cx));
        }
        line.into_any_element()
    }

    fn render_deleted_card(&mut self, pos: usize, d: &Deleted, cw: f32, ch: f32, cx: &mut Context<Self>) -> AnyElement {
        let clip = &d.clip;
        self.want_thumb(clip, &d.original);
        let path = clip.path.clone();
        let selected = self.bin.selected.as_ref() == Some(&path);
        let asking = self.bin.ask.as_ref() == Some(&Ask::One(path.clone()));
        let group: SharedString = format!("deleted-{pos}").into();

        // Faded, as they're only half there.
        let shot = d.is_shot();
        let picture = if shot { self.shot_picture(clip) } else { self.thumb_picture(&path) };
        let picture = div().absolute().top_0().left_0().size_full().opacity(0.6).child(picture);
        let shade = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(7.))
            .group_hover(group.clone(), |s| s.bg(ca(0x000000, 0x66)))
            .when(selected || asking, |d| d.bg(ca(0x000000, 0x66)))
            .map(|d| if selected { d.border(px(1.5)).border_color(c(RED)) } else { d.border_1().border_color(ca(0xffffff, 0x12)) });
        let buttons = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(7.))
            .when(!selected && !asking, |d| d.invisible().group_hover(group.clone(), |s| s.visible()));
        let buttons = if asking {
            buttons.children(self.answer_buttons(pos, cx))
        } else {
            buttons.children(self.card_buttons(pos, &path, cx))
        };
        let thumb = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px((cw * 9.0 / 16.0).round()))
            .rounded(px(7.))
            .bg(c(FIELD))
            .child(picture)
            .child(shade)
            .when(!shot, |d| d.child(length_badge(fmt::time_whole(clip.duration_secs))))
            .when(shot, |d| d.child(camera_badge()))
            .child(buttons);

        let sub = if asking {
            div().text_color(c(DANGER)).child("This can't be undone")
        } else {
            let age = SystemTime::now().duration_since(d.at).map_or(0, |t| t.as_secs());
            div().truncate().child(format!("{}  ·  Deleted {}", fmt::size(clip.size), fmt::ago(age)))
        };
        let p = path.clone();
        let card = div()
            .id(("deleted", pos))
            .group(group)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .w(px(cw))
            .h(px(ch))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.bin.selected = Some(p.clone());
                window.focus(&this.focus);
                this.ask_erase(None, cx);
            }))
            .child(thumb)
            .child(
                div()
                    .mt(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(SOFT))
                    .truncate()
                    .child(if shot { title(&clip.file_name) } else { fmt::stem(&clip.file_name).to_string() }),
            )
            .child(div().text_size(px(12.)).line_height(px(17.)).text_color(c(DIM)).tnum().whitespace_nowrap().overflow_hidden().child(sub));
        if recent(self.entrance.epoch_at, 300) {
            anim::enter(card, ("deleted-fade", self.entrance.epoch as usize * 4096 + pos), 0, 160, 0.0).into_any_element()
        } else {
            card.into_any_element()
        }
    }

    fn card_buttons(&self, pos: usize, path: &std::path::Path, cx: &mut Context<Self>) -> [Stateful<Div>; 2] {
        let (back, away) = (path.to_path_buf(), path.to_path_buf());
        [
            button(("restore", pos), Some(Icon::Undo), "Restore", Tone::Plain, RESTORE_W, 28.).text_size(px(12.5)).on_click(
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.restore_path(&back, cx);
                }),
            ),
            button(("erase", pos), Some(Icon::Trash), "", Tone::Danger, TRASH_W, 28.)
                .tooltip(|_, cx| cx.new(|_| Tip::note("Delete for good")).into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.ask_one(away.clone(), cx);
                })),
        ]
    }

    fn answer_buttons(&self, pos: usize, cx: &mut Context<Self>) -> [Stateful<Div>; 2] {
        [
            button(("erase-yes", pos), None, "Delete", Tone::Danger, DELETE_W, 28.).text_size(px(12.5)).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.erase_asked(cx);
            })),
            button(("erase-no", pos), None, "Keep", Tone::Plain, KEEP_W, 28.).text_size(px(12.5)).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.ask_erase(None, cx);
            })),
        ]
    }

    fn ask_one(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.bin.selected = Some(path.clone());
        self.ask_erase(Some(Ask::One(path)), cx);
    }

    pub fn deleted_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let selected = self.bin.focused_pos().and(self.bin.selected.clone());
        match ev.keystroke.key.as_str() {
            "left" => self.move_in_bin(-1, 0, cx),
            "right" => self.move_in_bin(1, 0, cx),
            "up" => self.move_in_bin(0, -1, cx),
            "down" => self.move_in_bin(0, 1, cx),
            "escape" if self.bin.ask.is_some() => self.ask_erase(None, cx),
            "escape" => {
                self.tab = Tab::Clips;
                cx.notify();
            }
            // Holding a key down isn't an answer.
            _ if ev.is_held => {}
            "enter" if self.bin.ask.is_none() => {
                if let Some(path) = selected {
                    self.restore_path(&path, cx);
                }
            }
            "delete" => self.delete_key(selected, cx),
            "backspace" if cfg!(target_os = "macos") => self.delete_key(selected, cx),
            _ => {}
        }
    }

    /// Once to ask, twice to do it.
    fn delete_key(&mut self, selected: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(path) = selected else { return };
        if self.bin.ask == Some(Ask::One(path.clone())) {
            self.erase_asked(cx);
        } else {
            self.ask_one(path, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point};
    use pirouette_core::recycled;
    use std::time::{Duration, Instant};

    const NAMES: [&str; 3] = ["cs2 2026-12-20 10-00-00.mp4", "apex 2026-12-21 10-00-00.mp4", "cs2 2026-12-22 10-00-00.mp4"];

    /// The window with a clips folder of its own, with one clip in it and
    /// `NAMES` deleted from it, the last one first.
    fn open<'a>(name: &str, cx: &'a mut TestAppContext) -> (Entity<PirouetteApp>, &'a mut VisualTestContext, PathBuf) {
        crate::backend::use_demo();
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("pirouette-deleted-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, name) in NAMES.iter().enumerate() {
            std::fs::write(dir.join(name), vec![0; 1000]).unwrap();
            let at = SystemTime::now() - Duration::from_secs(3600 * (4 - i as u64));
            recycled::put(&dir.join("bin"), &dir.join(name), at).unwrap();
        }
        std::fs::write(dir.join("kept 2026-12-23 10-00-00.mp4"), vec![0; 1000]).unwrap();
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let folder = dir.clone();
        app.update(cx, |app, cx| {
            app.config.shot_folder = folder.join("shots");
            app.config.save_folder = folder;
            app.scan_again();
            app.show_deleted(cx);
        });
        until(&app, cx, |app| app.bin.clips().len() == 3 && app.clips.len() == 1);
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
        app.bin.shown().map(|d| d.clip.file_name.as_str()).collect()
    }

    /// Click `dx` right of the middle of a card's picture in the first row.
    fn click_card(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, col: usize, dx: f32) {
        let (main, cols) = cx.update(|_, cx| (app.read(cx).main_w, app.read(cx).cols));
        let cw = library::card_width(main - 2.0 * PAD, cols).floor();
        let left = cx.update(|window, _| f32::from(window.viewport_size().width)) - main + PAD;
        let at = point(px(left + col as f32 * (cw + GAP_X) + cw / 2.0 + dx), px(HEAD_H + (cw * 9.0 / 16.0).round() / 2.0));
        // The buttons come with the pointer.
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    fn click_all(cx: &mut VisualTestContext, from_right: f32) {
        let w = cx.update(|window, _| f32::from(window.viewport_size().width));
        cx.simulate_click(point(px(w - PAD - from_right), px(BUTTON_TOP + 17.0)), Modifiers::default());
        cx.run_until_parked();
    }

    /// The middle of the trash button, and of the "Delete" that's there next.
    const TRASH: f32 = (RESTORE_W + 7.0) / 2.0;
    const DELETE: f32 = -(KEEP_W + 7.0) / 2.0;

    #[gpui::test]
    fn deleting_for_good_takes_a_second_click(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("erase", cx);
        assert_eq!(cx.update(|_, cx| names(app.read(cx)).join("|")), [NAMES[2], NAMES[1], NAMES[0]].join("|"));
        let ask = |cx: &mut VisualTestContext| cx.update(|_, cx| app.read(cx).bin.ask.clone());
        // Two quick clicks on the same spot only ask, and take it back.
        click_card(&app, cx, 1, TRASH);
        assert!(matches!(ask(cx), Some(Ask::One(_))));
        click_card(&app, cx, 1, TRASH);
        assert_eq!(ask(cx), None);
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 3);
        click_card(&app, cx, 1, TRASH);
        click_card(&app, cx, 1, DELETE);
        until(&app, cx, |app| app.toast.as_ref().is_some_and(|t| t.text.starts_with("Deleted for good")));
        until(&app, cx, |app| names(app) == [NAMES[2], NAMES[0]]);
        assert_eq!(std::fs::read_dir(dir.join("bin")).unwrap().count(), 4);

        // The rest, with the button for all: Keep is where it was.
        click_all(cx, ALL_W / 2.0);
        assert_eq!(ask(cx), Some(Ask::All));
        click_all(cx, ALL_W / 2.0);
        assert_eq!(ask(cx), None);
        click_all(cx, ALL_W / 2.0);
        click_all(cx, ALL_W * 1.5 + 9.0);
        until(&app, cx, |app| app.toast.as_ref().is_some_and(|t| t.text.starts_with("Deleted 2 clips for good")));
        assert_eq!(std::fs::read_dir(dir.join("bin")).unwrap().count(), 0);
        assert_eq!(cx.update(|_, cx| app.read(cx).clips.len()), 1, "clips that weren't deleted stay");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_clip_is_restored_with_a_click(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("restore", cx);
        click_card(&app, cx, 0, -(TRASH_W + 7.0) / 2.0);
        until(&app, cx, |app| app.clips.len() == 2 && app.bin.clips().len() == 2);
        assert!(dir.join(NAMES[2]).exists());
        assert!(cx.update(|_, cx| app.read(cx).tab == Tab::Deleted && app.read(cx).selected == Some(dir.join(NAMES[2]))));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_search_and_the_keys_work_here_too(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("keys", cx);
        app.update(cx, |app, cx| app.search.update(cx, |s, cx| s.set_text("cs2", cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| app.read(cx).tab == Tab::Deleted && names(app.read(cx)) == [NAMES[2], NAMES[0]]));
        // All of these, and only these.
        click_all(cx, ALL_W / 2.0);
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.ask.clone()), Some(Ask::All));
        cx.simulate_keystrokes("escape");
        assert!(cx.update(|_, cx| app.read(cx).bin.ask.is_none() && app.read(cx).tab == Tab::Deleted));
        cx.simulate_keystrokes("right right delete");
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.focused_pos()), Some(1));
        // Another clip, another question.
        cx.simulate_keystrokes("left");
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.ask.clone()), None);
        // Holding the key down doesn't answer it.
        cx.simulate_keystrokes("delete");
        let keystroke = gpui::Keystroke::parse("delete").unwrap();
        cx.simulate_event(KeyDownEvent { keystroke, is_held: true });
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 3);
        cx.simulate_keystrokes("delete");
        until(&app, cx, |app| app.toast.is_some());
        until(&app, cx, |app| names(app) == [NAMES[0]]);
        assert!(!dir.join(NAMES[2]).exists());
        // What's next is selected, and Enter brings it back.
        cx.simulate_keystrokes("enter");
        until(&app, cx, |app| app.clips.len() == 2);
        assert!(dir.join(NAMES[0]).exists());
        cx.simulate_keystrokes("escape");
        assert!(cx.update(|_, cx| app.read(cx).tab == Tab::Clips));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_deleted_clip_can_be_brought_back_at_once(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("undo", cx);
        let clip = dir.join("kept 2026-12-23 10-00-00.mp4");
        let undo = |app: &PirouetteApp| app.toast.as_ref().is_some_and(|t| t.undo.is_some());
        cx.simulate_keystrokes("escape");
        for by_key in [true, false] {
            app.update(cx, |app, cx| app.run_act(crate::app::Act::Delete, clip.clone(), cx));
            until(&app, cx, undo);
            assert!(!clip.exists());
            assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 4);
            if by_key {
                cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
            } else {
                // The button is somewhere right of the middle.
                let size = cx.update(|window, _| window.viewport_size());
                for i in 0..20 {
                    if cx.update(|_, cx| undo(app.read(cx))) {
                        cx.simulate_click(point(size.width / 2.0 + px(i as f32 * 12.0), size.height - px(33.)), Modifiers::default());
                    }
                }
                assert!(!cx.update(|_, cx| undo(app.read(cx))), "the button wasn't there");
            }
            until(&app, cx, |app| app.clips.len() == 1 && app.bin.clips().len() == 3);
            assert!(clip.exists());
            assert!(cx.update(|_, cx| app.read(cx).selected == Some(clip.clone())));
        }
        // Nothing left to undo.
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 3);
        let _ = std::fs::remove_dir_all(dir);
    }
}
