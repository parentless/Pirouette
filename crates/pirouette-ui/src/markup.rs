//! Drawing on a screenshot: the tools, what's drawn so far, undo, and saving.
//! `view_markup` draws the page, `ink` the marks.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AppContext, Bounds, Context, Entity, MouseButton, Pixels, Point, RenderImage, ScrollDelta, ScrollWheelEvent, Subscription, Window,
};
use pirouette_core::clips::ClipInfo;

use crate::app::PirouetteApp;
use crate::gfx;
use crate::ink::{self, Kind, Mark, Spot};
use crate::jobs;
use crate::msg::SaveKind;
use crate::search::{Cancel, Submit, TextField};
use crate::view_markup::Painted;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    /// Drags the picture itself, when there's more of it than fits.
    Move,
    Pen,
    Arrow,
    Box,
    Text,
}

/// Easy to see on most games, and black and white for the rest.
pub const COLORS: [u32; 6] = [0xff3b30, 0xffd60a, 0x34c759, 0x0a84ff, 0xffffff, 0x000000];
/// How much closer than the whole picture one can look, and what a notch of
/// the wheel does.
const MOST: f32 = 8.0;
const NOTCH: f32 = 1.25;
/// In a picture 1920 wide, and at least in a small one: lines, and letters.
const LINES: [(f32, f32); 3] = [(4.0, 2.0), (8.0, 3.5), (16.0, 6.0)];
const LETTERS: [(f32, f32); 3] = [(30.0, 12.0), (48.0, 18.0), (84.0, 30.0)];

/// What the next mark is made with. Kept for the next screenshot.
#[derive(Clone, Copy)]
pub struct Brush {
    pub tool: Tool,
    /// In `COLORS`.
    pub color: usize,
    /// 0 to 2.
    pub size: usize,
}

impl Default for Brush {
    fn default() -> Self {
        Self { tool: Tool::Move, color: 0, size: 1 }
    }
}

/// Which part of the picture is shown, and how large.
pub struct View {
    /// 1 shows all of it.
    pub zoom: f32,
    /// What's in the middle, as parts of the picture's width and height.
    middle: (f32, f32),
    /// Where the pointer was, while it moves the picture, and the button that's
    /// down.
    pub grab: Option<(Point<Pixels>, MouseButton)>,
    /// The picture's size when all of it is shown, and the place it has.
    pub whole: (f32, f32),
    pub room: Rc<Cell<Bounds<Pixels>>>,
}

impl Default for View {
    fn default() -> Self {
        Self { zoom: 1.0, middle: (0.5, 0.5), grab: None, whole: (1.0, 1.0), room: Rc::default() }
    }
}

/// Where a picture `len` long starts in this much room, with `middle` of it in
/// the middle: never with a gap next to it, unless it's shorter.
fn start(room: f32, len: f32, middle: f32) -> f32 {
    if len <= room { (room - len) / 2.0 } else { (room / 2.0 - middle * len).clamp(room - len, 0.0) }
}

impl View {
    pub fn size(&self) -> (f32, f32) {
        (self.whole.0 * self.zoom, self.whole.1 * self.zoom)
    }

    /// The picture's top left corner in a room this large.
    pub fn corner(&self, room: (f32, f32)) -> (f32, f32) {
        let (w, h) = self.size();
        (start(room.0, w, self.middle.0), start(room.1, h, self.middle.1))
    }

    fn room(&self) -> (f32, f32) {
        let size = self.room.get().size;
        (size.width.into(), size.height.into())
    }

    fn put_corner(&mut self, (x, y): (f32, f32)) {
        let ((w, h), room) = (self.size(), self.room());
        let middle = |room: f32, len: f32, at: f32| {
            if len <= room { 0.5 } else { (room / 2.0 - at.clamp(room - len, 0.0)) / len }
        };
        self.middle = (middle(room.0, w, x), middle(room.1, h, y));
    }

    /// Closer or further away. What's under the pointer stays there.
    fn zoom_by(&mut self, by: f32, at: Point<Pixels>) {
        let (corner, size) = (self.corner(self.room()), self.size());
        let from = self.room.get().origin;
        let at = (f32::from(at.x - from.x), f32::from(at.y - from.y));
        let part = |at: f32, corner: f32, size: f32| ((at - corner) / size.max(1.0)).clamp(0.0, 1.0);
        let on = (part(at.0, corner.0, size.0), part(at.1, corner.1, size.1));
        let zoom = (self.zoom * by).clamp(1.0, MOST);
        // Rounding isn't zoom.
        self.zoom = if zoom < 1.01 { 1.0 } else { zoom };
        let size = self.size();
        self.put_corner((at.0 - on.0 * size.0, at.1 - on.1 * size.1));
    }

    fn move_by(&mut self, by: Point<Pixels>) {
        let (x, y) = self.corner(self.room());
        self.put_corner((x + f32::from(by.x), y + f32::from(by.y)));
    }
}

/// Words that are being typed.
pub struct Typing {
    pub field: Entity<TextField>,
    /// Where it was clicked.
    at: Spot,
    /// The words were there already, this many marks from the bottom.
    old: Option<usize>,
    _listen: [Subscription; 3],
}

pub struct Markup {
    pub ver: u64,
    pub shot: ClipInfo,
    /// The picture as large as it's shown, in the screen's pixels.
    pub image: Option<Arc<RenderImage>>,
    /// The size it was made for, and whether another one is being made.
    made_for: (u32, u32),
    loading: bool,
    /// From the bottom to the top. Without them there's nothing to save.
    pub marks: Vec<Arc<Mark>>,
    /// All of them before each change, and after the ones that were undone.
    before: Vec<Vec<Arc<Mark>>>,
    after: Vec<Vec<Arc<Mark>>>,
    /// Under the pointer.
    pub live: Option<Mark>,
    pub typing: Option<Typing>,
    pub busy: Option<SaveKind>,
    /// Whether to throw the drawing away, as they're about to leave.
    pub asking: bool,
    pub view: View,
    /// Where the picture is on screen, also the parts that are cut off.
    pub place: Rc<Cell<Bounds<Pixels>>>,
    pub painted: Rc<RefCell<Painted>>,
}

impl Markup {
    /// The picture's own size.
    pub fn size(&self) -> (f32, f32) {
        (self.shot.width as f32, self.shot.height as f32)
    }

    fn spot(&self, at: Point<Pixels>) -> Spot {
        let (b, (w, h)) = (self.place.get(), self.size());
        let along = |at: Pixels, from: Pixels, len: Pixels, size: f32| {
            (f32::from(at - from) / f32::from(len).max(1.0)).clamp(0.0, 1.0) * size
        };
        (along(at.x, b.origin.x, b.size.width, w), along(at.y, b.origin.y, b.size.height, h))
    }

    /// Picture pixels in one on screen.
    fn grain(&self) -> f32 {
        self.size().0 / f32::from(self.place.get().size.width).max(1.0)
    }

    fn thick(&self, brush: Brush) -> f32 {
        let sizes = if brush.tool == Tool::Text { LETTERS } else { LINES };
        let (large, least) = sizes[brush.size];
        (large * self.shot.width.max(self.shot.height) as f32 / 1920.0).max(least)
    }

    /// The words that are being typed, moved so that they fit.
    pub fn typed(&self, brush: Brush, cx: &gpui::App) -> Option<Mark> {
        let typing = self.typing.as_ref()?;
        let text = typing.field.read(cx).text.clone();
        let size = self.thick(Brush { tool: Tool::Text, ..brush });
        let (w, h) = self.size();
        let x = typing.at.0.min(w - ink::text_width(&text, size) - size * 0.2).max(0.0);
        let y = typing.at.1.min(h - size * 0.65).max(size * 0.65);
        Some(Mark { kind: Kind::Text((x, y), text), color: COLORS[brush.color], size })
    }

    pub fn can_undo(&self) -> bool {
        self.typing.is_some() || !self.before.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        self.typing.is_none() && !self.after.is_empty()
    }

    pub fn change(&mut self, marks: Vec<Arc<Mark>>) {
        self.before.push(std::mem::replace(&mut self.marks, marks));
        self.after.clear();
    }

    fn add(&mut self, mark: Mark) {
        if mark.shows() {
            let mut marks = self.marks.clone();
            marks.push(Arc::new(mark));
            self.change(marks);
        }
    }

    /// The topmost words at this spot.
    fn words_at(&self, (x, y): Spot) -> Option<usize> {
        self.marks.iter().rposition(|m| {
            m.words().is_some_and(|[left, top, right, bottom]| (left..=right).contains(&x) && (top..=bottom).contains(&y))
        })
    }
}

impl PirouetteApp {
    pub fn open_markup(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(shot) = self.shots.found.iter().find(|s| s.path == path).cloned() else { return };
        if shot.width == 0 || shot.height == 0 {
            self.say("This picture can't be opened here", true, cx);
            return;
        }
        let ver = self.next_id();
        self.close_menu(false, cx);
        self.close_drawer(cx);
        self.go_hover.clear();
        // Looking comes first, so a drag doesn't draw before they've picked
        // something to draw with.
        self.brush.tool = Tool::Move;
        self.markup = Some(Markup {
            ver,
            shot,
            image: None,
            made_for: (0, 0),
            loading: false,
            marks: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            live: None,
            typing: None,
            busy: None,
            asking: false,
            view: View::default(),
            place: Rc::default(),
            painted: Rc::default(),
        });
        cx.notify();
    }

    pub fn close_markup(&mut self, cx: &mut Context<Self>) {
        self.go_hover.clear();
        if let Some(img) = self.markup.take().and_then(|m| m.image) {
            gfx::retire(img, cx);
        }
        self.restart_to_update(cx);
        cx.notify();
    }

    /// Something was drawn that isn't saved.
    pub fn is_marked(&self, cx: &gpui::App) -> bool {
        self.markup.as_ref().is_some_and(|m| {
            !m.marks.is_empty() || m.typing.as_ref().is_some_and(|t| !t.field.read(cx).text.trim().is_empty())
        })
    }

    /// Close the editor that's open, whichever it is. Not while it saves, and
    /// not when that would lose a drawing: then it asks, and this is false.
    pub fn leave_editor(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editor.as_ref().is_some_and(|e| e.busy.is_some()) {
            return false;
        }
        if self.editor.is_some() {
            self.close_editor(cx);
        }
        let marked = self.is_marked(cx);
        if let Some(m) = self.markup.as_mut() {
            if marked || m.busy.is_some() {
                m.asking = m.busy.is_none();
                cx.notify();
                return false;
            }
            self.close_markup(cx);
        }
        true
    }

    pub fn editing(&self) -> bool {
        self.editor.is_some() || self.markup.is_some()
    }

    /// Have the picture made for a place this large, in the screen's pixels.
    /// Closer up, it's one of a few larger sizes, so that turning the wheel
    /// doesn't make a new one each time.
    pub fn fit_picture(&mut self, (w, h): (f32, f32)) {
        let Some(m) = self.markup.as_ref() else { return };
        let step = 2_f32.powf(m.view.zoom.log2().ceil());
        let (w, h) = ((w * step).round() as u32, (h * step).round() as u32);
        // There isn't more to see than that.
        let size = if w >= m.shot.width || h >= m.shot.height { (m.shot.width, m.shot.height) } else { (w, h) };
        let Some(m) = self.markup.as_mut().filter(|m| !m.loading && m.made_for != size) else { return };
        (m.loading, m.made_for) = (true, size);
        jobs::fit_picture(&self.tx, m.ver, m.shot.path.clone(), size);
    }

    pub fn on_picture(&mut self, ver: u64, result: Result<Arc<RenderImage>, String>, cx: &mut Context<Self>) -> bool {
        let Some(m) = self.markup.as_mut().filter(|m| m.ver == ver) else { return false };
        m.loading = false;
        match result {
            Ok(img) => {
                if let Some(old) = m.image.replace(img) {
                    gfx::retire(old, cx);
                }
            }
            Err(e) => {
                self.close_markup(cx);
                self.say(format!("Couldn't open the screenshot: {e}"), true, cx);
            }
        }
        true
    }

    // ------------------------------------------------------------- looking

    /// The wheel turned over the picture.
    pub fn zoom_picture(&mut self, ev: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let Some(m) = self.markup.as_mut().filter(|m| m.live.is_none()) else { return };
        // Windows makes three lines out of a notch, unless it's told otherwise.
        let notches = match ev.delta {
            ScrollDelta::Lines(by) => by.y / 3.0,
            ScrollDelta::Pixels(by) => f32::from(by.y) / 60.0,
        };
        m.view.zoom_by(NOTCH.powf(notches.clamp(-3.0, 3.0)), ev.position);
        cx.notify();
    }

    pub fn show_whole(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.markup.as_mut() {
            m.view.zoom = 1.0;
            cx.notify();
        }
    }

    /// Take hold of the picture to move it, if there's more than fits.
    pub fn grab_picture(&mut self, at: Point<Pixels>, button: MouseButton, cx: &mut Context<Self>) {
        if let Some(m) = self.markup.as_mut().filter(|m| m.view.zoom > 1.0 && m.live.is_none()) {
            m.view.grab = Some((at, button));
            cx.notify();
        }
    }

    /// The pointer went here with these buttons down. Whether it's moving the
    /// picture.
    pub fn move_picture(&mut self, to: Point<Pixels>, held: Option<MouseButton>, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.markup.as_mut().map(|m| &mut m.view) else { return false };
        let Some((from, button)) = view.grab else { return false };
        if held == Some(button) {
            view.move_by(to - from);
            view.grab = Some((to, button));
        } else {
            view.grab = None;
        }
        cx.notify();
        true
    }

    // ------------------------------------------------------------- drawing

    /// The pointer went down on the picture.
    pub fn press_picture(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let brush = self.brush;
        // A click next to words that were typed only ends that.
        let typed = self.commit_words(cx);
        let Some(m) = self.markup.as_mut().filter(|m| m.busy.is_none()) else { return };
        m.asking = false;
        let pointer = at;
        let at = m.spot(at);
        let (color, size) = (COLORS[brush.color], m.thick(brush));
        let kind = match brush.tool {
            Tool::Move => {
                self.grab_picture(pointer, MouseButton::Left, cx);
                return cx.notify();
            }
            Tool::Text => {
                if !typed {
                    let old = m.words_at(at);
                    self.type_words(at, old, window, cx);
                }
                cx.notify();
                return;
            }
            Tool::Pen => Kind::Pen(vec![at]),
            Tool::Arrow => Kind::Arrow(at, at),
            Tool::Box => Kind::Box(at, at),
        };
        m.live = Some(Mark { kind, color, size });
        cx.notify();
    }

    /// It moved with the button down.
    pub fn drag_mark(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(m) = self.markup.as_mut() else { return };
        let (at, grain) = (m.spot(at), m.grain());
        match m.live.as_mut().map(|l| &mut l.kind) {
            Some(Kind::Pen(dots)) => {
                // Closer ones only make the line shaky.
                if dots.last().is_none_or(|d| (d.0 - at.0).hypot(d.1 - at.1) >= 1.5 * grain) {
                    dots.push(at);
                }
            }
            Some(Kind::Arrow(_, to) | Kind::Box(_, to)) => *to = at,
            _ => return,
        }
        cx.notify();
    }

    pub fn drop_mark(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.markup.as_mut() else { return };
        if let Some(mark) = m.live.take() {
            m.add(mark);
            cx.notify();
        }
    }

    // --------------------------------------------------------------- words

    /// Start typing at this spot, or change the words that are there.
    fn type_words(&mut self, at: Spot, old: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.focus.clone();
        let field = cx.new(|cx| TextField::bare(back, cx));
        let Some(m) = self.markup.as_mut() else { return };
        let mut place = at;
        if let Some(mark) = old.and_then(|i| m.marks.get(i)).cloned()
            && let Kind::Text(at, text) = &mark.kind
        {
            place = *at;
            field.update(cx, |f, cx| f.set_text(text, cx));
            self.brush.color = COLORS.iter().position(|c| *c == mark.color).unwrap_or(0);
            let of = |size| m.thick(Brush { size, ..self.brush });
            self.brush.size = (0..LETTERS.len()).find(|&i| of(i) == mark.size).unwrap_or(self.brush.size);
        }
        window.focus(&field.read(cx).focus);
        let listen = [
            cx.observe(&field, |_, _, cx| cx.notify()),
            cx.subscribe_in(&field, window, |this, _, _: &Submit, window, cx| {
                this.commit_words(cx);
                window.focus(&this.focus);
            }),
            // Esc leaves words that were there as they were.
            cx.subscribe(&field, |this, _, _: &Cancel, cx| {
                if let Some(m) = this.markup.as_mut() {
                    m.typing = None;
                }
                cx.notify();
            }),
        ];
        m.typing = Some(Typing { field, at: place, old, _listen: listen });
    }

    /// The words are done. False if nothing was typed.
    pub fn commit_words(&mut self, cx: &mut Context<Self>) -> bool {
        let brush = self.brush;
        let Some(m) = self.markup.as_mut() else { return false };
        let Some(mark) = m.typed(brush, cx) else { return false };
        let old = m.typing.take().and_then(|t| t.old);
        cx.notify();
        let shows = mark.shows();
        let Some(i) = old else {
            m.add(mark);
            return shows;
        };
        if *m.marks[i] != mark {
            let mut marks = m.marks.clone();
            if shows {
                marks[i] = Arc::new(mark);
            } else {
                marks.remove(i);
            }
            m.change(marks);
        }
        true
    }

    /// Typing ends when something else gets the keyboard.
    pub fn watch_words(&mut self, window: &Window, cx: &mut Context<Self>) {
        let typing = self.markup.as_ref().and_then(|m| m.typing.as_ref());
        if typing.is_some_and(|t| !t.field.read(cx).focus.is_focused(window)) {
            self.commit_words(cx);
        }
    }

    /// The marks to show under the one that's being made.
    pub fn marks_below(&self) -> Vec<Arc<Mark>> {
        let Some(m) = self.markup.as_ref() else { return Vec::new() };
        let old = m.typing.as_ref().and_then(|t| t.old);
        m.marks.iter().enumerate().filter(|(i, _)| Some(*i) != old).map(|(_, m)| m.clone()).collect()
    }

    // --------------------------------------------------------------- tools

    pub fn pick_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        if tool != Tool::Text {
            self.commit_words(cx);
        }
        self.brush.tool = tool;
        cx.notify();
    }

    pub fn undo_mark(&mut self, cx: &mut Context<Self>) {
        self.commit_words(cx);
        let Some(m) = self.markup.as_mut().filter(|m| m.busy.is_none() && m.live.is_none()) else { return };
        if let Some(marks) = m.before.pop() {
            m.after.push(std::mem::replace(&mut m.marks, marks));
            m.asking &= !m.marks.is_empty();
            cx.notify();
        }
    }

    pub fn redo_mark(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.markup.as_mut().filter(|m| m.busy.is_none() && m.can_redo() && m.live.is_none()) else { return };
        if let Some(marks) = m.after.pop() {
            m.before.push(std::mem::replace(&mut m.marks, marks));
            cx.notify();
        }
    }

    /// Take back that they're leaving.
    pub fn keep_drawing(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.markup.as_mut() {
            m.asking = false;
            cx.notify();
        }
    }

    pub fn markup_key(&mut self, ev: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        let mods = &ev.keystroke.modifiers;
        match ev.keystroke.key.as_str() {
            "z" if mods.secondary() && mods.shift => self.redo_mark(cx),
            "y" if mods.secondary() => self.redo_mark(cx),
            "z" if mods.secondary() => self.undo_mark(cx),
            _ if mods.secondary() || mods.alt || ev.is_held => {}
            "escape" if self.markup.as_ref().is_some_and(|m| m.asking) => self.keep_drawing(cx),
            "escape" => {
                self.leave_editor(cx);
            }
            "v" => self.pick_tool(Tool::Move, cx),
            "p" => self.pick_tool(Tool::Pen, cx),
            "a" => self.pick_tool(Tool::Arrow, cx),
            "b" => self.pick_tool(Tool::Box, cx),
            "t" => self.pick_tool(Tool::Text, cx),
            _ => {}
        }
    }

    // -------------------------------------------------------------- saving

    pub fn save_markup(&mut self, kind: SaveKind, cx: &mut Context<Self>) {
        self.commit_words(cx);
        let Some(m) = self.markup.as_mut().filter(|m| m.busy.is_none() && !m.marks.is_empty()) else { return };
        (m.busy, m.asking, m.live) = (Some(kind), false, None);
        self.saving += 1;
        jobs::save_drawing(&self.tx, m.ver, kind, m.shot.path.clone(), m.marks.clone());
        cx.notify();
    }

    pub fn markup_saved(&mut self, ver: u64, kind: SaveKind, result: Result<PathBuf, String>, cx: &mut Context<Self>) {
        self.saving = self.saving.saturating_sub(1);
        match result {
            Ok(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.shots.pending = Some(path);
                self.scan_shots_again();
                if self.markup.as_ref().is_some_and(|m| m.ver == ver) {
                    self.close_markup(cx);
                }
                self.restart_to_update(cx);
                match kind {
                    SaveKind::Copy => self.say(format!("Saved as “{name}”"), false, cx),
                    _ => self.say_replaced("Screenshot", cx),
                }
            }
            // The drawing is still there, to try again.
            Err(e) => {
                if let Some(m) = self.markup.as_mut().filter(|m| m.ver == ver) {
                    m.busy = None;
                }
                self.say(e, true, cx);
            }
        }
    }
}
