//! What was deleted, clips and screenshots: the tray that slides up from the
//! bottom, and the grey cards between the others. Both have buttons to restore
//! one and to delete it for good. Also dragging a card onto the bin.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, ClickEvent, Context, Div, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, RenderImage,
    SharedString, Stateful, Window, WindowControlArea, div, img, point, px,
};
use pirouette_core::recycled::Deleted;
use pirouette_core::shots::title;

use crate::anim;
use crate::app::{Act, PirouetteApp, Tab, ThumbState};
use crate::bin::{self, Ask};
use crate::fmt;
use crate::gfx;
use crate::icons::Icon;
use crate::library;
use crate::theme::*;
use crate::view::TOP_H;
use crate::view_clips::recent;
use crate::view_side::{Tip, double_click_zooms};
use crate::widgets::{Tnum, length_badge, toggle};

/// The tray: its size, how far it's from the window's edges, and its cards.
const TRAY_H: f32 = 216.0;
const TRAY_EMPTY_H: f32 = 92.0;
const TRAY_GAP: f32 = 12.0;
const TRAY_PAD: f32 = 18.0;
/// Right of its close button.
const TRAY_END: f32 = 12.0;
const TRAY_TOP: f32 = 58.0;
const TRAY_CARD_W: f32 = 160.0;
const TRAY_CARD_GAP: f32 = 12.0;

/// The buttons that ask and the ones that answer are as wide, so the pointer
/// is on "Keep" after the first click, not on what can't be undone.
const ALL_W: f32 = 168.0;
const RESTORE_W: f32 = 86.0;
const TRASH_W: f32 = 30.0;
const DELETE_W: f32 = 66.0;
const KEEP_W: f32 = RESTORE_W + TRASH_W - DELETE_W;
const BUTTON_H: f32 = 28.0;
/// The button that really deletes them all, where there's little room.
const ALL_SMALL_W: f32 = 84.0;
/// Without this much room, only the switch is next to a heading.
const ROOMY: f32 = 660.0;

/// Where a deleted clip or screenshot is shown.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Tray,
    /// Between the others.
    Grid,
}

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

/// A card on its way to the bin.
pub struct Dragged(pub PathBuf);

/// What's under the pointer meanwhile.
pub struct DragPicture {
    img: Option<Arc<RenderImage>>,
    /// Where the pointer was on the card.
    at: Point<Pixels>,
}

const DRAG_W: f32 = 144.0;
const DRAG_H: f32 = 81.0;

impl Render for DragPicture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The card is drawn from its own corner, and this is smaller.
        div().pl(self.at.x - px(DRAG_W / 2.0)).pt(self.at.y - px(DRAG_H / 2.0)).child(
            div()
                .relative()
                .w(px(DRAG_W))
                .h(px(DRAG_H))
                .rounded(px(7.))
                .bg(c(FIELD))
                .opacity(0.85)
                .children(self.img.clone().map(|i| img(i).absolute().top_0().left_0().size_full().rounded(px(7.)).object_fit(gpui::ObjectFit::Cover)))
                .child(div().absolute().top_0().left_0().size_full().rounded(px(7.)).border(px(1.5)).border_color(c(RED))),
        )
    }
}

impl PirouetteApp {
    /// Let a card be dragged onto the bin.
    pub fn draggable(&self, card: Stateful<Div>, path: &std::path::Path) -> Stateful<Div> {
        let img = match self.thumbs.get(path).map(|t| &t.state) {
            Some(ThumbState::Ready(i)) => Some(i.clone()),
            _ => None,
        };
        card.on_drag(Dragged(path.to_path_buf()), move |_, at, _, cx| cx.new(|_| DragPicture { img: img.clone(), at }))
    }

    /// The bin in the sidebar, which opens the tray.
    pub fn render_bin(&self, narrow: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let (open, count) = (self.bin.open, self.bin.clips().len());
        let dragging = cx.has_active_drag();
        let color = if dragging { DANGER } else if open { TEXT } else { SOFT };
        div()
            .id("bin")
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .min_w(px(40.))
            .h(px(36.))
            .px(px(if narrow { 0. } else { 9. }))
            .rounded(px(7.))
            .border_1()
            .border_color(if dragging { c(DANGER) } else { ca(0xffffff, 0) })
            .cursor_pointer()
            .when(open, |d| d.bg(ca(0xffffff, 0x17)))
            .hover(|s| s.bg(ca(0xffffff, if open { 0x17 } else { 0x0c })))
            .drag_over::<Dragged>(|s, _, _, _| s.bg(ca(DANGER, 0x30)))
            .child(gfx::icon(Icon::Trash, color))
            .when(!narrow && count > 0, |d| {
                d.child(div().text_size(px(11.5)).text_color(c(if dragging { DANGER } else { DIM })).tnum().child(count.to_string()))
            })
            .when(!open && !dragging, |d| d.tooltip(|_, cx| cx.new(|_| Tip::note("Deleted")).into()))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_tray(cx)))
            .on_drop(cx.listener(|this, d: &Dragged, _, cx| this.run_act(Act::Delete, d.0.clone(), cx)))
    }

    /// How much of the window's bottom the tray takes.
    pub fn tray_space(&self) -> f32 {
        if self.bin.open { self.tray_height() + TRAY_GAP } else { 0.0 }
    }

    fn tray_height(&self) -> f32 {
        if self.bin.visible.is_empty() { TRAY_EMPTY_H } else { TRAY_H }
    }

    /// The tray, with what's behind it dimmed. Fills the main area.
    pub fn render_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = Instant::now();
        let (open, up) = (self.bin.open, self.bin.slide.value(now));
        if !self.bin.slide.done(now) {
            window.request_animation_frame();
        } else if !open {
            return None;
        }
        let height = self.tray_height();
        let head = self.render_tray_head(cx);
        let cards = (!self.bin.visible.is_empty()).then(|| self.render_tray_cards(cx));
        let tray = div()
            .id("tray")
            .absolute()
            .left(px(TRAY_GAP))
            .right(px(TRAY_GAP))
            .bottom(px(TRAY_GAP - (1.0 - up) * (height + TRAY_GAP)))
            .h(px(height))
            .rounded(px(12.))
            .bg(c(MENU))
            .border_1()
            .border_color(c(MENU_EDGE))
            .occlude()
            .shadow(vec![BoxShadow {
                color: ca(0x000000, 0xaa).into(),
                offset: point(px(0.), px(-8.)),
                blur_radius: px(34.),
                spread_radius: px(0.),
            }])
            .child(head)
            .children(cards);
        let behind = div()
            .id("tray-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(ca(0x000000, (up * 153.0) as u8))
            .when(open, |d| {
                d.occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_tray(cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_tray(cx)))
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
        Some(div().absolute().top_0().left_0().size_full().overflow_hidden().child(behind).child(tray).into_any_element())
    }

    fn render_tray_head(&mut self, cx: &mut Context<Self>) -> Div {
        let n = self.bin.visible.len();
        let size = self.bin.shown().map(|d| d.clip.size).sum();
        let asking = self.bin.ask == Some(Ask::All);
        let searching = !self.query.is_empty();
        let roomy = self.main_w >= ROOMY;
        let line = if asking {
            if roomy { "This can't be undone" } else { "Can't be undone" }.to_string()
        } else if n == 0 {
            String::new()
        } else if !roomy {
            format!("{n}  ·  {}", fmt::total(size))
        } else if searching {
            format!("{}  ·  {}  ·  Results for “{}”", bin::count(self.bin.shown()), fmt::total(size), self.query)
        } else {
            format!("{}  ·  {}", bin::count(self.bin.shown()), fmt::total(size))
        };
        // Its width is worked out here: text that only fills what's left over
        // is cut off without the three dots.
        const TITLE_W: f32 = 60.0;
        const GAP: f32 = 9.0;
        let taken = match (asking, roomy) {
            _ if n == 0 => TITLE_W + GAP,
            (true, true) => TITLE_W + GAP + 2.0 * (ALL_W + GAP),
            (true, false) => ALL_SMALL_W + ALL_W + 2.0 * GAP,
            (false, _) => TITLE_W + GAP + ALL_W + GAP,
        };
        let line_w = self.main_w - 2.0 * TRAY_GAP - 2.0 - TRAY_PAD - TRAY_END - taken - GAP - BUTTON_H;
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(GAP))
            .h(px(BUTTON_H))
            .when(roomy || !asking, |d| {
                d.child(div().flex_none().w(px(TITLE_W)).text_size(px(15.5)).font_weight(FontWeight::SEMIBOLD).child("Deleted"))
            })
            .child(
                div()
                    .flex_none()
                    .w(px(line_w))
                    .text_size(px(12.5))
                    .text_color(c(if asking { DANGER } else { DIM }))
                    .tnum()
                    .truncate()
                    .child(line),
            );
        if n > 0 {
            let label = if searching { "Delete these for good" } else { "Delete all for good" };
            row = row.children(self.all_buttons(Ask::All, label, n, cx));
        }
        let row = row.child(
            div()
                .id("tray-close")
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(BUTTON_H))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(ca(0xffffff, 0x12)))
                .child(gfx::icon(Icon::Close, SOFT))
                .on_click(cx.listener(|this, _, _, cx| this.close_tray(cx))),
        );
        let none = (n == 0).then(|| match searching {
            true => format!("Nothing matches “{}”. Try a name or a game.", self.query),
            false => "What you delete goes to the Recycle Bin and shows up here.".into(),
        });
        div()
            .absolute()
            .top(px(14.))
            .left(px(TRAY_PAD))
            .right(px(TRAY_END))
            .child(row)
            .children(none.map(|text| div().mt(px(6.)).pr(px(6.)).text_size(px(12.5)).text_color(c(SOFT)).truncate().child(text)))
    }

    /// One button that asks before it deletes `n` at once, and then the answers.
    fn all_buttons(&self, ask: Ask, label: impl Into<SharedString>, n: usize, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        if self.bin.ask.as_ref() == Some(&ask) {
            let what = if n == 1 { "it".into() } else { n.to_string() };
            let (yes, w) = match self.main_w >= ROOMY {
                true => (format!("Delete {what} for good"), ALL_W),
                false => (format!("Delete {what}"), ALL_SMALL_W),
            };
            return vec![
                button("erase-all", None, yes, Tone::Danger, w, BUTTON_H).on_click(cx.listener(|this, _, _, cx| this.erase_asked(cx))),
                button("keep-all", None, "Keep", Tone::Plain, ALL_W, BUTTON_H).on_click(cx.listener(|this, _, _, cx| this.ask_erase(None, cx))),
            ];
        }
        vec![
            button("ask-all", Some(Icon::Trash), label, Tone::Quiet, ALL_W, BUTTON_H)
                .on_click(cx.listener(move |this, _, _, cx| this.ask_erase(Some(ask.clone()), cx))),
        ]
    }

    /// The cards side by side. There can be hundreds, so only those in sight
    /// are really there.
    fn render_tray_cards(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        const STEP: f32 = TRAY_CARD_W + TRAY_CARD_GAP;
        let n = self.bin.visible.len();
        let view = self.main_w - 2.0 * TRAY_GAP - 2.0;
        let all = 2.0 * TRAY_PAD + n as f32 * STEP - TRAY_CARD_GAP;
        let most = (all - view).max(0.0);
        let mut x = -f32::from(self.bin.scroll.offset().x);
        if let Some(pos) = self.bin.reveal.take() {
            let left = pos as f32 * STEP;
            x = x.clamp((left + TRAY_CARD_W + 2.0 * TRAY_PAD - view).min(left), left);
        }
        x = x.clamp(0.0, most);
        self.bin.scroll.set_offset(point(px(-x), px(0.)));

        let first = ((x - TRAY_PAD) / STEP).floor().max(0.0) as usize;
        let last = (((x + view) / STEP).ceil() as usize).min(n);
        let shown: Vec<Deleted> = self.bin.shown().skip(first).take(last - first.min(last)).cloned().collect();
        let ch = library::card_height(TRAY_CARD_W);
        let mut row = div().relative().flex_none().w(px(all)).h_full();
        for (i, d) in shown.iter().enumerate() {
            let pos = first + i;
            let card = self.deleted_card(pos, d, Place::Tray, TRAY_CARD_W, ch, cx);
            row = row.child(div().absolute().top_0().left(px(TRAY_PAD + pos as f32 * STEP)).child(card));
        }
        div()
            .id("tray-cards")
            .absolute()
            .top(px(TRAY_TOP))
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .overflow_x_scroll()
            .track_scroll(&self.bin.scroll)
            .child(row)
    }

    /// Whether deleted ones are shown between the others, next to a heading:
    /// a switch for it and, while it's on, a button to be rid of them.
    pub fn deleted_switch(&self, slide: f32, cx: &mut Context<Self>) -> Option<Div> {
        let tab = self.tab;
        if !self.bin.clips().iter().any(|d| d.is_shot() == (tab == Tab::Shots)) {
            return None;
        }
        let n = self.gone_in(tab).count();
        let asking = self.bin.ask == Some(Ask::Here);
        let mut row = div().flex_none().flex().items_center().gap(px(9.)).text_size(px(12.5)).font_weight(FontWeight::MEDIUM);
        if n > 0 && self.main_w >= ROOMY {
            row = row
                .when(asking, |d| d.child(div().text_color(c(DANGER)).font_weight(FontWeight::NORMAL).child("This can't be undone")))
                .children(self.all_buttons(Ask::Here, format!("Delete {n} for good"), n, cx));
        }
        let switch = div()
            .id("show-deleted")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(9.))
            .h(px(BUTTON_H))
            .pl(px(6.))
            .cursor_pointer()
            .text_color(c(if self.config.show_deleted { TEXT } else { SOFT }))
            .hover(|s| s.text_color(c(TEXT)))
            .child("Show deleted")
            .child(toggle("show-deleted-switch", slide))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_setting("show_deleted", cx)));
        Some(row.child(switch))
    }

    /// Where that switch is, 0 to 1, for pages that have it.
    pub fn deleted_slide(&mut self, window: &mut Window) -> f32 {
        let now = Instant::now();
        let slide = self.slide("show_deleted", now);
        if !self.slides["show_deleted"].done(now) {
            window.request_animation_frame();
        }
        slide
    }

    /// A deleted one between the others.
    pub fn render_gone_card(&mut self, pos: usize, i: usize, cw: f32, ch: f32, cx: &mut Context<Self>) -> AnyElement {
        let d = self.bin.clips()[i].clone();
        let card = self.deleted_card(pos, &d, Place::Grid, cw, ch, cx);
        if recent(self.entrance.epoch_at, 300) {
            anim::enter(card, ("deleted-fade", self.entrance.epoch as usize * 4096 + pos), 0, 160, 0.0).into_any_element()
        } else if recent(self.bin.mixed_at, 300) {
            anim::enter(card, ("deleted-mixed", pos), 0, 160, 0.0).into_any_element()
        } else {
            card.into_any_element()
        }
    }

    fn deleted_card(&mut self, pos: usize, d: &Deleted, place: Place, cw: f32, ch: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let clip = &d.clip;
        self.want_thumb(clip, &d.original);
        let path = clip.path.clone();
        // The tray and the grid behind it can show the same one.
        let mine = (place == Place::Tray) == self.bin.open;
        let selected = mine && self.bin.selected.as_ref() == Some(&path);
        let asking = mine && self.bin.ask.as_ref() == Some(&Ask::One(path.clone()));
        let (id, grid) = if place == Place::Grid { ("gone", true) } else { ("in-tray", false) };
        let group: SharedString = format!("{id}-{pos}").into();

        // Faded, as they're only half there. Between the others they're grey
        // as well, or they'd be hard to tell apart.
        let shot = d.is_shot();
        let picture = if shot { self.shot_picture(clip, grid) } else { self.thumb_picture(&path, grid) };
        let picture = div().absolute().top_0().left_0().size_full().opacity(if grid { 0.45 } else { 0.6 }).child(picture);
        let shade = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(7.))
            .group_hover(group.clone(), |s| s.bg(ca(0x000000, 0x66)))
            .when(selected || asking, |d| d.bg(ca(0x000000, 0x66)))
            .map(|d| match (selected, grid) {
                (true, _) => d.border(px(1.5)).border_color(c(RED)),
                (_, true) => d.border_1().border_dashed().border_color(ca(0xffffff, 0x40)),
                _ => d.border_1().border_color(ca(0xffffff, 0x12)),
            });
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
            .when(!shot, |d| d.child(length_badge(fmt::time_whole(clip.duration_secs)).when(grid, |d| d.text_color(c(DIM)))))
            // Here clips and screenshots are side by side.
            .when(shot && !grid, |d| d.child(camera_badge()))
            .child(buttons);

        let sub = if asking {
            div().text_color(c(DANGER)).child("This can't be undone")
        } else {
            let age = SystemTime::now().duration_since(d.at).map_or(0, |t| t.as_secs());
            let deleted = if grid { "Deleted " } else { "" };
            div().truncate().child(format!("{}  ·  {deleted}{}", fmt::size(clip.size), fmt::ago(age)))
        };
        let p = path.clone();
        div()
            .id((id, pos))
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
                    .mt(px(if grid { 13. } else { 10. }))
                    .when(!grid, |d| d.text_size(px(12.)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(if grid { DIM } else { SOFT }))
                    .truncate()
                    .child(if shot { title(&clip.file_name) } else { fmt::stem(&clip.file_name).to_string() }),
            )
            .child(div().text_size(px(12.)).line_height(px(17.)).text_color(c(DIM)).tnum().whitespace_nowrap().overflow_hidden().child(sub))
    }

    /// Pick one, and nothing else.
    fn pick_deleted(&mut self, path: PathBuf) {
        self.unpick_deleted();
        self.bin.selected = Some(path);
        if !self.bin.open {
            match self.tab {
                Tab::Shots => self.shots.selected = None,
                _ => self.selected = None,
            }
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
        self.pick_deleted(path.clone());
        self.ask_erase(Some(Ask::One(path)), cx);
    }

    /// A key while the tray is open.
    pub fn tray_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "left" => self.move_in_tray(-1, cx),
            "right" => self.move_in_tray(1, cx),
            "escape" if self.bin.ask.is_none() => self.close_tray(cx),
            _ => {
                self.deleted_key(ev, cx);
            }
        }
    }

    /// A key while a deleted one is picked, in the tray or between the others.
    /// False if it isn't about that one.
    pub fn deleted_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let key = ev.keystroke.key.as_str();
        if key == "escape" && self.bin.ask.is_some() {
            self.ask_erase(None, cx);
            return true;
        }
        let Some(path) = self.picked_deleted() else { return false };
        match key {
            "left" | "right" | "up" | "down" => return false,
            // Holding a key down isn't an answer.
            _ if ev.is_held => {}
            "enter" if self.bin.ask.is_none() => self.restore_path(&path, cx),
            "delete" => self.delete_key(path, cx),
            "backspace" if cfg!(target_os = "macos") => self.delete_key(path, cx),
            _ => {}
        }
        true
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
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use pirouette_core::recycled;
    use std::time::Duration;

    use crate::library::{Cell, GAP_X};
    use crate::view_clips::PAD;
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
            show_tray(app, cx);
        });
        until(&app, cx, |app| app.bin.clips().len() == 3 && app.clips.len() == 1);
        (app, cx, dir)
    }

    /// Without waiting until it's up.
    fn show_tray(app: &mut PirouetteApp, cx: &mut Context<PirouetteApp>) {
        app.open_tray(cx);
        app.bin.slide = anim::Tween::at(1.0);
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

    /// Click `dx` right of the middle of a card's picture in the tray.
    fn click_card(cx: &mut VisualTestContext, col: usize, dx: f32) {
        let x = SIDE_W + TRAY_GAP + TRAY_PAD + col as f32 * (TRAY_CARD_W + TRAY_CARD_GAP) + TRAY_CARD_W / 2.0 + dx;
        let y = window(cx).1 - TRAY_GAP - TRAY_H + TRAY_TOP + 45.0;
        click(cx, x, y);
    }

    fn click(cx: &mut VisualTestContext, x: f32, y: f32) {
        let at = point(px(x), px(y));
        // The buttons come with the pointer.
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    /// The buttons in the tray's heading, left of the one that closes it.
    fn click_all(cx: &mut VisualTestContext, from_right: f32) {
        let (w, h) = window(cx);
        click(cx, w - TRAY_GAP - 12.0 - BUTTON_H - 9.0 - from_right, h - TRAY_GAP - TRAY_H + 14.0 + BUTTON_H / 2.0);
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
        click_card(cx, 1, TRASH);
        assert!(matches!(ask(cx), Some(Ask::One(_))));
        click_card(cx, 1, TRASH);
        assert_eq!(ask(cx), None);
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 3);
        click_card(cx, 1, TRASH);
        click_card(cx, 1, DELETE);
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
        click_card(cx, 0, -(TRASH_W + 7.0) / 2.0);
        until(&app, cx, |app| app.clips.len() == 2 && app.bin.clips().len() == 2);
        assert!(dir.join(NAMES[2]).exists());
        until(&app, cx, |app| app.selected == Some(app.config.save_folder.join(NAMES[2])));
        assert!(cx.update(|_, cx| app.read(cx).bin.open), "for the next one");
        // A click next to the tray closes it, and only that.
        click(cx, SIDE_W + 200.0, 300.0);
        assert!(cx.update(|_, cx| !app.read(cx).bin.open && app.read(cx).selected == Some(dir.join(NAMES[2]))));
        // The bin opens it, and closes it again.
        let h = window(cx).1;
        for open in [true, false] {
            click(cx, SIDE_W - 30.0, h - 29.0);
            assert_eq!(cx.update(|_, cx| (app.read(cx).bin.open, app.read(cx).tab == Tab::Clips)), (open, true));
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
        click_all(cx, ALL_W / 2.0);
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

    /// What the grid shows: names, with a - in front of deleted ones.
    fn grid(app: &PirouetteApp, tab: Tab) -> Vec<String> {
        let list = if tab == Tab::Shots { &app.shots.found } else { &app.clips };
        let name = |cell: &Cell| match *cell {
            Cell::Live(i) => list[i].file_name.clone(),
            Cell::Gone(i) => format!("-{}", app.bin.clips()[i].clip.file_name),
        };
        app.grid(tab).iter().map(name).map(|n| n.split(" 1").next().unwrap().replace("2026-12-", "")).collect()
    }

    #[gpui::test]
    fn deleted_clips_can_stay_where_they_were(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("mixed", cx);
        for (name, at) in [("cs2 2026-12-21 18-00-00.mp4", 9), ("cs2 2026-12-19 10-00-00.mp4", 8)] {
            std::fs::write(dir.join(name), vec![0; 1000 + at]).unwrap();
        }
        app.update(cx, |app, cx| {
            app.close_tray(cx);
            app.bin.slide = anim::Tween::at(0.0);
            app.scan_again();
        });
        until(&app, cx, |app| app.clips.len() == 3);
        let now = |cx: &mut VisualTestContext| cx.update(|_, cx| grid(app.read(cx), Tab::Clips).join(" "));
        assert_eq!(now(cx), "kept 23 cs2 21 cs2 19");
        app.update(cx, |app, cx| app.toggle_setting("show_deleted", cx));
        assert_eq!(now(cx), "kept 23 -cs2 22 cs2 21 -apex 21 -cs2 20 cs2 19");
        // Only this game's, and only what the search finds.
        app.update(cx, |app, cx| app.set_filter("cs2", cx));
        assert_eq!(now(cx), "-cs2 22 cs2 21 -cs2 20 cs2 19");
        app.update(cx, |app, cx| app.search.update(cx, |s, cx| s.set_text("12-20", cx)));
        cx.run_until_parked();
        assert_eq!(now(cx), "-cs2 20");
        app.update(cx, |app, cx| app.search.update(cx, |s, cx| s.set_text("", cx)));
        cx.run_until_parked();

        // The keys go from one to the next, whichever it is, and what they do
        // is about the picked one, not about the clip at the top.
        let picked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let app = app.read(cx);
                (app.picked_cell(Tab::Clips), app.picked_deleted().is_some(), app.selected.is_some())
            })
        };
        cx.simulate_keystrokes("right");
        assert_eq!(picked(cx), (Some(0), true, false));
        cx.simulate_keystrokes("e");
        assert!(cx.update(|_, cx| app.read(cx).editor.is_none()));
        cx.simulate_keystrokes("right");
        assert_eq!(picked(cx), (Some(1), false, true));
        cx.simulate_keystrokes("left delete");
        assert!(matches!(cx.update(|_, cx| app.read(cx).bin.ask.clone()), Some(Ask::One(_))));
        cx.simulate_keystrokes("escape");
        assert_eq!(cx.update(|_, cx| app.read(cx).bin.ask.clone()), None);
        // Restored: it's the same place, only not grey.
        cx.simulate_keystrokes("enter");
        until(&app, cx, |app| grid(app, Tab::Clips).join(" ") == "cs2 22 cs2 21 -cs2 20 cs2 19");
        until(&app, cx, |app| app.picked_cell(Tab::Clips) == Some(0) && app.selected.is_some());
        // Gone for good: the next one is picked.
        cx.simulate_keystrokes("right right delete delete");
        until(&app, cx, |app| grid(app, Tab::Clips).join(" ") == "cs2 22 cs2 21 cs2 19");
        assert_eq!(picked(cx), (Some(2), false, true));

        // All that are left here, not the ones of another game.
        app.update(cx, |app, cx| app.set_filter("kept", cx));
        app.update(cx, |app, cx| app.ask_erase(Some(Ask::Here), cx));
        app.update(cx, |app, cx| app.erase_asked(cx));
        assert_eq!(cx.update(|_, cx| names(app.read(cx)).join(" ")), NAMES[1]);
        app.update(cx, |app, cx| app.set_filter(library::ALL, cx));
        app.update(cx, |app, cx| app.ask_erase(Some(Ask::Here), cx));
        app.update(cx, |app, cx| app.erase_asked(cx));
        until(&app, cx, |app| app.bin.clips().is_empty() && app.toast.as_ref().is_some_and(|t| t.text.starts_with("Deleted for good")));
        assert_eq!(now(cx), "kept 23 cs2 22 cs2 21 cs2 19");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_switch_next_to_the_heading_works(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("switch", cx);
        std::fs::remove_file(dir.join("kept 2026-12-23 10-00-00.mp4")).unwrap();
        app.update(cx, |app, cx| {
            app.close_tray(cx);
            app.bin.slide = anim::Tween::at(0.0);
            app.scan_again();
        });
        // Without any clip there's no big picture, and the heading is on top.
        until(&app, cx, |app| app.clips.is_empty());
        let (w, _) = window(cx);
        let on = |cx: &mut VisualTestContext| cx.update(|_, cx| (app.read(cx).config.show_deleted, app.read(cx).cells.len()));
        click(cx, w - PAD - 20.0, 57.0);
        assert_eq!(on(cx), (true, 3));
        // A grey card has the same buttons: restore the first.
        let (main, cols) = cx.update(|_, cx| (app.read(cx).main_w, app.read(cx).cols));
        let cw = library::card_width(main - 2.0 * PAD, cols).floor();
        assert!(cols > 1 && GAP_X > 0.0);
        click(cx, SIDE_W + PAD + cw / 2.0 - (TRASH_W + 7.0) / 2.0, 46.0 + 22.0 + 11.0 + (cw * 9.0 / 16.0) / 2.0);
        until(&app, cx, |app| app.clips.len() == 1 && app.bin.clips().len() == 2);
        assert!(dir.join(NAMES[2]).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_clip_dropped_on_the_bin_is_deleted(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("drag", cx);
        app.update(cx, |app, cx| {
            app.close_tray(cx);
            app.bin.slide = anim::Tween::at(0.0);
        });
        cx.run_until_parked();
        let (_, h) = window(cx);
        let card = point(px(SIDE_W + PAD + 60.0), px(crate::hero::HERO_H + 24.0 + 22.0 + 11.0 + 30.0));
        let bin = point(px(SIDE_W - 30.0), px(h - 29.0));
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
        drag(cx, bin);
        until(&app, cx, |app| app.clips.is_empty() && app.bin.clips().len() == 4);
        assert!(!dir.join("kept 2026-12-23 10-00-00.mp4").exists());
        assert!(cx.update(|_, cx| !app.read(cx).bin.open), "that wasn't a click");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn the_tray_follows_the_keys_through_hundreds(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("many", cx);
        app.update(cx, |app, cx| {
            let one = app.bin.clips()[0].clone();
            let many = (0..300).map(|i| {
                let mut d = one.clone();
                d.clip.path = format!("{i}.mp4").into();
                d
            });
            app.bin.found.clips = many.collect();
            app.filter_bin();
            cx.notify();
        });
        cx.run_until_parked();
        let state = |cx: &mut VisualTestContext| cx.update(|_, cx| (app.read(cx).bin.focused_pos(), -f32::from(app.read(cx).bin.scroll.offset().x)));
        for _ in 0..31 {
            cx.simulate_keystrokes("right");
        }
        cx.run_until_parked();
        let (pos, x) = state(cx);
        let step = TRAY_CARD_W + TRAY_CARD_GAP;
        let view = cx.update(|_, cx| app.read(cx).main_w) - 2.0 * TRAY_GAP;
        assert_eq!(pos, Some(30));
        assert!(x > 0.0 && x <= 30.0 * step && x + view >= 31.0 * step, "{x}");
        // The wheel moves it sideways, and not past its ends.
        let over = point(px(SIDE_W + 200.0), px(window(cx).1 - 60.0));
        for (by, wanted) in [(1e6, 0.0), (-1e6, 300.0 * step - TRAY_CARD_GAP + 2.0 * TRAY_PAD - view + 2.0)] {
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

    #[gpui::test]
    fn the_tray_closes_with_its_button(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("close", cx);
        // Full, asking, and empty, in a wide window and in the smallest one.
        for size in [(1120.0, 760.0), (520.0, 520.0)] {
            cx.simulate_resize(gpui::size(px(size.0), px(size.1)));
            for (query, ask, height) in [("", None, TRAY_H), ("", Some(Ask::All), TRAY_H), ("nothing like it", None, TRAY_EMPTY_H)] {
                app.update(cx, |app, cx| {
                    app.query = query.into();
                    app.refilter();
                    show_tray(app, cx);
                    app.bin.ask = ask;
                    cx.notify();
                });
                cx.run_until_parked();
                let (w, h) = window(cx);
                click(cx, w - TRAY_GAP - 1.0 - TRAY_END - BUTTON_H / 2.0, h - TRAY_GAP - height + 14.0 + BUTTON_H / 2.0);
                assert!(cx.update(|_, cx| !app.read(cx).bin.open), "{size:?} “{query}”");
                assert_eq!(cx.update(|_, cx| app.read(cx).bin.clips().len()), 3);
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
