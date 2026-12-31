//! Text fields: the sidebar's search box and one in the settings. GPUI has
//! none, so this is a single-line one built after the crate's
//! `examples/input.rs`, IME included.
use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, GlobalElementId, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ShapedLine, SharedString, Style, TextRun, UTF16Selection,
    UnderlineStyle, Window, canvas, div, fill, point, px, relative, size,
};

use crate::gfx;
use crate::icons::Icon;
use crate::theme::*;

pub struct TextField {
    pub text: String,
    pub focus: FocusHandle,
    /// Where Esc sends the focus.
    back: FocusHandle,
    placeholder: &'static str,
    icon: Option<Icon>,
    /// Icon-only sidebar: the text is not drawn.
    pub narrow: bool,
    sel: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    selecting: bool,
    line: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    scroll: Pixels,
    /// Only takes the keys. What it says is shown by someone else.
    bare: bool,
}

/// Enter was pressed.
pub struct Submit;

impl EventEmitter<Submit> for TextField {}

/// Esc was pressed.
pub struct Cancel;

impl EventEmitter<Cancel> for TextField {}

impl TextField {
    pub fn new(placeholder: &'static str, icon: Option<Icon>, back: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            text: String::new(),
            focus: cx.focus_handle(),
            back,
            placeholder,
            icon,
            narrow: false,
            sel: 0..0,
            reversed: false,
            marked: None,
            selecting: false,
            line: None,
            bounds: None,
            scroll: px(0.),
            bare: false,
        }
    }

    pub fn bare(back: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self { bare: true, ..Self::new("", None, back, cx) }
    }

    pub fn selected(&self) -> Range<usize> {
        self.sel.clone()
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text = text.into();
        self.sel = self.text.len()..self.text.len();
        self.reversed = false;
        self.marked = None;
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.sel = 0..self.text.len();
        self.reversed = false;
        cx.notify();
    }

    pub fn cursor(&self) -> usize {
        if self.reversed { self.sel.start } else { self.sel.end }
    }

    fn prev(&self, at: usize) -> usize {
        self.text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self, at: usize) -> usize {
        self.text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
    }

    pub fn move_to(&mut self, at: usize, extend: bool, cx: &mut Context<Self>) {
        if extend {
            let anchor = if self.reversed { self.sel.end } else { self.sel.start };
            self.reversed = at < anchor;
            self.sel = at.min(anchor)..at.max(anchor);
        } else {
            self.sel = at..at;
            self.reversed = false;
        }
        cx.notify();
    }

    fn replace(&mut self, range: Range<usize>, new: &str, cx: &mut Context<Self>) {
        self.text.replace_range(range.clone(), new);
        let end = range.start + new.len();
        self.sel = end..end;
        self.reversed = false;
        self.marked = None;
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        let at = self.cursor();
        match k {
            "escape" => {
                self.set_text("", cx);
                window.focus(&self.back);
                cx.emit(Cancel);
            }
            "backspace" | "delete" => {
                let range = if !self.sel.is_empty() {
                    self.sel.clone()
                } else if k == "backspace" {
                    self.prev(at)..at
                } else {
                    at..self.next(at)
                };
                self.replace(range, "", cx);
            }
            "left" if !m.shift && !self.sel.is_empty() => self.move_to(self.sel.start, false, cx),
            "right" if !m.shift && !self.sel.is_empty() => self.move_to(self.sel.end, false, cx),
            "left" => self.move_to(self.prev(at), m.shift, cx),
            "right" => self.move_to(self.next(at), m.shift, cx),
            "home" | "up" => self.move_to(0, m.shift, cx),
            "end" | "down" => self.move_to(self.text.len(), m.shift, cx),
            "a" if m.secondary() => self.select_all(cx),
            "c" | "x" if m.secondary() => {
                if !self.sel.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.text[self.sel.clone()].to_string()));
                    if k == "x" {
                        self.replace(self.sel.clone(), "", cx);
                    }
                }
            }
            "v" if m.secondary() => {
                if let Some(t) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    self.replace(self.sel.clone(), &t.replace(['\r', '\n'], " "), cx);
                }
            }
            "enter" => cx.emit(Submit),
            _ => return, // typed characters arrive through the input handler
        }
        cx.stop_propagation();
    }

    fn index_at(&self, pos: Point<Pixels>) -> usize {
        match (&self.bounds, &self.line) {
            (Some(b), Some(line)) if !self.text.is_empty() => {
                line.closest_index_for_x(pos.x - b.left() + self.scroll).min(self.text.len())
            }
            _ => 0,
        }
    }

    fn utf8_offset(&self, offset: usize) -> usize {
        let mut units = 0;
        for (i, ch) in self.text.char_indices() {
            if units >= offset {
                return i;
            }
            units += ch.len_utf16();
        }
        self.text.len()
    }

    fn utf16_offset(&self, offset: usize) -> usize {
        self.text[..offset].chars().map(char::len_utf16).sum()
    }

    fn range_utf8(&self, r: &Range<usize>) -> Range<usize> {
        self.utf8_offset(r.start)..self.utf8_offset(r.end)
    }

    fn range_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.utf16_offset(r.start)..self.utf16_offset(r.end)
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.range_utf8(&range);
        actual.replace(self.range_utf16(&r));
        Some(self.text[r].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_utf16(&self.sel), reversed: self.reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, new: &str, _: &mut Window, cx: &mut Context<Self>) {
        let r = range.map(|r| self.range_utf8(&r)).or(self.marked.clone()).unwrap_or(self.sel.clone());
        self.replace(r, new, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        new_sel: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = range.map(|r| self.range_utf8(&r)).or(self.marked.clone()).unwrap_or(self.sel.clone());
        let start = r.start;
        self.replace(r, new, cx);
        if !new.is_empty() {
            self.marked = Some(start..start + new.len());
        }
        if let Some(s) = new_sel {
            // Offsets are UTF-16 units within the new text.
            let within = |units: usize| {
                let mut seen = 0;
                for (i, ch) in new.char_indices() {
                    if seen >= units {
                        return i;
                    }
                    seen += ch.len_utf16();
                }
                new.len()
            };
            self.sel = start + within(s.start)..start + within(s.end);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.bare {
            return Some(bounds);
        }
        let line = self.line.as_ref()?;
        let r = self.range_utf8(&range);
        Some(Bounds::from_corners(
            point(bounds.left() + line.x_for_index(r.start) - self.scroll, bounds.top()),
            point(bounds.left() + line.x_for_index(r.end) - self.scroll, bounds.bottom()),
        ))
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.utf16_offset(self.index_at(p)))
    }
}

/// The line of text, its caret and selection.
struct Line {
    field: Entity<TextField>,
}

impl IntoElement for Line {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Line {
    type RequestLayoutState = ();
    type PrepaintState = (Option<ShapedLine>, Pixels);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let f = self.field.read(cx);
        if f.narrow {
            return (None, px(0.));
        }
        let style = window.text_style();
        let (text, color): (SharedString, _) = if f.text.is_empty() {
            (f.placeholder.into(), c(DIM).into())
        } else {
            (f.text.clone().into(), style.color)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match f.marked.as_ref().filter(|_| !f.text.is_empty()) {
            Some(m) => vec![
                TextRun { len: m.start, ..run.clone() },
                TextRun {
                    len: m.end - m.start,
                    underline: Some(UnderlineStyle { color: Some(run.color), thickness: px(1.), wavy: false }),
                    ..run.clone()
                },
                TextRun { len: text.len() - m.end, ..run },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect(),
            None => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(text, font_size, &runs, None);
        // Keep the caret in view.
        let caret = if f.text.is_empty() { px(0.) } else { line.x_for_index(f.cursor()) };
        let room = (bounds.size.width - px(2.)).max(px(0.));
        let mut scroll = f.scroll.min((line.width - room).max(px(0.)));
        scroll = scroll.min(caret).max(caret - room).max(px(0.));
        (Some(line), scroll)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.field.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.field.clone()), cx);
        let (Some(line), scroll) = (prepaint.0.take(), prepaint.1) else { return };
        let (sel, cursor, empty) = {
            let f = self.field.read(cx);
            (f.sel.clone(), f.cursor(), f.text.is_empty())
        };
        let origin = point(bounds.left() - scroll, bounds.top());
        let focused = focus.is_focused(window);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if !sel.is_empty() && !empty {
                window.paint_quad(fill(
                    Bounds::from_corners(
                        point(origin.x + line.x_for_index(sel.start), bounds.top()),
                        point(origin.x + line.x_for_index(sel.end), bounds.bottom()),
                    ),
                    ca(RED, 0x55),
                ));
            }
            let _ = line.paint(origin, window.line_height(), window, cx);
            if focused && sel.is_empty() {
                let x = if empty { px(0.) } else { line.x_for_index(cursor) };
                window.paint_quad(fill(
                    Bounds::new(point(origin.x + x, bounds.top() + px(1.)), size(px(1.5), bounds.size.height - px(2.))),
                    c(RED),
                ));
            }
        });
        self.field.update(cx, |f, _| {
            f.line = Some(line);
            f.bounds = Some(bounds);
            f.scroll = scroll;
        });
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.bare {
            let (field, focus) = (cx.entity(), self.focus.clone());
            let keys = canvas(|_, _, _| {}, move |b, _, window, cx| window.handle_input(&focus, ElementInputHandler::new(b, field), cx));
            let bare = div().id("field").size_full().track_focus(&self.focus).on_key_down(cx.listener(Self::on_key));
            return bare.child(keys.size_full());
        }
        let focused = self.focus.is_focused(window);
        div()
            .id("field")
            .relative()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(34.))
            .px(px(if self.narrow { 12. } else { 10. }))
            .rounded(px(7.))
            .bg(c(FIELD))
            .cursor(CursorStyle::IBeam)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.selecting = true;
                    let at = this.index_at(ev.position);
                    this.move_to(at, ev.modifiers.shift, cx);
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.selecting = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.selecting = false))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.selecting && ev.pressed_button == Some(MouseButton::Left) {
                    let at = this.index_at(ev.position);
                    this.move_to(at, true, cx);
                }
            }))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(c(if focused { TILE_EDGE } else { EDGE })),
            )
            .children(self.icon.map(|i| gfx::icon(i, DIM)))
            .child(div().flex_1().min_w_0().child(Line { field: cx.entity() }))
    }
}
