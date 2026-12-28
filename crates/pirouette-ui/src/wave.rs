//! The picture of a lane's sound. One texture per lane, made again only when
//! it would look different.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Corners, IntoElement, RenderImage, Styled, canvas, px};

use crate::{dither, gfx, jobs};

#[derive(Default)]
struct State {
    peaks: Option<Arc<Vec<f32>>>,
    /// What it was made for: size, cell, percent, on.
    made: Option<((u32, u32), u32, u32, bool)>,
    image: Option<Arc<RenderImage>>,
}

#[derive(Clone, Default)]
pub struct Wave(Rc<RefCell<State>>);

impl Wave {
    /// 0 to 1 for equal parts of the clip.
    pub fn set(&self, peaks: Arc<Vec<f32>>) {
        let mut s = self.0.borrow_mut();
        s.peaks = Some(peaks);
        s.made = None;
    }

    /// Hand over the texture, to be freed.
    pub fn take(&self) -> Option<Arc<RenderImage>> {
        self.0.borrow_mut().image.take()
    }

    pub fn paint(&self, percent: u32, on: bool) -> impl IntoElement + use<> {
        let wave = self.clone();
        canvas(
            |_, _, _| {},
            move |b, _, window, cx| {
                let scale = window.scale_factor();
                let (w, h) = (gfx::dev(b.size.width, scale), gfx::dev(b.size.height, scale));
                let cell = ((2.0 * scale).round() as u32).max(1);
                if w == 0 || h == 0 {
                    return;
                }
                let mut s = wave.0.borrow_mut();
                let wanted = ((w, h), cell, if on { percent } else { 100 }, on);
                if s.made != Some(wanted) {
                    let peaks = s.peaks.as_deref().map_or(&[][..], |p| p);
                    let image = jobs::to_image(dither::wave(w, h, cell, peaks, wanted.2 as f32 / 100.0, on));
                    s.made = Some(wanted);
                    if let Some(old) = std::mem::replace(&mut s.image, image) {
                        gfx::retire(old, cx);
                    }
                }
                if let Some(image) = s.image.clone() {
                    gfx::paint_exact(window, b.origin, w, h, Corners::all(px(0.)), image);
                }
            },
        )
        .size_full()
    }
}
