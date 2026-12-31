//! The screenshot editor: the picture with what's drawn on it, the tools under
//! it, and the footer.
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, ContentMask, Context, CursorStyle, Div, FillOptions, FontWeight, MouseButton, MouseDownEvent, Path, PathBuilder,
    PathStyle, Pixels, Point, Stateful, StrokeOptions, Window, canvas, div, fill, point, px, size,
};
use lyon::path::{LineCap, LineJoin};
use pirouette_core::shots::title;

use crate::app::{PirouetteApp, ThumbState};
use crate::gfx;
use crate::icons::Icon;
use crate::ink::{self, Kind, Mark, Seg, Shape};
use crate::markup::{COLORS, Tool};
use crate::msg::SaveKind;
use crate::theme::*;
use crate::view::{FOOT_H, TOP_H, foot};
use crate::view_side::Tip;
use crate::widgets::{Look, Tnum, action};

const PAD: f32 = 26.0;
/// The tools: a row, the space above and below it, and between two rows.
const ROW_H: f32 = 34.0;
const ABOVE: f32 = 14.0;
const BELOW: f32 = 16.0;
const ROW_GAP: f32 = 8.0;
/// All the tools in one row need this much.
const ONE_ROW: f32 = 518.0;
/// Small pictures are shown larger, but not more than this.
const MAX_ZOOM: f32 = 3.0;

const TOOLS: [(Tool, Icon, &str, &str); 5] = [
    (Tool::Move, Icon::Move, "tool-move", "Move around (V)"),
    (Tool::Pen, Icon::Pen, "tool-pen", "Pen (P)"),
    (Tool::Arrow, Icon::Arrow, "tool-arrow", "Arrow (A)"),
    (Tool::Box, Icon::Square, "tool-box", "Box (B)"),
    (Tool::Text, Icon::Letter, "tool-text", "Text (T)"),
];

type Piece = (u32, Path<Pixels>);

/// Marks as the window draws them, kept while they and the picture stay where
/// they are: making them is the slow part.
#[derive(Default)]
pub struct Painted {
    /// Left, top, and how large.
    place: [f32; 3],
    marks: Vec<(Arc<Mark>, Vec<Piece>)>,
}

impl Painted {
    fn paths(&mut self, marks: &[Arc<Mark>], origin: Point<Pixels>, zoom: f32) -> Vec<Piece> {
        let place = [origin.x.into(), origin.y.into(), zoom];
        let old = std::mem::take(&mut self.marks);
        let old = if self.place == place { old } else { Vec::new() };
        self.place = place;
        for mark in marks {
            let known = old.iter().find(|(m, _)| Arc::ptr_eq(m, mark)).map(|(_, p)| p.clone());
            self.marks.push((mark.clone(), known.unwrap_or_else(|| paths(mark, origin, zoom))));
        }
        self.marks.iter().flat_map(|(_, pieces)| pieces.clone()).collect()
    }
}

fn paths(mark: &Mark, origin: Point<Pixels>, zoom: f32) -> Vec<Piece> {
    let at = |(x, y): ink::Spot| point(origin.x + px(x * zoom), origin.y + px(y * zoom));
    let path = |shape: Shape| {
        let style = match shape.width {
            Some(w) => PathStyle::Stroke(
                StrokeOptions::default().with_line_width(w * zoom).with_line_cap(LineCap::Round).with_line_join(LineJoin::Round),
            ),
            None => PathStyle::Fill(FillOptions::non_zero()),
        };
        let mut b = PathBuilder::default().with_style(style);
        for seg in shape.segs {
            match seg {
                Seg::Move(p) => b.move_to(at(p)),
                Seg::Line(p) => b.line_to(at(p)),
                Seg::Quad(a, p) => b.curve_to(at(p), at(a)),
                Seg::Cubic(a1, a2, p) => b.cubic_bezier_to(at(p), at(a1), at(a2)),
                Seg::Close => b.close(),
            }
        }
        Some((shape.color, b.build().ok()?))
    };
    mark.shapes().into_iter().filter_map(path).collect()
}

/// A few buttons that belong together.
fn group() -> Div {
    div().flex_none().h(px(ROW_H)).p(px(3.)).rounded(px(8.)).bg(c(FIELD)).border_1().border_color(c(EDGE)).flex().items_center()
}

fn cell(id: impl Into<gpui::ElementId>, w: f32, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .w(px(w))
        .h_full()
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .map(|d| if on { d.bg(c(BTN_HOVER)) } else { d.hover(|s| s.bg(ca(0xffffff, 0x0d))) })
}

impl PirouetteApp {
    pub fn render_markup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.watch_words(window, cx);
        let one_row = self.main_w - 2.0 * PAD >= ONE_ROW;
        let tools_h = ABOVE + ROW_H + BELOW + if one_row { 0.0 } else { ROW_GAP + ROW_H };
        let room = (self.main_w - 2.0 * PAD, (self.view_h - TOP_H - tools_h - FOOT_H).max(60.0));
        let Some(m) = self.markup.as_mut() else { return div().into_any_element() };
        let (w, h) = m.size();
        let fit = (room.0 / w).min(room.1 / h).min(MAX_ZOOM);
        let whole = ((w * fit).max(1.0), (h * fit).max(1.0));
        m.view.whole = whole;
        let (zoom, corner, area) = (m.view.zoom, m.view.corner(room), m.view.room.clone());
        let scale = window.scale_factor();
        self.fit_picture((whole.0 * scale, whole.1 * scale));

        let picture = self.render_picture(corner, fit * zoom, cx);
        let grab = |this: &mut Self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>| {
            // Words that are being typed keep the keyboard.
            window.prevent_default();
            this.grab_picture(ev.position, ev.button, cx);
        };
        let picture = div()
            .id("room")
            .relative()
            .flex_none()
            .h(px(room.1))
            .overflow_hidden()
            .child(canvas(move |b, _, _| area.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .child(picture)
            .on_scroll_wheel(cx.listener(|this, ev, _, cx| this.zoom_picture(ev, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(grab))
            .on_mouse_down(MouseButton::Middle, cx.listener(grab));
        let closer = (zoom > 1.0).then(|| {
            let fit = div()
                .id("mk-fit")
                .occlude()
                .cursor_pointer()
                .h(px(26.))
                .px(px(10.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(c(BTN2))
                .hover(|s| s.bg(c(BTN2_HOVER)))
                .active(|s| s.bg(c(BTN2_PRESS)))
                .text_size(px(12.))
                .child(div().text_color(c(SOFT)).tnum().child(format!("{}%", (zoom * 100.0).round())))
                .child("Fit")
                .tooltip(|_, cx| cx.new(|_| Tip::note("Show all of it. Drag to move around, or with the right button while you draw")).into())
                .on_click(cx.listener(|this, _, _, cx| this.show_whole(cx)));
            div().absolute().top_0().left_0().right_0().h(px(TOP_H)).flex().items_center().justify_center().child(fit)
        });
        let tools = self.render_tools(one_row, cx);
        let back = div()
            .id("mk-close")
            .occlude()
            .cursor_pointer()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .h(px(28.))
            .ml(px(-7.))
            .pl(px(7.))
            .pr(px(9.))
            .rounded(px(6.))
            .text_color(c(SOFT))
            .hover(|s| s.bg(ca(0xffffff, 0x0b)))
            .child(gfx::icon(Icon::Back, SOFT))
            .child("Screenshots")
            .on_click(cx.listener(|this, _, _, cx| {
                this.leave_editor(cx);
            }));
        div()
            .id("markup")
            .size_full()
            .flex()
            .flex_col()
            .px(px(PAD))
            .relative()
            .child(div().flex_none().h(px(TOP_H)).flex().items_center().child(back))
            .child(picture)
            .child(tools)
            .children(closer)
            .into_any_element()
    }

    /// The picture, from this corner of its room, and `zoom` times its own size.
    fn render_picture(&mut self, (x, y): (f32, f32), zoom: f32, cx: &mut Context<Self>) -> AnyElement {
        let below = self.marks_below();
        let brush = self.brush;
        let Some(m) = self.markup.as_ref() else { return div().into_any_element() };
        let (w, h) = m.view.size();
        let cursor = match brush.tool {
            // Windows has no open or closed hand.
            _ if m.view.grab.is_some() => CursorStyle::PointingHand,
            Tool::Move if m.view.zoom > 1.0 => CursorStyle::PointingHand,
            Tool::Move => CursorStyle::Arrow,
            Tool::Text => CursorStyle::IBeam,
            _ => CursorStyle::Crosshair,
        };
        // The small one from the page is there at once.
        let small = || match self.thumbs.get(&m.shot.path).map(|t| &t.state) {
            Some(ThumbState::Ready(img)) => Some(img.clone()),
            _ => None,
        };
        let image = m.image.clone().or_else(small);
        let typed = m.typed(brush, cx);
        let words = typed.as_ref().and_then(|t| t.words());
        let top = m.live.clone().or_else(|| typed.clone());
        // The selected words and the caret, from where the text starts.
        let marks = m.typing.as_ref().zip(typed.as_ref()).map(|(t, mark)| {
            let f = t.field.read(cx);
            let sel = f.selected();
            let to = |i: usize| ink::text_width(&f.text[..i], mark.size) * zoom;
            (to(sel.start), to(sel.end), to(f.cursor()))
        });
        let (place, painted) = (m.place.clone(), m.painted.clone());
        let ink = canvas(
            move |b, _, _| place.set(b),
            move |b, _, window, _| {
                window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                    for (color, path) in painted.borrow_mut().paths(&below, b.origin, zoom) {
                        window.paint_path(path, gpui::rgb(color));
                    }
                    let box_of = |from: f32, to: f32| {
                        words.map(|[left, top, _, bottom]| {
                            let at = |x: f32, y: f32| point(b.origin.x + px(left * zoom + x), b.origin.y + px(y * zoom));
                            Bounds::from_corners(at(from, top), at(to, bottom))
                        })
                    };
                    if let Some(sel) = marks.filter(|m| m.0 != m.1).and_then(|m| box_of(m.0, m.1)) {
                        window.paint_quad(fill(sel, gpui::rgba(0x0a84_ff66)));
                    }
                    if let Some(mark) = &top {
                        for (color, path) in paths(mark, b.origin, zoom) {
                            window.paint_path(path, gpui::rgb(color));
                        }
                    }
                    // White with a dark edge, to be seen on anything.
                    if let Some(caret) = marks.and_then(|m| box_of(m.2, m.2)) {
                        let caret = |out: f32| {
                            let grow = size(px(2.0 + 2.0 * out), caret.size.height + px(2.0 * out));
                            Bounds::new(point(caret.origin.x - px(out), caret.origin.y - px(out)), grow)
                        };
                        window.paint_quad(fill(caret(1.0), gpui::rgba(0x0000_0099)));
                        window.paint_quad(fill(caret(0.0), gpui::rgb(0xffffff)));
                    }
                });
            },
        );
        // Takes the keys, and a click puts the caret there.
        let field = m.typing.as_ref().zip(words).map(|(t, [left, top, right, bottom])| {
            div()
                .absolute()
                .left(px(left * zoom))
                .top(px(top * zoom))
                .w(px(((right - left) * zoom).max(8.0)))
                .h(px((bottom - top) * zoom))
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.click_words(ev, zoom, cx);
                    }),
                )
                .child(t.field.clone())
        });
        div()
            .id("picture")
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .bg(c(FIELD))
            .cursor(cursor)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    // The words that are typed next need the keyboard.
                    window.prevent_default();
                    window.focus(&this.focus);
                    this.press_picture(ev.position, window, cx);
                }),
            )
            .children(image.map(|i| gfx::picture(i, 0.).absolute().top_0().left_0().size_full()))
            .child(ink.absolute().top_0().left_0().size_full())
            .children(field)
            .into_any_element()
    }

    fn click_words(&mut self, ev: &MouseDownEvent, zoom: f32, cx: &mut Context<Self>) {
        let Some(m) = self.markup.as_ref() else { return };
        let (Some(t), Some(mark)) = (&m.typing, m.typed(self.brush, cx)) else { return };
        let Kind::Text(at, text) = &mark.kind else { return };
        let x = f32::from(ev.position.x - m.place.get().origin.x) / zoom - at.0;
        // The letter whose left edge is the nearest.
        let edges = text.char_indices().map(|(i, _)| i).chain([text.len()]);
        let away = |i: usize| (ink::text_width(&text[..i], mark.size) - x).abs();
        let near = edges.min_by(|a, b| away(*a).total_cmp(&away(*b))).unwrap_or(0);
        t.field.clone().update(cx, |f, cx| f.move_to(near, ev.modifiers.shift, cx));
    }

    fn render_tools(&mut self, one_row: bool, cx: &mut Context<Self>) -> Div {
        let brush = self.brush;
        let Some(m) = self.markup.as_ref() else { return div() };
        let (can_undo, can_redo) = (m.can_undo(), m.can_redo());
        let mut tools = group();
        for (tool, icon, id, tip) in TOOLS {
            let on = brush.tool == tool;
            tools = tools.child(
                cell(id, 32., on)
                    .child(gfx::icon(icon, if on { TEXT } else { SOFT }))
                    .tooltip(move |_, cx| cx.new(|_| Tip::note(tip)).into())
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_tool(tool, cx))),
            );
        }
        let mut colors = group();
        for (i, color) in COLORS.into_iter().enumerate() {
            let on = brush.color == i;
            // As they are, whatever colour the window has.
            let dot = div().size(px(16.)).rounded(px(8.)).bg(gpui::rgb(color)).border_1().border_color(gpui::rgba(0xffff_ff38));
            let ring = div().size(px(22.)).rounded(px(11.)).border(px(1.5)).flex().items_center().justify_center();
            let ring = ring.border_color(if on { c(TEXT) } else { ca(0, 0) });
            colors = colors.child(cell(("color", i), 26., false).child(ring.child(dot)).on_click(cx.listener(move |this, _, _, cx| {
                this.brush.color = i;
                cx.notify();
            })));
        }
        let mut sizes = group();
        for (i, (dot, tip)) in [(4., "Thin"), (7., "Medium"), (11., "Thick")].into_iter().enumerate() {
            let on = brush.size == i;
            let dot = div().size(px(dot)).rounded(px(dot / 2.)).bg(c(if on { TEXT } else { SOFT }));
            sizes = sizes.child(
                cell(("size", i), 28., on)
                    .child(dot)
                    .tooltip(move |_, cx| cx.new(|_| Tip::note(tip)).into())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.brush.size = i;
                        cx.notify();
                    })),
            );
        }
        let step = |id: &'static str, icon: Icon, tip: &'static str, can: bool| {
            cell(id, 30., false)
                .when(!can, |d| d.opacity(0.35).cursor_default())
                .child(gfx::icon(icon, TEXT))
                .tooltip(move |_, cx| cx.new(|_| Tip::note(tip)).into())
        };
        let steps = group()
            .child(step("mk-undo", Icon::Undo, "Undo (Ctrl Z)", can_undo).on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus);
                this.undo_mark(cx);
            })))
            .child(step("mk-redo", Icon::Redo, "Redo (Ctrl Y)", can_redo).on_click(cx.listener(|this, _, _, cx| this.redo_mark(cx))));
        let row = || div().flex().justify_center().gap(px(10.));
        div()
            .flex_none()
            .pt(px(ABOVE))
            .flex()
            .flex_col()
            .gap(px(ROW_GAP))
            // Words that are being typed keep the keyboard: another colour or
            // size is for them too.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .map(|d| match one_row {
                true => d.child(row().child(tools).child(colors).child(sizes).child(steps)),
                false => d.child(row().child(tools).child(colors)).child(row().child(sizes).child(steps)),
            })
    }

    /// The screenshot's name and Cancel / Save as copy / Save, or the question
    /// whether to lose what's drawn.
    pub fn render_markup_footer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let go = self.go_value("mk-save", window);
        let marked = self.is_marked(cx);
        let Some(m) = self.markup.as_ref() else { return foot() };
        if m.asking {
            let what = if self.narrow { "Not saved yet" } else { "Your drawing isn't saved yet" };
            let away = action("mk-away", "Throw it away", None, Look::Quiet, true, true).text_color(c(DANGER));
            return foot()
                .child(div().flex_1().min_w_0().truncate().text_color(c(TEXT)).font_weight(FontWeight::MEDIUM).child(what))
                .child(away.on_click(cx.listener(|this, _, _, cx| this.close_markup(cx))))
                .child(
                    action("mk-keep", "Keep drawing", None, Look::Mid, true, true)
                        .on_click(cx.listener(|this, _, _, cx| this.keep_drawing(cx))),
                );
        }
        let busy = m.busy;
        let can = busy.is_none() && marked;
        let label = |kind: SaveKind, idle: &'static str| if busy == Some(kind) { "Saving…" } else { idle };
        let cancel = action("mk-cancel", "Cancel", None, Look::Quiet, busy.is_none(), true);
        let mut copy = action("mk-copy", label(SaveKind::Copy, "Save as copy"), None, Look::Mid, can, true);
        let mut save = action("mk-save", label(SaveKind::Replace, "Save"), None, Look::Go(go), can, true);
        if can {
            copy = copy.on_click(cx.listener(|this, _, _, cx| this.save_markup(SaveKind::Copy, cx)));
            save = save
                .on_hover(cx.listener(|this, over: &bool, _, cx| this.set_go_hover("mk-save", *over, cx)))
                .on_click(cx.listener(|this, _, _, cx| this.save_markup(SaveKind::Replace, cx)));
        }
        foot()
            .child(self.foot_name(title(&m.shot.file_name), cx))
            .child(cancel.when(busy.is_none(), |d| d.on_click(cx.listener(|this, _, _, cx| this.close_markup(cx)))))
            .child(copy)
            .child(save)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Tab;
    use crate::backend;
    use crate::view_side::SIDE_W;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    const PNG: &str = "cs2 2026-12-22 10-00-00 (area).png";
    const JPG: &str = "apex 2026-12-21 10-00-00.jpg";
    const PAPER: [u8; 3] = [30, 60, 90];

    /// The Screenshots page, with a PNG and a JPG.
    fn open<'a>(name: &str, cx: &'a mut TestAppContext) -> (Entity<PirouetteApp>, &'a mut VisualTestContext, PathBuf) {
        backend::use_demo();
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("pirouette-markup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [PNG, JPG] {
            image::RgbImage::from_pixel(960, 540, image::Rgb(PAPER)).save(dir.join(name)).unwrap();
        }
        let (app, cx) = cx.add_window_view(|window, cx| PirouetteApp::new(window, cx));
        let folder = dir.clone();
        app.update(cx, |app, cx| {
            app.config.shot_folder = folder.clone();
            app.config.save_folder = folder.join("clips");
            app.scan_again();
            app.show_side(Tab::Shots, cx);
        });
        until(&app, cx, |app| app.shots.found.len() == 2);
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

    fn edit(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, path: &std::path::Path) {
        app.update(cx, |app, cx| app.open_markup(path, cx));
        until(app, cx, |app| app.markup.as_ref().is_some_and(|m| m.image.is_some()));
    }

    /// A place on the picture, as parts of its width and height.
    fn on(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, x: f32, y: f32) -> Point<Pixels> {
        let b = cx.update(|_, cx| app.read(cx).markup.as_ref().unwrap().place.get());
        point(b.origin.x + b.size.width * x, b.origin.y + b.size.height * y)
    }

    fn drag(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, from: (f32, f32), to: (f32, f32)) {
        let (a, b) = (on(app, cx, from.0, from.1), on(app, cx, to.0, to.1));
        cx.simulate_mouse_down(a, MouseButton::Left, Modifiers::default());
        for i in 1..=8 {
            cx.simulate_mouse_move(a + (b - a) * (i as f32 / 8.0), MouseButton::Left, Modifiers::default());
        }
        cx.simulate_mouse_up(b, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
    }

    fn click(app: &Entity<PirouetteApp>, cx: &mut VisualTestContext, x: f32, y: f32) {
        let at = on(app, cx, x, y);
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    /// In the footer, this far from its right end.
    fn click_foot(cx: &mut VisualTestContext, from_right: f32) {
        let size = cx.update(|window, _| window.viewport_size());
        cx.simulate_click(point(size.width - px(from_right), size.height - px(FOOT_H / 2.0)), Modifiers::default());
        cx.run_until_parked();
    }

    fn kinds(app: &PirouetteApp) -> Vec<Kind> {
        app.markup.as_ref().unwrap().marks.iter().map(|m| m.kind.clone()).collect()
    }

    fn words(app: &PirouetteApp) -> Vec<String> {
        let text = |k| if let Kind::Text(_, t) = k { t } else { "-".into() };
        kinds(app).into_iter().map(text).collect()
    }

    fn pixel(path: &std::path::Path, x: f32, y: f32) -> [u8; 3] {
        let img = image::open(path).unwrap().into_rgb8();
        img.get_pixel((x * img.width() as f32) as u32, (y * img.height() as f32) as u32).0
    }

    fn red([r, g, b]: [u8; 3]) -> bool {
        r > 230 && g < 90 && b < 90
    }

    #[gpui::test]
    fn a_double_click_opens_it_and_a_copy_has_the_drawing(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("copy", cx);
        let card = point(px(SIDE_W + PAD + 60.), px(crate::view_shots::HEAD_H + 40.));
        cx.simulate_click(card, Modifiers::default());
        assert!(cx.update(|_, cx| app.read(cx).markup.is_none()));
        cx.simulate_event(MouseDownEvent { button: MouseButton::Left, position: card, click_count: 2, ..Default::default() });
        cx.simulate_event(gpui::MouseUpEvent { button: MouseButton::Left, position: card, click_count: 2, ..Default::default() });
        until(&app, cx, |app| app.markup.as_ref().is_some_and(|m| m.image.is_some()));
        // Nothing is drawn yet, so there's nothing to save.
        click_foot(cx, 60.);
        assert!(cx.update(|_, cx| app.read(cx).markup.as_ref().unwrap().busy.is_none()));

        // Nor does a drag draw, before there's something to draw with.
        drag(&app, cx, (0.2, 0.3), (0.8, 0.3));
        assert_eq!(cx.update(|_, cx| kinds(app.read(cx)).len()), 0);
        let before = std::fs::read(dir.join(PNG)).unwrap();
        cx.simulate_keystrokes("p");
        drag(&app, cx, (0.2, 0.5), (0.8, 0.5));
        assert_eq!(cx.update(|_, cx| kinds(app.read(cx)).len()), 1);
        click_foot(cx, 140.);
        until(&app, cx, |app| app.markup.is_none() && app.shots.found.len() == 3);
        let copy = dir.join("cs2 2026-12-22 10-00-00 (area) (edited).png");
        until(&app, cx, |app| app.shots.selected == Some(copy.clone()));
        assert!(red(pixel(&copy, 0.5, 0.5)) && red(pixel(&copy, 0.21, 0.5)));
        assert_eq!((pixel(&copy, 0.5, 0.6), pixel(&copy, 0.9, 0.5)), (PAPER, PAPER));
        assert_eq!(std::fs::read(dir.join(PNG)).unwrap(), before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn saving_keeps_the_old_one_in_the_bin(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("save", cx);
        edit(&app, cx, &dir.join(JPG));
        cx.simulate_keystrokes("b");
        drag(&app, cx, (0.7, 0.8), (0.3, 0.2));
        click_foot(cx, 60.);
        until(&app, cx, |app| app.markup.is_none() && app.bin.clips().len() == 1);
        let path = dir.join(JPG);
        assert!(std::fs::read(&path).unwrap().starts_with(&[0xff, 0xd8]), "it's still a JPG");
        assert!(red(pixel(&path, 0.3, 0.5)) && red(pixel(&path, 0.5, 0.8)) && !red(pixel(&path, 0.5, 0.5)));
        assert_eq!(cx.update(|_, cx| app.read(cx).shots.found.len()), 2);
        // The one it was made from comes back next to it.
        let old = cx.update(|_, cx| app.read(cx).bin.clips()[0].clip.path.clone());
        app.update(cx, |app, cx| app.restore_path(&old, cx));
        until(&app, cx, |app| app.shots.found.len() == 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn marks_are_undone_and_words_are_changed(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("undo", cx);
        edit(&app, cx, &dir.join(PNG));
        let modifier = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        let (undo, redo) = (format!("{modifier}-z"), format!("{modifier}-shift-z"));
        let now = |cx: &mut VisualTestContext| cx.update(|_, cx| words(app.read(cx)));
        cx.simulate_keystrokes("a");
        drag(&app, cx, (0.2, 0.2), (0.4, 0.4));
        // Not even as long as it's wide: that was only a click.
        drag(&app, cx, (0.6, 0.6), (0.601, 0.6));
        assert_eq!(now(cx).len(), 1);
        cx.simulate_keystrokes("t");
        click(&app, cx, 0.5, 0.7);
        // These are letters now, not the keys of the tools.
        cx.simulate_input("bat");
        assert_eq!(cx.update(|_, cx| app.read(cx).brush.tool), Tool::Text);
        cx.simulate_keystrokes("enter");
        assert_eq!(now(cx), ["-", "bat"]);
        cx.simulate_keystrokes(&undo);
        assert_eq!(now(cx), ["-"]);
        cx.simulate_keystrokes(&undo);
        cx.simulate_keystrokes(&undo);
        assert_eq!(now(cx).len(), 0);
        cx.simulate_keystrokes(&redo);
        cx.simulate_keystrokes(&redo);
        assert_eq!(now(cx), ["-", "bat"]);

        // A click on the words opens them again, one inside moves the caret,
        // and one next to them is the end of it.
        click(&app, cx, 0.505, 0.7);
        click(&app, cx, 0.501, 0.7);
        cx.simulate_input("a ");
        assert_eq!(now(cx), ["-", "bat"]);
        click(&app, cx, 0.1, 0.9);
        assert_eq!(now(cx), ["-", "a bat"]);
        assert!(cx.update(|_, cx| app.read(cx).markup.as_ref().unwrap().typing.is_none()));
        // Esc leaves them alone; emptied, they're gone.
        click(&app, cx, 0.505, 0.7);
        cx.simulate_input("xx");
        cx.simulate_keystrokes("escape");
        assert_eq!(now(cx), ["-", "a bat"]);
        click(&app, cx, 0.505, 0.7);
        cx.simulate_keystrokes(&format!("{modifier}-a backspace enter"));
        assert_eq!(now(cx), ["-"]);
        cx.simulate_keystrokes(&undo);
        assert_eq!(now(cx), ["-", "a bat"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn a_drawing_is_not_lost_by_leaving(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("leave", cx);
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let app = app.read(cx);
                (app.markup.as_ref().map(|m| m.asking), app.tab == Tab::Shots)
            })
        };
        // Without one, Esc just goes back.
        edit(&app, cx, &dir.join(PNG));
        cx.simulate_keystrokes("escape");
        assert_eq!(state(cx), (None, true));
        edit(&app, cx, &dir.join(PNG));
        cx.simulate_keystrokes("p");
        drag(&app, cx, (0.2, 0.2), (0.4, 0.4));
        cx.simulate_keystrokes("escape");
        assert_eq!(state(cx), (Some(true), true));
        cx.simulate_keystrokes("escape");
        assert_eq!(state(cx), (Some(false), true));
        app.update(cx, |app, cx| app.show_settings(cx));
        assert_eq!(state(cx), (Some(true), true));
        app.update(cx, |app, cx| app.show_side(Tab::Clips, cx));
        app.update(cx, |app, cx| app.search.update(cx, |s, cx| s.set_text("cs2", cx)));
        cx.run_until_parked();
        assert_eq!(state(cx), (Some(true), true));
        // Keep drawing, then Cancel, which doesn't ask.
        click_foot(cx, 60.);
        assert_eq!(state(cx), (Some(false), true));
        click_foot(cx, 230.);
        assert_eq!(state(cx), (None, true));
        assert_eq!(cx.update(|_, cx| app.read(cx).shots.visible.len()), 1, "what was typed meanwhile");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn wheel_at(cx: &mut VisualTestContext, at: Point<Pixels>, notches: f32) {
        let delta = gpui::ScrollDelta::Lines(point(0., 3. * notches));
        cx.simulate_event(gpui::ScrollWheelEvent { position: at, delta, ..Default::default() });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_wheel_looks_closer(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("zoom", cx);
        edit(&app, cx, &dir.join(PNG));
        let place = |cx: &mut VisualTestContext| cx.update(|_, cx| app.read(cx).markup.as_ref().unwrap().place.get());
        let near = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() < 0.6;
        let whole = place(cx);
        // All of it is the least there is.
        wheel_at(cx, whole.center(), -3.0);
        assert_eq!(place(cx), whole);
        // What's under the pointer stays there.
        let at = on(&app, cx, 0.8, 0.25);
        wheel_at(cx, at, 1.0);
        wheel_at(cx, at, 2.0);
        let closer = place(cx);
        assert!(near(closer.size.width, whole.size.width * 1.25_f32.powi(3)), "{closer:?}");
        let under = on(&app, cx, 0.8, 0.25);
        assert!(near(under.x, at.x) && near(under.y, at.y), "{under:?} for {at:?}");
        // A drag moves it, from the start and with nothing else picked first.
        let c = whole.center();
        cx.simulate_mouse_down(c, MouseButton::Left, Modifiers::default());
        for by in [point(px(-12.), px(8.)), point(px(-24.), px(16.))] {
            cx.simulate_mouse_move(c + by, MouseButton::Left, Modifiers::default());
        }
        cx.simulate_mouse_up(c + point(px(-24.), px(16.)), MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let dragged = place(cx);
        assert!(near(dragged.origin.x, closer.origin.x - px(24.)) && near(dragged.origin.y, closer.origin.y + px(16.)), "{dragged:?}");
        // Let go of, it stays there.
        cx.simulate_mouse_move(c, None, Modifiers::default());
        assert_eq!(place(cx), dragged);
        assert!(cx.update(|_, cx| kinds(app.read(cx)).is_empty()));
        let closer = dragged;
        // A box drawn here is where it's seen, also in the file.
        cx.simulate_keystrokes("b");
        drag(&app, cx, (0.7, 0.2), (0.85, 0.4));
        let Kind::Box(a, b) = cx.update(|_, cx| kinds(app.read(cx))[0].clone()) else { panic!() };
        assert!((a.0 - 672.).abs() < 2. && (a.1 - 108.).abs() < 2. && (b.0 - 816.).abs() < 2. && (b.1 - 216.).abs() < 2., "{a:?} {b:?}");

        // The right button moves it with any tool, up to its edges, and draws nothing.
        let pull = |cx: &mut VisualTestContext, by: Point<Pixels>| {
            let from = whole.center();
            cx.simulate_mouse_down(from, MouseButton::Right, Modifiers::default());
            cx.simulate_mouse_move(from + by, MouseButton::Right, Modifiers::default());
            cx.simulate_mouse_up(from + by, MouseButton::Right, Modifiers::default());
            cx.simulate_mouse_move(from, None, Modifiers::default());
            cx.run_until_parked();
        };
        pull(cx, point(px(30.), px(-20.)));
        let moved = place(cx);
        assert!(near(moved.origin.x, closer.origin.x + px(30.)) && near(moved.origin.y, closer.origin.y - px(20.)), "{moved:?}");
        pull(cx, point(px(9000.), px(9000.)));
        let room = cx.update(|_, cx| app.read(cx).markup.as_ref().unwrap().view.room.get());
        assert!(near(place(cx).origin.x, room.origin.x) && near(place(cx).origin.y, room.origin.y));
        assert_eq!(cx.update(|_, cx| kinds(app.read(cx)).len()), 1);
        // There's an end to it, and the button at the top shows all again.
        for _ in 0..20 {
            wheel_at(cx, whole.center(), 3.0);
        }
        assert_eq!(cx.update(|_, cx| app.read(cx).markup.as_ref().unwrap().view.zoom), 8.0);
        cx.simulate_click(point(room.center().x, px(TOP_H / 2.0)), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(place(cx), whole);
        // The next one starts with moving again.
        assert_eq!(cx.update(|_, cx| app.read(cx).brush.tool), Tool::Box);
        // Back in the page, and saved.
        click_foot(cx, 140.);
        until(&app, cx, |app| app.markup.is_none() && app.shots.found.len() == 3);
        let copy = dir.join("cs2 2026-12-22 10-00-00 (area) (edited).png");
        assert!(red(pixel(&copy, 0.7, 0.3)) && !red(pixel(&copy, 0.78, 0.3)) && red(pixel(&copy, 0.85, 0.3)));
        edit(&app, cx, &dir.join(PNG));
        assert_eq!(cx.update(|_, cx| app.read(cx).brush.tool), Tool::Move);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[gpui::test]
    fn everything_fits_in_any_window(cx: &mut TestAppContext) {
        let (app, cx, dir) = open("fit", cx);
        image::RgbImage::new(40, 700).save(dir.join("tall 2026-12-20 10-00-00.png")).unwrap();
        image::RgbImage::new(30, 12).save(dir.join("tiny 2026-12-20 10-00-00.png")).unwrap();
        app.update(cx, |app, _| app.scan_again());
        until(&app, cx, |app| app.shots.found.len() == 4);
        for name in [PNG, "tall 2026-12-20 10-00-00.png", "tiny 2026-12-20 10-00-00.png"] {
            edit(&app, cx, &dir.join(name));
            for (w, h) in [(1120., 760.), (520., 520.), (2560., 1400.)] {
                cx.simulate_resize(size(px(w), px(h)));
                cx.run_until_parked();
                let (b, shape) = cx.update(|_, cx| {
                    let m = app.read(cx).markup.as_ref().unwrap();
                    (m.place.get(), m.size())
                });
                let (right, bottom) = (f32::from(b.right()), f32::from(b.bottom()));
                assert!(right <= w - PAD + 0.5 && bottom <= h - FOOT_H - ROW_H - ABOVE - BELOW + 0.5, "{name} {w}x{h}: {b:?}");
                let (is, was) = (b.size.width / b.size.height, shape.0 / shape.1);
                assert!((is / was - 1.0).abs() < 0.04, "{name}: {is} for {was}");
            }
            app.update(cx, |app, cx| app.close_markup(cx));
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
