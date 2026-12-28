//! The big picture above the clips. It is decoded, composed and dissolved on a
//! worker; the window only swaps finished textures.
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, sync_channel};
use std::time::{Duration, Instant, SystemTime};

use gpui::{Context, RenderImage, Window};

use crate::anim;
use crate::app::PirouetteApp;
use crate::backend::{self, Rgba};
use crate::dither;
use crate::gfx;
use crate::jobs::{self, Tx};
use crate::msg::Msg;
use crate::theme::{self, MAIN};

/// Logical height of the picture, and of the whole block with its text.
pub const ART_H: f32 = 300.0;
pub const HERO_H: f32 = 334.0;
const SOURCE_W: u32 = 960;
/// Finished dissolve frames the worker may be ahead of the screen. Each is a
/// few megabytes, so it doesn't make them all at once.
const AHEAD: usize = 2;

/// One finished picture: the pixels (to dissolve from later) and the texture.
pub struct HeroFrame {
    pub buf: Arc<Rgba>,
    pub img: Arc<RenderImage>,
}

/// The frames of a dissolve still to be shown, as the worker makes them.
pub struct Feed<T> {
    /// Kept from a dissolve that was cut short.
    held: VecDeque<T>,
    rx: Option<Receiver<T>>,
}

impl<T> Default for Feed<T> {
    fn default() -> Self {
        Self { held: VecDeque::new(), rx: None }
    }
}

impl<T> Feed<T> {
    fn new(rx: Receiver<T>) -> Self {
        Self { held: VecDeque::new(), rx: Some(rx) }
    }

    /// The next frame, if it's ready.
    fn next(&mut self) -> Option<T> {
        if let Some(frame) = self.held.pop_front() {
            return Some(frame);
        }
        match self.rx.as_ref()?.try_recv() {
            Ok(frame) => Some(frame),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.rx = None;
                None
            }
        }
    }

    /// Whether another frame may still come.
    fn more(&self) -> bool {
        !self.held.is_empty() || self.rx.is_some()
    }

    /// Keep the frames that are ready and hang up, which frees the worker for
    /// the next request. These play on until its first frame arrives.
    fn hang_up(&mut self) {
        if let Some(rx) = self.rx.take() {
            self.held.extend(rx.try_iter().take(AHEAD));
        }
    }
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
    feed: Feed<HeroFrame>,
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
    let rgba = backend::thumbnail(&s.path, &s.path, SOURCE_W).ok()?;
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
            // Frames are made as the window takes them. The message announcing
            // them follows the first, so the dissolve starts with it in hand.
            let steps = r.steps.max(1);
            let (frames, taken) = sync_channel(AHEAD);
            let mut announce = Some(Msg::Hero { ver: r.ver, missing: source.is_none(), steps, frames: taken });
            for k in 1..=steps {
                let buf = if r.steps == 0 { new.clone() } else { dither::hero_step(&from, &new, cell, k, steps) };
                let Some(img) = jobs::to_image(buf.clone()) else { continue };
                // Fails when the window has moved on to a newer request.
                if frames.send(HeroFrame { img, buf: Arc::new(buf) }).is_err() {
                    break;
                }
                if let Some(msg) = announce.take() {
                    let _ = tx.send(msg);
                }
            }
            if let Some(msg) = announce.take() {
                let _ = tx.send(msg);
            }
        });
        Self {
            tx: worker,
            cache_ver: 0,
            wanted: None,
            shown: None,
            missing: false,
            feed: Feed::default(),
            started: Instant::now(),
            dur: Duration::ZERO,
            steps: 0,
            taken: 0,
            next_dur: None,
        }
    }
}

impl PirouetteApp {
    /// Draw in the colour the settings ask for.
    pub fn use_accent(&mut self) {
        if theme::set_accent(theme::Accent::from_key(&self.config.accent)) {
            // The picture has the background's colour in it. Ask for it again.
            self.hero.wanted = None;
        }
    }

    fn request_hero(&mut self, steps: u32, scale: f32) {
        let Some((src, w, h)) = self.hero.wanted.clone() else { return };
        self.hero.cache_ver += 1;
        let from = self.hero.shown.as_ref().map(|f| f.buf.clone());
        // The worker may be waiting to hand over the old dissolve.
        self.hero.feed.hang_up();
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

    pub fn on_hero(&mut self, ver: u64, missing: bool, steps: u32, frames: Receiver<HeroFrame>) -> bool {
        if ver != self.hero.cache_ver {
            return false;
        }
        self.hero.missing = missing;
        self.hero.feed = Feed::new(frames);
        self.hero.steps = steps;
        self.hero.taken = 0;
        self.hero.started = Instant::now();
        true
    }

    /// Show the dissolve frame that is due, retiring the ones it replaces.
    fn advance_hero(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.hero.feed.more() {
            return;
        }
        let h = &mut self.hero;
        let t = if h.dur.is_zero() { 1.0 } else { h.started.elapsed().as_secs_f32() / h.dur.as_secs_f32() };
        let due = ((t * h.steps as f32) as u32 + 1).min(h.steps);
        while h.taken < due {
            let Some(next) = h.feed.next() else { break };
            h.taken += 1;
            if let Some(old) = h.shown.replace(next) {
                gfx::retire(old.img, cx);
            }
        }
        if h.taken >= h.steps {
            h.feed = Feed::default();
        }
        if h.feed.more() {
            window.request_animation_frame();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_reader_still_gets_every_frame() {
        let (tx, rx) = sync_channel(AHEAD);
        let worker = std::thread::spawn(move || (1..=12).try_for_each(|k| tx.send(k)));
        let mut feed = Feed::new(rx);
        let mut got = Vec::new();
        while feed.more() {
            got.extend(feed.next());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(got, (1..=12).collect::<Vec<_>>());
        assert!(worker.join().unwrap().is_ok());
    }

    #[test]
    fn hanging_up_frees_a_waiting_worker_and_keeps_what_was_ready() {
        let (tx, rx) = sync_channel(AHEAD);
        tx.send(1).unwrap();
        tx.send(2).unwrap();
        // Full, so the next send blocks until the window moves on.
        let worker = std::thread::spawn(move || (3..=12).try_for_each(|k| tx.send(k)));
        let mut feed = Feed::new(rx);
        feed.hang_up();
        assert!(worker.join().unwrap().is_err());
        assert_eq!((feed.next(), feed.next(), feed.next()), (Some(1), Some(2), None));
        assert!(!feed.more());
    }
}
