//! GPUI side of the textures: a small cache of generated ones, the retire
//! queue that frees images safely, and painting at exact device pixels.
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    App, Bounds, Corners, Global, ObjectFit, Pixels, Point, RenderImage, Window, canvas, point, prelude::*, px, size,
};

use crate::backend::Rgba;
use crate::dither;
use crate::icons::{self, Icon};
use crate::jobs;
use crate::theme::{self, Accent, GO, GO2, GO3, SEL, SEL2, SEL3};

/// Everything that decides a generated texture's pixels, besides its size.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    /// Selected row, `step` 0..=[`PILL_STEPS`] of the dots spreading out.
    Pill(u8),
    /// Red button, `step` 0..[`GO_STEPS`] of the hover push.
    Go(u8),
    Switch,
    Segment,
    Track,
    CutLeft,
    CutRight,
    CutFlat,
    Tile,
    Icon(Icon, u32),
    Logo,
}

pub const PILL_STEPS: u8 = 10;
pub const GO_STEPS: u8 = 24;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    kind: Kind,
    w: u32,
    h: u32,
    cell: u32,
    accent: Accent,
}

fn generate(k: Key) -> Rgba {
    let Key { kind, w, h, cell, .. } = k;
    match kind {
        Kind::Pill(step) => {
            let t = step as f32 / PILL_STEPS as f32;
            dither::edge(w, h, cell, SEL, SEL2, SEL3, 0.12 + 0.33 * t, 0.6)
        }
        Kind::Go(step) => {
            let v = step as f32 / (GO_STEPS - 1) as f32;
            // Ends just past where the last dot goes, so the whole hover is visible.
            dither::edge(w, h, cell, GO, GO2, GO3, 0.68 + 0.38 * v, 0.5)
        }
        Kind::Switch => dither::edge(w, h, cell, 0xc23a48, GO2, GO2, 0.25, 0.9),
        Kind::Segment => dither::edge(w, h, cell, SEL, SEL2, SEL2, 0.5, 0.8),
        Kind::Track => dither::track(w, h, cell),
        Kind::CutLeft => dither::cut_fade(w, h, cell, true),
        Kind::CutRight => dither::cut_fade(w, h, cell, false),
        Kind::CutFlat => dither::cut_flat(w, h, cell),
        Kind::Tile => dither::tile(w, cell),
        Kind::Icon(i, color) => icons::icon(i, w, color),
        Kind::Logo => icons::logo(w, h),
    }
}

const CACHE_MAX: usize = 96;

#[derive(Default)]
struct Gfx {
    cache: HashMap<Key, (Arc<RenderImage>, u64)>,
    /// Render counter, for least-recently-used.
    frame: u64,
    /// Retired since the last render, and the render before that.
    retired: Vec<Arc<RenderImage>>,
    waiting: Vec<Arc<RenderImage>>,
}

impl Global for Gfx {}

/// Free an image two renders from now. Dropping it right away would crash on
/// Windows if the frame on screen still referenced it.
pub fn retire(img: Arc<RenderImage>, cx: &mut App) {
    cx.default_global::<Gfx>().retired.push(img);
}

/// Call first thing in every render: frees what is old enough, and asks for
/// more renders while something is still waiting (not while a clip is
/// `playing`: that renders again soon enough by itself).
pub fn begin_frame(playing: bool, window: &mut Window, cx: &mut App) {
    let g = cx.default_global::<Gfx>();
    g.frame += 1;
    let free = std::mem::take(&mut g.waiting);
    g.waiting = std::mem::take(&mut g.retired);
    let pending = !g.waiting.is_empty();
    for img in free {
        cx.drop_image(img, Some(window));
    }
    if pending && !playing {
        window.request_animation_frame();
    }
}

fn texture(key: Key, cx: &mut App) -> Option<Arc<RenderImage>> {
    let g = cx.default_global::<Gfx>();
    let frame = g.frame;
    if let Some((img, used)) = g.cache.get_mut(&key) {
        *used = frame;
        return Some(img.clone());
    }
    let img = jobs::to_image(generate(key))?;
    g.cache.insert(key, (img.clone(), frame));
    while g.cache.len() > CACHE_MAX {
        // Never evict what this frame is using.
        let old = g.cache.iter().filter(|(_, v)| v.1 < frame).min_by_key(|(_, v)| v.1).map(|(k, _)| *k);
        let Some(old) = old else { break };
        if let Some((img, _)) = g.cache.remove(&old) {
            g.retired.push(img);
        }
    }
    Some(img)
}

/// Logical length in device pixels, rounded up.
pub fn dev(v: Pixels, scale: f32) -> u32 {
    (f32::from(v) * scale - 0.01).ceil().max(0.0) as u32
}

/// `p` moved onto the device pixel grid.
pub fn snap(p: Point<Pixels>, scale: f32) -> Point<Pixels> {
    let s = |v: Pixels| px(((f32::from(v) * scale).round() + 0.02) / scale);
    point(s(p.x), s(p.y))
}

/// Paint `img` one texel per device pixel. (GPUI floors the origin and ceils
/// the size, hence the small nudges.)
pub fn paint_exact(
    window: &mut Window,
    origin: Point<Pixels>,
    w: u32,
    h: u32,
    radii: Corners<Pixels>,
    img: Arc<RenderImage>,
) {
    let scale = window.scale_factor();
    let bounds = Bounds::new(snap(origin, scale), size(px((w as f32 - 0.25) / scale), px((h as f32 - 0.25) / scale)));
    let _ = window.paint_image(bounds, radii, img, 0, false);
}

/// A frame of a clip, as large as fits. One that was made for this very place
/// goes there pixel by pixel, so it's as sharp as it can be.
pub fn picture(img: Arc<RenderImage>, radius: f32) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let scale = window.scale_factor();
            let (size, radii) = (img.size(0), Corners::all(px(radius)));
            let (w, h) = (size.width.0 as u32, size.height.0 as u32);
            let near = |have: u32, room: Pixels| have.abs_diff((f32::from(room) * scale).round() as u32) <= 1;
            if near(w, b.size.width) && near(h, b.size.height) {
                paint_exact(window, b.origin, w, h, radii, img);
            } else {
                let _ = window.paint_image(ObjectFit::Contain.get_bounds(b, size), radii, img, 0, false);
            }
        },
    )
}

/// Paint a generated texture of `w` x `h` device pixels at `origin`.
pub fn paint(
    window: &mut Window,
    cx: &mut App,
    kind: Kind,
    origin: Point<Pixels>,
    (w, h): (u32, u32),
    radius: f32,
) {
    if w == 0 || h == 0 {
        return;
    }
    let cell = dither::cell_px(window.scale_factor());
    // Icons and the logo don't depend on the dither cell.
    let cell = if matches!(kind, Kind::Icon(..) | Kind::Logo) { 0 } else { cell };
    if let Some(img) = texture(Key { kind, w, h, cell, accent: theme::accent() }, cx) {
        paint_exact(window, origin, w, h, Corners::all(px(radius)), img);
    }
}

/// An element filled with a dither texture. Size it like any element.
pub fn fill(kind: Kind, radius: f32) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| {},
        move |b, _, window, cx| {
            let scale = window.scale_factor();
            paint(window, cx, kind, b.origin, (dev(b.size.width, scale), dev(b.size.height, scale)), radius);
        },
    )
}

/// A 15 x 15 pixel icon tinted `color`.
pub fn icon(i: Icon, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, cx| {
            let s = (icons::GRID as f32 * window.scale_factor()).round() as u32;
            paint(window, cx, Kind::Icon(i, color), b.origin, (s, s), 0.0);
        },
    )
    .flex_none()
    .size(px(icons::GRID as f32))
}

/// The in-window logo mark.
pub fn logo() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |b, _, window, cx| {
            let s = window.scale_factor();
            let dims = ((icons::LOGO_W as f32 * s).round() as u32, (icons::LOGO_H as f32 * s).round() as u32);
            paint(window, cx, Kind::Logo, b.origin, dims, 0.0);
        },
    )
    .flex_none()
    .w(px(icons::LOGO_W as f32))
    .h(px(icons::LOGO_H as f32))
}
