//! What was deleted, clips and screenshots: a quiet line at the bottom of the
//! page, and the drawer it opens. Its cards have buttons to restore one and to
//! delete it for good. Also dragging a card down to delete it.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, RenderImage, SharedString,
    Stateful, TextRun, Window, WindowControlArea, div, img, linear_color_stop, linear_gradient, px, uniform_list,
};
use pirouette_core::recycled::Deleted;
use pirouette_core::shots::title;

use crate::anim;
use crate::app::{Act, PirouetteApp, Tab, ThumbState};
use crate::bin::{self, Ask};
use crate::fmt;
use crate::gfx;
use crate::icons::{GRID, Icon};
use crate::library::{self, GAP_X, GAP_Y};
use crate::theme::*;
use crate::view::TOP_H;
use crate::view_clips::{CARDS_TOP, PAD};
use crate::view_shots::HEAD_H;
use crate::view_side::{Tip, double_click_zooms};
use crate::widgets::{Tnum, length_badge};

/// The line at the bottom of the page that opens the drawer, and how far the
/// page fades out above it.
const HINT_H: f32 = 28.0;
/// What's in it is this high, with a little space below.
const LINE_H: f32 = 24.0;
const FADE_H: f32 = 30.0;
/// Where a card can be dropped, while one is dragged.
const DROP_H: f32 = 70.0;

/// What's above the drawer's cards, which come up where the page's were.
const DRAWER_HEAD: f32 = 46.0;
/// It's at least this high, for a row of cards in the smallest window.
const DRAWER_MIN: f32 = 330.0;
/// Right of its close button.
const DRAWER_END: f32 = 20.0;

/// The buttons that ask and the ones that answer are as wide, so the pointer
/// is on "Keep" after the first click, not on what can't be undone.
const RESTORE_W: f32 = 86.0;
const TRASH_W: f32 = 30.0;
const DELETE_W: f32 = 66.0;
const KEEP_W: f32 = RESTORE_W + TRASH_W - DELETE_W;
const BUTTON_H: f32 = 28.0;
/// The same for all of them, in the line at the drawer's bottom: around the
/// words in it, between its parts, and the button that really does it.
const LINE_PAD: f32 = 10.0;
const LINE_GAP: f32 = 6.0;
const LINE_DELETE_W: f32 = 58.0;
/// With less room, the line says less.
const ROOMY: f32 = 660.0;
/// How far the drawer goes on below the window.
const DRAWER_BELOW: f32 = 60.0;

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Plain,
    Danger,
}

fn button(id: impl Into<gpui::ElementId>, icon: Option<Icon>, label: impl Into<SharedString>, tone: Tone, w: f32, h: f32) -> Stateful<Div> {
    let label = label.into();
    let color = match tone {
        Tone::Plain => TEXT,
        Tone::Danger => DANGER,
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
        .bg(c(BTN))
        .text_color(c(color))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.bg(c(BTN_HOVER)))
        .active(|s| s.bg(c(BTN_PRESS)))
        .children(icon.map(|i| gfx::icon(i, color)))
        .when(!label.is_empty(), |d| d.child(label))
}

/// Something in another colour while the pointer is on its group, or drags a
/// card there. GPUI doesn't change the colour of text by itself then, so it's
/// there in both.
fn lit(group: &'static str, rest: u32, hot: u32, draw: impl Fn(u32) -> Div) -> Div {
    let swap = |d: Div, to: f32| {
        d.group_hover(group, move |s| s.opacity(to)).group_drag_over::<Dragged>(group, move |s| s.opacity(to))
    };
    div()
        .relative()
        .child(swap(div(), 0.0).child(draw(rest)))
        .child(swap(div().absolute().top_0().left_0().opacity(0.0), 1.0).child(draw(hot)))
}

/// The trash icon and a word.
fn trash_sign(label: &'static str, color: u32) -> Div {
    div().flex().items_center().gap(px(LINE_GAP)).text_color(c(color)).whitespace_nowrap().child(gfx::icon(Icon::Trash, color)).child(label)
}

/// How wide this is in a line at the bottom.
fn line_width(text: &str, window: &Window) -> f32 {
    let font = gpui::font(if crate::has_inter() { "Inter" } else { ".SystemUIFont" });
    let run = TextRun { len: text.len(), font, color: c(TEXT).into(), background_color: None, underline: None, strikethrough: None };
    window.text_system().shape_line(SharedString::from(text.to_string()), px(12.), &[run], None).width.into()
}

/// The line at the drawer's bottom.
struct DrawerLine {
    info: String,
    question: String,
    label: &'static str,
    /// Where the button starts, and its width.
    at: f32,
    button_w: f32,
}

/// A card on its way out.
pub struct Dragged(pub PathBuf);

/// What's under the pointer meanwhile.
pub struct DragPicture {
    img: Option<Arc<RenderImage>>,
    /// Where the pointer was on the card.
    at: Point<Pixels>,
    /// How many go with it.
    n: usize,
}

const DRAG_W: f32 = 144.0;
const DRAG_H: f32 = 81.0;

impl Render for DragPicture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The card is drawn from its own corner, and this is smaller. Right above
        // the pointer, so it's not in front of where it goes.
        div().pl(self.at.x - px(DRAG_W / 2.0)).pt(self.at.y - px(DRAG_H + 10.0)).child(
            div()
                .relative()
                .w(px(DRAG_W))
                .h(px(DRAG_H))
                .rounded(px(7.))
                .bg(c(FIELD))
                .opacity(0.85)
                .children(self.img.clone().map(|i| img(i).absolute().top_0().left_0().size_full().rounded(px(7.)).object_fit(gpui::ObjectFit::Cover)))
                .child(div().absolute().top_0().left_0().size_full().rounded(px(7.)).border(px(1.5)).border_color(c(RED)))
                .when(self.n > 1, |d| {
                    let count = div().absolute().top(px(-9.)).right(px(-9.)).min_w(px(22.)).h(px(22.)).px(px(6.)).rounded(px(11.));
                    let count = count.flex().items_center().justify_center().bg(c(RED)).text_color(c(MAIN));
                    d.child(count.text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).tnum().child(self.n.to_string()))
                }),
        )
    }
}

/// The page fades into its own colour towards what's below. `top` is from the
/// top of that.
fn fade(top: f32) -> Div {
    let (from, to) = (linear_color_stop(ca(MAIN, 0), 0.0), linear_color_stop(c(MAIN), 1.0));
    div().absolute().left_0().right_0().top(px(top)).h(px(-top)).bg(linear_gradient(180.0, from, to))
}

/// The line at the bottom of the page.
fn hint_line() -> Div {
    div().absolute().left_0().right_0().bottom_0().h(px(HINT_H)).flex().justify_center().child(fade(-FADE_H))
}

impl PirouetteApp {
    /// Let a card be dragged down to delete it.
    pub fn draggable(&self, card: Stateful<Div>, path: &std::path::Path) -> Stateful<Div> {
        let img = match self.thumbs.get(path).map(|t| &t.state) {
            Some(ThumbState::Ready(i)) => Some(i.clone()),
            _ => None,
        };
        let n = if self.is_grouped(path) { self.grouped() } else { 1 };
        card.on_drag(Dragged(path.to_path_buf()), move |_, at, _, cx| cx.new(|_| DragPicture { img: img.clone(), at, n }))
    }

    /// The page has clips or screenshots on it, not something else.
    fn has_drawer(&self) -> bool {
        !self.editing() && matches!(self.tab, Tab::Clips | Tab::Shots)
    }

    /// How much of the page's bottom the line about deleted ones takes, or the
    /// one about those that are picked. Nothing if there are none.
    pub fn hint_space(&self) -> f32 {
        if self.has_drawer() && (!self.bin.visible.is_empty() || self.grouped() > 0) { HINT_H } else { 0.0 }
    }

    /// Where the drawer's top edge is when it's open.
    fn drawer_top(&self) -> f32 {
        let cards = if self.tab == Tab::Shots { HEAD_H } else { CARDS_TOP };
        (cards - DRAWER_HEAD).min(self.view_h - DRAWER_MIN).max(TOP_H)
    }

    /// From closed to open, for the pointer that pulls it.
    pub fn drawer_travel(&self) -> f32 {
        self.view_h - HINT_H - self.drawer_top()
    }

    /// Everything about deleted ones that lies over the page: the line, the
    /// drawer, or where to drop a card. Fills the main area.
    pub fn render_deleted(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.has_drawer() {
            return Vec::new();
        }
        if cx.has_active_drag() {
            return vec![self.render_drop(cx)];
        }
        let now = Instant::now();
        let up = self.bin.slide.value(now);
        if !self.bin.slide.done(now) {
            window.request_animation_frame();
        }
        let hint = (up < 1.0).then(|| if self.grouped() > 0 { Some(self.render_grouped(cx)) } else { self.render_hint(up, cx) }).flatten();
        let drawer = (self.bin.open || up > 0.0).then(|| self.render_drawer(up, window, cx));
        hint.into_iter().chain(drawer).collect()
    }

    /// "7 deleted", and nothing else, so it's out of the way.
    fn render_hint(&self, up: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let n = self.bin.visible.len();
        if n == 0 {
            return None;
        }
        let line = div()
            .id("deleted-hint")
            .group("deleted-hint")
            .h_full()
            .px(px(16.))
            .flex()
            .items_center()
            .gap(px(6.))
            .pb(px(4.))
            .text_size(px(12.))
            .tnum()
            .cursor_pointer()
            .child(lit("deleted-hint", DIM, TEXT, |color| div().text_color(c(color)).child(format!("{n} deleted"))))
            .child(div().opacity(0.6).group_hover("deleted-hint", |s| s.opacity(1.0)).child(gfx::icon(Icon::Up, SOFT)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, _| this.hold_drawer(f32::from(ev.position.y))));
        Some(hint_line().opacity((1.0 - up * 3.0).max(0.0)).child(line).into_any_element())
    }

    /// The same place while several are picked: "5 clips selected", and a button
    /// to delete them.
    fn render_grouped(&self, cx: &mut Context<Self>) -> AnyElement {
        let sign = |color| trash_sign("Delete", color);
        let delete = div()
            .id("delete-group")
            .group("delete-group")
            .h_full()
            .px(px(10.))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(lit("delete-group", SOFT, DANGER, sign))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus);
                this.delete_group(cx);
            }));
        let text = div().text_color(c(TEXT)).child(format!("{} selected", self.group_count()));
        let line = div().h_full().flex().items_center().gap(px(6.)).pb(px(4.)).text_size(px(12.)).tnum().child(text).child(delete);
        hint_line().child(line).into_any_element()
    }

    /// Where a card that's dragged can be let go of to delete it.
    fn render_drop(&self, cx: &mut Context<Self>) -> AnyElement {
        let sign = |color| {
            let icon = gfx::icon(Icon::Trash, color);
            div().flex().items_center().gap(px(8.)).text_color(c(color)).child(icon).child("Drop here to delete")
        };
        let spot = div()
            .id("drop")
            .group("drop")
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(DROP_H))
            .bg(c(MAIN))
            .flex()
            .items_center()
            .justify_center()
            .on_drop(cx.listener(|this, d: &Dragged, _, cx| this.run_act(Act::Delete, d.0.clone(), cx)))
            .child(fade(-FADE_H))
            .child(lit("drop", SOFT, DANGER, sign));
        anim::enter(spot, "drop-in", 0, 140, 0.0).into_any_element()
    }

    /// The drawer, with what's behind it dimmed.
    fn render_drawer(&mut self, up: f32, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let open = self.bin.open;
        let top = self.drawer_top();
        let head = self.render_drawer_head(cx);
        let cards = self.render_drawer_cards(cx);
        let line = self.render_drawer_line(window, cx);
        let drawer = div()
            .id("drawer")
            .absolute()
            .left_0()
            .right_0()
            .top(px(self.view_h - HINT_H - up * self.drawer_travel()))
            // Pulled too far, there's still no gap under it.
            .h(px(self.view_h - top + DRAWER_BELOW))
            .bg(c(MAIN))
            .border_t_1()
            .border_color(ca(0xffffff, 0x12))
            .opacity((up * 4.0).min(1.0))
            .occlude()
            .child(head)
            .child(cards)
            .children(line);
        let behind = div()
            .id("drawer-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(ca(0x000000, (up.min(1.0) * 102.0) as u8))
            .when(open, |d| {
                d.occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_drawer(cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_drawer(cx)))
                    // The window can still be moved.
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(TOP_H))
                            .occlude()
                            .window_control_area(WindowControlArea::Drag)
                            .on_mouse_down(MouseButton::Left, double_click_zooms),
                    )
            });
        div().absolute().top_0().left_0().size_full().overflow_hidden().child(behind).child(drawer).into_any_element()
    }

    /// The drawer's handle too: a click closes it, and it can be pulled down.
    fn render_drawer_head(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        // Only what it's narrowed down to: how many there are is at the bottom.
        let mut only = Vec::new();
        if !self.bin.visible.is_empty() {
            let game = if self.tab == Tab::Shots { &self.shots.game } else { &self.filter };
            only.extend((game != library::ALL).then(|| fmt::game(game).to_string()));
            only.extend((!self.query.is_empty()).then(|| format!("Results for “{}”", self.query)));
        }
        div()
            .id("drawer-head")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(DRAWER_HEAD))
            .pl(px(PAD))
            .pr(px(DRAWER_END))
            .flex()
            .items_center()
            .gap(px(9.))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, _| this.hold_drawer(f32::from(ev.position.y))))
            .child(div().flex_none().text_size(px(15.5)).text_color(c(SOFT)).font_weight(FontWeight::SEMIBOLD).child("Deleted"))
            .child(div().flex_1().min_w_0().text_size(px(12.5)).text_color(c(DIM)).truncate().child(only.join("  ·  ")))
            .child(div().flex_none().size(px(BUTTON_H)).flex().items_center().justify_center().child(gfx::icon(Icon::Down, SOFT)))
    }

    /// What the line at the drawer's bottom says. None if there's nothing.
    fn drawer_line(&self, window: &Window) -> Option<DrawerLine> {
        let n = self.bin.visible.len();
        if n == 0 {
            return None;
        }
        // The others aren't meant when only some are listed.
        let shots = self.tab == Tab::Shots;
        let game = if shots { &self.shots.game } else { &self.filter };
        let some = game != library::ALL || !self.query.is_empty() || (shots && self.shots.kind.is_some());
        let (label, question) = match (n, some) {
            (1, _) => ("Delete", "Delete it for good?".to_string()),
            (_, true) => ("Delete these", format!("Delete these {n} for good?")),
            (_, false) => ("Delete all", format!("Delete all {n} for good?")),
        };
        let size = fmt::total(self.bin.shown().map(|d| d.clip.size).sum());
        let count = if self.main_w >= ROOMY { bin::count(self.bin.shown()) } else { n.to_string() };
        let info = format!("{count}  ·  {size}");

        // "Keep" is exactly where the button was. What's left of that is about
        // as long before and after, so both are nearly in the middle.
        let button_w = 2.0 * LINE_PAD + GRID as f32 + LINE_GAP + line_width(label, window).ceil();
        let left = (line_width(&info, window) + line_width(&question, window) + LINE_GAP + LINE_DELETE_W) / 2.0 + LINE_GAP;
        let at = ((self.main_w + left - button_w) / 2.0).round();
        Some(DrawerLine { info, question, label, at, button_w })
    }

    /// How many there are, and a button that asks before it deletes them all.
    /// At the bottom, like the page's own lines.
    fn render_drawer_line(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let DrawerLine { info, question, label, at, button_w } = self.drawer_line(window)?;
        let cell = |id: &'static str, w: f32| {
            div().id(id).group(id).flex_none().w(px(w)).h(px(LINE_H)).flex().items_center().justify_center().rounded(px(6.)).cursor_pointer()
        };
        let answer = |id, w, color, label| {
            cell(id, w).text_color(c(color)).hover(|s| s.bg(c(BTN2_HOVER))).active(|s| s.bg(c(BTN2_PRESS))).child(label)
        };
        let before = div().absolute().top_0().right(px(self.main_w - at + LINE_GAP)).h(px(LINE_H)).flex().items_center().gap(px(LINE_GAP));
        let before = before.whitespace_nowrap().text_color(c(TEXT));
        let (before, button) = if self.bin.ask == Some(Ask::All) {
            let yes = answer("erase-all", LINE_DELETE_W, DANGER, "Delete").on_click(cx.listener(|this, _, _, cx| this.erase_asked(cx)));
            let no = answer("keep-all", button_w, TEXT, "Keep").bg(c(BTN2)).on_click(cx.listener(|this, _, _, cx| this.ask_erase(None, cx)));
            (before.child(question).child(yes), no)
        } else {
            let ask = cell("ask-all", button_w)
                .child(lit("ask-all", SOFT, DANGER, |color| trash_sign(label, color)))
                .on_click(cx.listener(|this, _, _, cx| this.ask_erase(Some(Ask::All), cx)));
            (before.child(info), ask)
        };
        let line = div().relative().size_full().text_size(px(12.)).tnum().child(before);
        Some(hint_line().bottom(px(DRAWER_BELOW)).child(line.child(button.absolute().top_0().left(px(at)))))
    }

    /// The cards, as on the page. There can be hundreds, so only those in sight
    /// are really there.
    fn render_drawer_cards(&mut self, cx: &mut Context<Self>) -> Div {
        let n = self.bin.visible.len();
        // They end where that line starts; the drawer's outline takes a pixel.
        let line = if n > 0 { HINT_H + 1.0 } else { 0.0 };
        let area = div().absolute().top(px(DRAWER_HEAD)).left_0().right_0().h(px(self.view_h - self.drawer_top() - DRAWER_HEAD - line));
        if n == 0 {
            let none = (!self.query.is_empty()).then(|| format!("Nothing deleted matches “{}”.", self.query));
            return area.child(div().px(px(PAD)).py(px(4.)).text_color(c(DIM)).truncate().children(none));
        }
        let cols = self.cols.max(1);
        let cw = library::card_width(self.main_w - 2.0 * PAD, cols).floor();
        let ch = library::card_height(cw);
        let rows = cx.processor(move |this: &mut Self, rows: std::ops::Range<usize>, _: &mut Window, cx| {
            let row = |row: usize| {
                let mut line = div().flex().items_start().gap(px(GAP_X)).px(px(PAD)).w_full().h(px(ch + GAP_Y));
                for pos in row * cols..(row + 1) * cols {
                    let Some(&i) = this.bin.visible.get(pos) else { break };
                    let d = this.bin.clips()[i].clone();
                    line = line.child(this.deleted_card(pos, &d, cw, ch, cx));
                }
                line
            };
            rows.map(row).collect()
        });
        area.child(uniform_list("drawer-cards", n.div_ceil(cols), rows).track_scroll(self.bin.scroll.clone()).size_full())
    }

    fn deleted_card(&mut self, pos: usize, d: &Deleted, cw: f32, ch: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let clip = &d.clip;
        self.want_thumb(clip, &d.original);
        let path = clip.path.clone();
        let selected = self.bin.selected.as_ref() == Some(&path);
        let asking = self.bin.ask.as_ref() == Some(&Ask::One(path.clone()));
        let group: SharedString = format!("in-drawer-{pos}").into();

        // Faded, as they're only half there.
        let shot = d.is_shot();
        let picture = if shot { self.shot_picture(clip) } else { self.thumb_picture(&path) };
        let picture = div().absolute().top_0().left_0().size_full().opacity(0.7).child(picture);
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
            .child(buttons);

        let sub = if asking {
            div().text_color(c(DANGER)).child("This can't be undone")
        } else {
            let age = SystemTime::now().duration_since(d.at).map_or(0, |t| t.as_secs());
            div().truncate().child(format!("{}  ·  {}", fmt::size(clip.size), fmt::ago(age)))
        };
        let p = path.clone();
        div()
            .id(("in-drawer", pos))
            .group(group)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .w(px(cw))
            .h(px(ch))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.pick_deleted(p.clone());
                window.focus(&this.focus);
                cx.notify();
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
            .child(div().text_size(px(12.)).line_height(px(17.)).text_color(c(DIM)).tnum().whitespace_nowrap().overflow_hidden().child(sub))
    }

    fn pick_deleted(&mut self, path: PathBuf) {
        (self.bin.selected, self.bin.ask) = (Some(path), None);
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
        self.pick_deleted(path.clone());
        self.ask_erase(Some(Ask::One(path)), cx);
    }

    /// A key while the drawer is open.
    pub fn drawer_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "left" => self.move_in_drawer(-1, 0, cx),
            "right" => self.move_in_drawer(1, 0, cx),
            "up" => self.move_in_drawer(0, -1, cx),
            "down" => self.move_in_drawer(0, 1, cx),
            "escape" if self.bin.ask.is_none() => self.close_drawer(cx),
            "escape" => self.ask_erase(None, cx),
            key => {
                let Some(path) = self.picked_deleted() else { return };
                match key {
                    // Holding a key down isn't an answer.
                    _ if ev.is_held => {}
                    "enter" if self.bin.ask.is_none() => self.restore_path(&path, cx),
                    "delete" => self.delete_key(path, cx),
                    "backspace" if cfg!(target_os = "macos") => self.delete_key(path, cx),
                    _ => {}
                }
            }
        }
    }

    /// Once to ask, twice to do it.
    fn delete_key(&mut self, path: PathBuf, cx: &mut Context<Self>) {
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
    use std::time::Duration;

    use crate::view_side::SIDE_W;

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
            show_drawer(app, cx);
        });
        until(&app, cx, |app| app.bin.clips().len() == 3 && app.clips.len() == 1);
        app.update(cx, show_drawer);
        cx.run_until_parked();
        (app, cx, dir)
    }

    /// Without waiting until it's up.
    fn show_drawer(app: &mut PirouetteApp, cx: &mut Context<PirouetteApp>) {
        app.open_drawer(cx);
        app.bin.slide = anim::Tween::sheet(1.0);
        cx.notify();
    }

    fn hide_drawer(app: &mut PirouetteApp, cx: &mut Context<PirouetteApp>) {
        app.close_drawer(cx);
        app.bin.slide = anim::Tween::sheet(0.0);
        cx.notify();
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

    /// The window's size.
    fn window(cx: &mut VisualTestContext) -> (f32, f32) {
        cx.update(|window, _| (f32::from(window.viewport_size().width), f32::from(window.viewport_size().height)))
    }

    /// The width of a card, and the top of the open drawer.
    fn sizes(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext) -> (f32, f32) {
        cx.update(|_, cx| {
            let app = app.read(cx);
            (library::card_width(app.main_w - 2.0 * PAD, app.cols).floor(), app.drawer_top())
        })
    }

    /// Click `dx` right of the middle of a card's picture in the first row.
    fn click_card(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, col: usize, dx: f32) {
        let (cw, top) = sizes(app, cx);
        click(cx, SIDE_W + PAD + col as f32 * (cw + GAP_X) + cw / 2.0 + dx, top + DRAWER_HEAD + cw * 9.0 / 32.0);
    }

    fn click(cx: &mut VisualTestContext, x: f32, y: f32) {
        let at = point(px(x), px(y));
        // The buttons come with the pointer.
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    /// In the line at the drawer's bottom, `dx` right of the middle of "Delete
    /// all", or of "Keep", which is in the same place.
    fn click_all(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, dx: f32) {
        let line = cx.update(|window, cx| app.read(cx).drawer_line(window)).unwrap();
        let h = window(cx).1;
        click(cx, SIDE_W + line.at + line.button_w / 2.0 + dx, h - HINT_H + LINE_H / 2.0);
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
        let line = cx.update(|window, cx| app.read(cx).drawer_line(window)).unwrap();
        assert_eq!((line.info.as_str(), line.label, line.question.as_str()), ("2 clips  ·  2 KB", "Delete all", "Delete all 2 for good?"));
        let half = line.button_w / 2.0;
        for dx in [0.0, 2.0 - half, half - 2.0] {
            click_all(&app, cx, dx);
            assert_eq!(ask(cx), Some(Ask::All));
            click_all(&app, cx, dx);
            assert_eq!(ask(cx), None);
        }
        click_all(&app, cx, 0.0);
        click_all(&app, cx, -half - LINE_GAP - LINE_DELETE_W / 2.0);
        until(&app, cx, |app| app.toast.as_ref().is_some_and(|t| t.text.starts_with("Deleted 2 clips for good")));
        assert_eq!(std::fs::read_dir(dir.join("bin")).unwrap().count(), 0);
        assert_eq!(cx.update(|_, cx| app.read(cx).clips.len()), 1, "clips that weren't deleted stay");
        assert!(cx.update(|_, cx| !app.read(cx).bin.open && app.read(cx).hint_space() == 0.0), "there's nothing in it");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_clip_is_restored_with_a_click(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("restore", cx);
        click_card(&app, cx, 0, -(TRASH_W + 7.0) / 2.0);
        until(&app, cx, |app| app.clips.len() == 2 && app.bin.clips().len() == 2);
        assert!(dir.join(NAMES[2]).exists());
        until(&app, cx, |app| app.selected == Some(app.config.save_folder.join(NAMES[2])));
        assert!(cx.update(|_, cx| app.read(cx).bin.open), "for the next one");
        // A click above it closes it, and only that.
        click(cx, SIDE_W + 200.0, 200.0);
        assert!(cx.update(|_, cx| !app.read(cx).bin.open && app.read(cx).selected == Some(dir.join(NAMES[2]))));
        app.update(cx, hide_drawer);
        cx.run_until_parked();
        // The line at the bottom opens it, and its heading closes it again.
        let (w, h) = window(cx);
        let top = sizes(&app, cx).1;
        for (y, open) in [(h - 15.0, true), (top + 20.0, false)] {
            click(cx, SIDE_W + (w - SIDE_W) / 2.0, y);
            assert_eq!(cx.update(|_, cx| app.read(cx).bin.open), open);
            app.update(cx, |app, cx| {
                app.bin.slide = anim::Tween::sheet(if open { 1.0 } else { 0.0 });
                cx.notify();
            });
            cx.run_until_parked();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_search_and_the_keys_work_here_too(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("keys", cx);
        app.update(cx, |app, cx| app.search.update(cx, |s, cx| s.set_text("cs2", cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| app.read(cx).bin.open && names(app.read(cx)) == [NAMES[2], NAMES[0]]));
        // All of these, and only these.
        let line = cx.update(|window, cx| app.read(cx).drawer_line(window)).unwrap();
        assert_eq!((line.label, line.question.as_str()), ("Delete these", "Delete these 2 for good?"));
        click_all(&app, cx, 0.0);
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.ask.clone()), Some(Ask::All));
        cx.simulate_keystrokes("escape");
        assert!(cx.update(|_, cx| app.read(cx).bin.ask.is_none() && app.read(cx).bin.open));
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
        assert!(cx.update(|_, cx| !app.read(cx).bin.open));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_drawer_follows_the_pointer(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("pull", cx);
        app.update(cx, hide_drawer);
        cx.run_until_parked();
        let (w, h) = window(cx);
        let (x, top) = (SIDE_W + (w - SIDE_W) / 2.0, sizes(&app, cx).1);
        // Pull from one height to another, and wait before letting go, so it's
        // not thrown. Says how far up it was, and whether it's open then.
        let pull = |cx: &mut VisualTestContext, from: f32, to: f32| {
            cx.simulate_mouse_down(point(px(x), px(from)), MouseButton::Left, Modifiers::default());
            for y in [(from + to) / 2.0, to] {
                cx.simulate_mouse_move(point(px(x), px(y)), MouseButton::Left, Modifiers::default());
            }
            let up = cx.update(|_, cx| app.read(cx).bin.slide.value(Instant::now()));
            std::thread::sleep(Duration::from_millis(120));
            cx.simulate_mouse_up(point(px(x), px(to)), MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
            let open = cx.update(|_, cx| app.read(cx).bin.open);
            app.update(cx, |app, cx| {
                app.bin.slide = anim::Tween::sheet(if open { 1.0 } else { 0.0 });
                cx.notify();
            });
            cx.run_until_parked();
            (up, open)
        };
        let handle = h - 15.0;
        let travel = h - HINT_H - top;
        let (up, open) = pull(cx, handle, handle - travel * 0.3);
        assert!((up - 0.3).abs() < 0.01 && !open, "{up}");
        let (up, open) = pull(cx, handle, handle - travel * 0.7);
        assert!((up - 0.7).abs() < 0.01 && open, "{up}");
        // Further than it goes, and back down.
        let (up, open) = pull(cx, top + 20.0, 60.0);
        assert!(up > 1.0 && up < 1.15 && open, "{up}");
        let (up, open) = pull(cx, top + 20.0, top + 20.0 + travel * 0.8);
        assert!((up - 0.2).abs() < 0.01 && !open, "{up}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_drawer_is_about_the_page_it_is_on(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("about", cx);
        std::fs::write(dir.join("cs2 2026-12-24 10-00-00.mp4"), b"x").unwrap();
        app.update(cx, |app, cx| {
            hide_drawer(app, cx);
            app.scan_again();
        });
        until(&app, cx, |app| app.clips.len() == 2);
        let state = |cx: &mut VisualTestContext| cx.update(|_, cx| (app.read(cx).bin.visible.len(), app.read(cx).hint_space() > 0.0));
        assert_eq!(state(cx), (3, true));
        app.update(cx, |app, cx| app.set_filter("cs2", cx));
        assert_eq!(state(cx), (2, true));
        app.update(cx, |app, cx| app.set_filter("kept", cx));
        assert_eq!(state(cx), (0, false));
        app.update(cx, |app, cx| app.set_filter(library::ALL, cx));
        // No screenshots were deleted, and there's no page under Settings.
        app.update(cx, |app, cx| app.show_side(Tab::Shots, cx));
        assert_eq!(state(cx), (0, false));
        app.update(cx, |app, cx| app.show_side(Tab::Clips, cx));
        assert_eq!(state(cx), (3, true));
        app.update(cx, |app, cx| app.show_settings(cx));
        assert_eq!(state(cx), (3, false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_clip_dragged_down_is_deleted(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("drag", cx);
        app.update(cx, |app, cx| {
            hide_drawer(app, cx);
        });
        cx.run_until_parked();
        let (w, h) = window(cx);
        let card = point(px(SIDE_W + PAD + 60.0), px(CARDS_TOP + 30.0));
        let spot = point(px(w - 100.0), px(h - 40.0));
        let drag = |cx: &mut VisualTestContext, to: Point<Pixels>| {
            cx.simulate_mouse_down(card, MouseButton::Left, Modifiers::default());
            for at in [card + point(px(9.), px(9.)), to, to] {
                cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::default());
            }
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
        };
        // Let go somewhere else, nothing happens.
        drag(cx, point(px(SIDE_W - 30.0), px(300.0)));
        assert_eq!(cx.update(|_, cx| (app.read(cx).clips.len(), app.read(cx).bin.open)), (1, false));
        drag(cx, spot);
        until(&app, cx, |app| app.clips.is_empty() && app.bin.clips().len() == 4);
        assert!(!dir.join("kept 2026-12-23 10-00-00.mp4").exists());
        assert!(cx.update(|_, cx| !app.read(cx).bin.open));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_drawer_follows_the_keys_through_hundreds(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("many", cx);
        app.update(cx, |app, cx| {
            // A look that's still on its way would bring back the real ones.
            app.bin.change();
            let one = app.bin.clips()[0].clone();
            let many = (0..300).map(|i| {
                let mut d = one.clone();
                d.clip.path = format!("{i}.mp4").into();
                d
            });
            app.bin.found.clips = many.collect();
            app.fill_drawer();
            cx.notify();
        });
        cx.run_until_parked();
        let (cw, top) = sizes(&app, cx);
        let cols = cx.update(|_, cx| app.read(cx).cols);
        let view = window(cx).1 - top - DRAWER_HEAD - HINT_H - 1.0;
        let step = library::card_height(cw) + GAP_Y;
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let bin = &app.read(cx).bin;
                (bin.focused_pos(), -f32::from(bin.scroll.0.borrow().base_handle.offset().y))
            })
        };
        cx.simulate_keystrokes("right right");
        for _ in 0..10 {
            cx.simulate_keystrokes("down");
        }
        cx.run_until_parked();
        let (pos, y) = state(cx);
        assert_eq!(pos, Some(1 + 10 * cols));
        assert!(y > 0.0 && y <= 10.0 * step && y + view >= 11.0 * step - 0.5, "{y}");
        // The wheel goes to both ends, and not past them.
        let over = point(px(SIDE_W + 200.0), px(window(cx).1 - 60.0));
        let all = 300_usize.div_ceil(cols) as f32 * step;
        for (by, wanted) in [(1e6, 0.0), (-1e6, all - view)] {
            cx.simulate_event(gpui::ScrollWheelEvent {
                position: over,
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(by))),
                ..Default::default()
            });
            cx.run_until_parked();
            assert!((state(cx).1 - wanted).abs() < 1.5, "{} for {wanted}", state(cx).1);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_deleted_clip_can_be_brought_back_at_once(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("undo", cx);
        let clip = dir.join("kept 2026-12-23 10-00-00.mp4");
        let key = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };
        cx.simulate_keystrokes("escape");
        for wait in [true, false] {
            app.update(cx, |app, cx| app.run_act(crate::app::Act::Delete, clip.clone(), cx));
            if wait {
                until(&app, cx, |app| app.bin.undo.len() == 1);
                assert!(!clip.exists());
                assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 4);
                assert!(cx.update(|_, cx| app.read(cx).toast.is_none()), "it goes without a word");
            }
            // Also right away, before it's in the bin.
            cx.simulate_keystrokes(key);
            until(&app, cx, |app| app.clips.len() == 1 && app.bin.clips().len() == 3 && app.deleting.is_empty());
            assert!(clip.exists());
            assert!(cx.update(|_, cx| app.read(cx).selected == Some(clip.clone())));
        }
        // Nothing left to undo.
        cx.simulate_keystrokes(key);
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_drawer_closes_with_its_arrow(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("close", cx);
        // Full, asking, and empty, in a wide window and in the smallest one.
        for size in [(1120.0, 760.0), (520.0, 520.0)] {
            cx.simulate_resize(gpui::size(px(size.0), px(size.1)));
            for (query, ask) in [("", None), ("", Some(Ask::All)), ("nothing like it", None)] {
                app.update(cx, |app, cx| {
                    app.query = query.into();
                    app.refilter();
                    show_drawer(app, cx);
                    app.bin.ask = ask;
                });
                cx.run_until_parked();
                let (w, top) = (window(cx).0, sizes(&app, cx).1);
                assert!(top >= TOP_H && size.1 - top >= DRAWER_MIN);
                click(cx, w - DRAWER_END - BUTTON_H / 2.0, top + DRAWER_HEAD / 2.0);
                assert!(cx.update(|_, cx| !app.read(cx).bin.open), "{size:?} “{query}”");
                assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 3);
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
