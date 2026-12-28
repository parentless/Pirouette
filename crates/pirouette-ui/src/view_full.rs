//! The editor's clip on the whole screen, with controls that go away while
//! the pointer rests.
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, CursorStyle, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Window, canvas, div, linear_color_stop, linear_gradient, px, relative,
};

use crate::app::PirouetteApp;
use crate::fmt;
use crate::gfx;
use crate::icons::Icon;
use crate::player::PREVIEW_W;
use crate::theme::*;
use crate::timeline::{self, Grab};
use crate::widgets::Tnum;

/// Without full quality, pictures aren't made wider than this, whatever the
/// screen: 60 larger ones a second are too much for some PCs.
const MAX_W: u32 = 2560;
/// The controls stay this long after the pointer last moved.
const REST: Duration = Duration::from_secs(2);

pub struct Full {
    /// The pointer moved a moment ago.
    awake: bool,
    moved: Instant,
    pointer: Option<Point<Pixels>>,
    /// Something is waiting to put the controls away.
    waiting: bool,
    /// Where the bar is on screen.
    pub bar: Rc<Cell<Bounds<Pixels>>>,
}

/// A button over the picture.
fn button(id: &'static str, icon: Icon) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(34.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|s| s.bg(ca(0xffffff, 0x24)))
        .active(|s| s.bg(ca(0xffffff, 0x14)))
        .child(gfx::icon(icon, 0xffffff))
}

impl PirouetteApp {
    pub fn toggle_full(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editor.as_ref().is_some_and(|e| e.ready()) {
            return;
        }
        let screen = window.display(cx).map_or(window.viewport_size().width, |d| d.bounds().size.width);
        let width = (f32::from(screen) * window.scale_factor()) as u32;
        self.set_full(self.full.is_none().then_some(width), cx);
        window.toggle_fullscreen();
    }

    /// Show the clip alone, on a screen this wide, or go back to the editor.
    pub fn set_full(&mut self, screen: Option<u32>, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        e.release();
        match screen {
            Some(w) if e.best => e.set_picture_width(w),
            Some(w) => e.set_picture_width(w.clamp(PREVIEW_W, MAX_W)),
            // Or as wide as the editor shows it, which that sees to.
            None if !e.best => e.set_picture_width(PREVIEW_W),
            None => {}
        }
        self.full = screen.map(|_| Full {
            awake: true,
            moved: Instant::now(),
            pointer: None,
            waiting: false,
            bar: Rc::default(),
        });
        self.stir(None, cx);
        cx.notify();
    }

    /// The clip was closed from elsewhere: give the window its frame back.
    pub fn drop_full(&mut self, window: &mut Window) {
        if self.editor.is_none() && self.full.take().is_some() {
            window.toggle_fullscreen();
        }
    }

    /// The pointer moved: show the controls, and put them away after a while.
    pub fn stir(&mut self, to: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let Some(f) = self.full.as_mut() else { return };
        // Windows also reports a pointer that didn't move.
        if to.is_some() && f.pointer == to {
            return;
        }
        f.pointer = to;
        f.moved = Instant::now();
        if !f.awake {
            f.awake = true;
            cx.notify();
        }
        if f.waiting {
            return;
        }
        f.waiting = true;
        cx.spawn(async move |this, cx| {
            let mut wait = REST;
            loop {
                cx.background_executor().timer(wait).await;
                let left = this.update(cx, |app, cx| {
                    let f = app.full.as_mut()?;
                    let left = REST.saturating_sub(f.moved.elapsed());
                    if left.is_zero() {
                        (f.awake, f.waiting) = (false, false);
                        cx.notify();
                        return None;
                    }
                    Some(left)
                });
                match left {
                    Ok(Some(left)) => wait = left,
                    _ => break,
                }
            }
        })
        .detach();
    }

    /// The bar covers what the trim keeps.
    pub fn full_seek(&mut self, x: Pixels) {
        let (Some(f), Some(e)) = (&self.full, self.editor.as_mut()) else { return };
        let b = f.bar.get();
        let frac = (f32::from(x - b.origin.x) / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0);
        e.drag = Some((Grab::Playhead, 0.0));
        e.seek(e.start + frac as f64 * e.len());
    }

    pub fn render_full(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (f, e) = (self.full.as_ref()?, self.editor.as_ref()?);
        let controls = f.awake || !e.playing;
        let at = timeline::time_to_frac(e.playhead - e.start, e.len());
        let mut screen = div()
            .id("full")
            .relative()
            .size_full()
            .bg(c(0x000000))
            .cursor(if controls { CursorStyle::Arrow } else { CursorStyle::None })
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| this.click_picture(ev, window, cx)));
        if let Some(frame) = e.frame.clone() {
            screen = screen.child(gfx::picture(frame, 0.).absolute().top_0().left_0().size_full());
        }
        if !controls {
            return Some(screen.into_any_element());
        }
        let place = f.bar.clone();
        let line = || div().absolute().left_0().top(px(8.)).h(px(4.)).rounded(px(2.));
        let bar = div()
            .id("full-bar")
            .flex_1()
            .min_w_0()
            .h(px(20.))
            .relative()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.full_seek(ev.position.x);
                    cx.notify();
                }),
            )
            .child(canvas(move |b, _, _| place.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .child(line().w_full().bg(ca(0xffffff, 0x48)))
            .child(line().w(relative(at)).bg(c(RED)))
            .child(div().absolute().top(px(4.)).left(relative(at)).ml(px(-6.)).size(px(12.)).rounded(px(4.)).bg(c(0xffffff)));
        let row = div()
            .id("full-controls")
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            // Keeps clicks from the picture, and with that from the window's
            // own handlers.
            .occlude()
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.on_move(ev, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.on_up(cx)))
            .cursor(CursorStyle::Arrow)
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(20.))
            .pt(px(48.))
            .pb(px(16.))
            .bg(linear_gradient(180., linear_color_stop(ca(0, 0), 0.), linear_color_stop(ca(0, 0xc8), 1.)))
            .child(
                button("full-play", if e.playing { Icon::Pause } else { Icon::Play })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_editor_play(cx))),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(4.))
                    .tnum()
                    .text_color(c(SOFT))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(0xffffff))
                            .child(fmt::time_tenths((e.playhead - e.start).max(0.0))),
                    )
                    .child(format!("/ {}", fmt::time_tenths(e.len()))),
            )
            .child(bar)
            .child(button("full-exit", Icon::Unfull).on_click(cx.listener(|this, _, window, cx| this.toggle_full(window, cx))));
        Some(screen.child(row).into_any_element())
    }
}
