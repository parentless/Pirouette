//! The big picture above the clips. It is decoded, composed and dissolved on a
//! worker; the window only swaps finished textures.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime};

use gpui::{Context, RenderImage, Window};

use crate::anim;
use crate::app::PirouetteApp;
use crate::backend::{self, Rgba};
use crate::dither;
use crate::gfx;
use crate::jobs::{self, Tx};
use crate::msg::Msg;
use crate::theme::MAIN;

/// Logical height of the picture, and of the whole block with its text.
pub const ART_H: f32 = 300.0;
pub const HERO_H: f32 = 334.0;
const SOURCE_W: u32 = 960;

/// One finished picture: the pixels (to dissolve from later) and the texture.
pub struct HeroFrame {
    pub buf: Arc<Rgba>,
    pub img: Arc<RenderImage>,
}

#[derive(Clone, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub modified: SystemTime,
    pub size: u64,
}

pub struct HeroReq {
    ver: u64,
    src: Source,
    w: u32,
    h: u32,
    scale: f32,
    /// What is on screen now; `None` dissolves from the background colour.
    from: Option<Arc<Rgba>>,
    /// Dissolve frames, or 0 to swap straight to the new picture.
    steps: u32,
}

pub struct HeroState {
    tx: Sender<HeroReq>,
    cache_ver: u64,
    wanted: Option<(Source, u32, u32)>,
    pub shown: Option<HeroFrame>,
    /// The picture on screen is the "no picture" panel.
    pub missing: bool,
    queue: std::collections::VecDeque<HeroFrame>,
    started: Instant,
    dur: Duration,
    steps: u32,
    taken: u32,
    /// Set by keyboard moves and search: dissolve faster than for a click.
    pub next_dur: Option<Duration>,
}

fn load(dir: &std::path::Path, s: &Source) -> Option<Rgba> {
    let file = dir.join(format!("{}-hero.png", crate::library::thumb_key(&s.path, s.modified, s.size)));
    if let Ok(bytes) = std::fs::read(&file)
        && let Ok(img) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
    {
        let rgba = img.to_rgba8();
        let (width, height) = rgba.dimensions();
        return Some(Rgba { width, height, pixels: rgba.into_raw() });
    }
    let rgba = backend::thumbnail(&s.path, SOURCE_W).ok()?;
    let _ = image::save_buffer(&file, &rgba.pixels, rgba.width, rgba.height, image::ColorType::Rgba8);
    Some(rgba)
}

impl HeroState {
    pub fn start(tx: Tx, cache_dir: PathBuf) -> Self {
        let mut held: Option<(Source, Option<Rgba>)> = None;
        let worker = jobs::latest_worker(move |r: HeroReq| {
            if held.as_ref().is_none_or(|(s, _)| *s != r.src) {
                held = Some((r.src.clone(), load(&cache_dir, &r.src)));
            }
            let Some((_, source)) = held.as_ref() else { return };
            let new = dither::hero_compose(source.as_ref(), r.w, r.h, r.scale);
            let cell = dither::cell_px(r.scale);
            let from = r.from.filter(|f| f.width == r.w && f.height == r.h);
            let from = from.unwrap_or_else(|| Arc::new(dither::solid(r.w, r.h, MAIN)));
            let bufs: Vec<Rgba> = if r.steps == 0 {
                vec![new]
            } else {
                (1..=r.steps).map(|k| dither::hero_step(&from, &new, cell, k, r.steps)).collect()
            };
            let frames = bufs
                .into_iter()
                .filter_map(|b| Some(HeroFrame { img: jobs::to_image(b.clone())?, buf: Arc::new(b) }))
                .collect();
            let _ = tx.send(Msg::Hero { ver: r.ver, missing: source.is_none(), frames });
        });
        Self {
            tx: worker,
            cache_ver: 0,
            wanted: None,
            shown: None,
            missing: false,
            queue: Default::default(),
            started: Instant::now(),
            dur: Duration::ZERO,
            steps: 0,
            taken: 0,
            next_dur: None,
        }
    }
}

impl PirouetteApp {
    fn request_hero(&mut self, steps: u32, scale: f32) {
        let Some((src, w, h)) = self.hero.wanted.clone() else { return };
        self.hero.cache_ver += 1;
        let from = self.hero.shown.as_ref().map(|f| f.buf.clone());
        let _ = self.hero.tx.send(HeroReq { ver: self.hero.cache_ver, src, w, h, scale, from, steps });
    }

    /// Called while rendering the hero: ask for the right picture and move the
    /// dissolve on.
    pub fn sync_hero(&mut self, src: Source, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let (w, h) = (gfx::dev(gpui::px(self.main_w), scale), gfx::dev(gpui::px(ART_H), scale));
        let want = Some((src, w, h));
        if self.hero.wanted != want {
            let resized_only = self.hero.wanted.as_ref().map(|x| &x.0) == want.as_ref().map(|x| &x.0);
            self.hero.wanted = want.clone();
            if resized_only {
                // Recompose once the window has settled, without a dissolve.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(120)).await;
                    let _ = this.update(cx, |app, _| {
                        if app.hero.wanted == want {
                            app.hero.dur = Duration::ZERO;
                            app.request_hero(0, scale);
                        }
                    });
                })
                .detach();
            } else {
                let first = self.hero.shown.is_none();
                let ms = self.hero.next_dur.take();
                self.hero.dur = if first { Duration::from_millis(700) } else { ms.unwrap_or(Duration::from_millis(340)) };
                let steps = if anim::reduced_motion() {
                    0
                } else if first {
                    12
                } else {
                    8
                };
                self.request_hero(steps, scale);
            }
        }
        self.advance_hero(window, cx);
    }

    pub fn on_hero(&mut self, ver: u64, missing: bool, frames: Vec<HeroFrame>) -> bool {
        if ver != self.hero.cache_ver {
            return false;
        }
        self.hero.missing = missing;
        self.hero.queue = frames.into();
        self.hero.steps = self.hero.queue.len() as u32;
        self.hero.taken = 0;
        self.hero.started = Instant::now();
        true
    }

    /// Show the dissolve frame that is due, retiring the ones it replaces.
    fn advance_hero(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hero.queue.is_empty() {
            return;
        }
        let h = &mut self.hero;
        let t = if h.dur.is_zero() { 1.0 } else { h.started.elapsed().as_secs_f32() / h.dur.as_secs_f32() };
        let due = ((t * h.steps as f32) as u32 + 1).min(h.steps);
        while h.taken < due {
            let Some(next) = h.queue.pop_front() else { break };
            h.taken += 1;
            if let Some(old) = h.shown.replace(next) {
                gfx::retire(old.img, cx);
            }
        }
        if !self.hero.queue.is_empty() {
            window.request_animation_frame();
        }
    }
}
