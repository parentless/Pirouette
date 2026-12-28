//! The editor's preview: a thread that decodes, a little ahead of what's on
//! screen while playing, and the queue it shares with the window. The window
//! takes the frame that's due at each monitor refresh. The sound follows along.
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use gpui::RenderImage;
use pirouette_media::Playback;

use crate::backend::{self, Bgra, PreviewHandle};
use crate::jobs::{self, Tx, toast};
use crate::msg::Msg;
use crate::playclock::{self, Gate, PlayClock};
use crate::trace;

/// Width of the pictures while the clip is shown in the window.
pub const PREVIEW_W: u32 = 720;

/// Pictures decoded ahead, about 1 MB each: rides out a hitch of 1/8 s.
const AHEAD: usize = 8;
/// The same at full quality, where they're larger and there may be more of them
/// a second: this many bytes, within these limits.
const AHEAD_BYTES: usize = 128 << 20;
const AHEAD_BEST: (usize, usize) = (4, 24);
/// At full quality, a hitch or two within this many seconds are no reason to
/// show fewer frames from then on.
const SLIPS_ALLOWED: u32 = 2;
const SLIPS_WITHIN: f64 = 10.0;
/// Start the clock once this many are ready.
const HEAD_START: usize = 3;

#[derive(Clone, Copy, Debug)]
enum Cmd {
    /// Show the frame at a time, and stop.
    Seek(f64),
    Play(f64),
}

#[derive(Default)]
struct State {
    cmd: Option<Cmd>,
    /// Counts commands, so a frame decoded for an older one isn't queued.
    run: u64,
    frames: VecDeque<(f64, Arc<RenderImage>)>,
    /// Nothing more will be queued for this run.
    ended: bool,
    /// How wide to make the pictures, if not `PREVIEW_W`.
    width: Option<u32>,
    /// Decoding can't keep up: make fewer pictures.
    coarse: bool,
    /// Times that happened lately, and since when that's counted.
    slips: u32,
    slips_from: f64,
    /// The monitor's time between refreshes, 0 until it's known.
    refresh: f64,
    /// The window or the thread is done with this.
    closed: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Player {
    shared: Arc<Shared>,
    clock: Option<PlayClock>,
    /// When the clock started.
    since: f64,
    /// Every frame, as large as it's shown, instead of a light preview.
    best: bool,
    pub sound: Option<Playback>,
}

/// What a refresh brings.
pub enum Tick {
    /// Keep the current picture.
    Same,
    Show(f64, Arc<RenderImage>),
    /// Everything has been shown.
    Ended,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.wake.notify_one();
    }
}

impl Player {
    pub fn open(tx: &Tx, ver: u64, path: PathBuf, best: bool) -> Self {
        let shared = Arc::new(Shared::default());
        let theirs = shared.clone();
        jobs::spawn(tx, "preview", move |tx| run(tx, ver, &path, best, &theirs));
        Self { shared, clock: None, since: 0.0, best, sound: None }
    }

    /// Quiet, until the next `play`.
    pub fn hush(&mut self) {
        self.clock = None;
        if let Some(sound) = &self.sound {
            sound.follow(None);
        }
    }

    fn send(&mut self, cmd: Cmd) {
        self.hush();
        let mut s = self.shared.lock();
        s.cmd = Some(cmd);
        s.run += 1;
        s.frames.clear();
        s.ended = false;
        s.slips = 0;
        // Try again: whatever kept the PC busy may be over.
        s.coarse &= !self.best;
        drop(s);
        self.shared.wake.notify_one();
    }

    /// From the next picture made. A clip is never enlarged.
    pub fn set_width(&mut self, width: u32) {
        let mut s = self.shared.lock();
        s.width = Some(width);
        // Smaller pictures may be quick enough again.
        s.coarse = false;
        s.slips = 0;
    }

    /// The clip couldn't be opened.
    pub fn broken(&self) -> bool {
        self.shared.lock().closed
    }

    /// The frame at `t` comes back as a message.
    pub fn seek(&mut self, t: f64) {
        self.send(Cmd::Seek(t));
    }

    pub fn play(&mut self, t: f64) {
        self.send(Cmd::Play(t));
    }

    /// Call at every refresh while playing; `now` in seconds.
    pub fn tick(&mut self, now: f64) -> Tick {
        let tick = self.advance(now);
        // Also when there's no new picture: a still scene may have none for
        // a while, and its sound goes on.
        if let (Some(sound), Some(clock)) = (&self.sound, &self.clock) {
            sound.follow(Some(clock.at(now)));
        }
        tick
    }

    fn advance(&mut self, now: f64) -> Tick {
        let mut s = self.shared.lock();
        let Some(&(first, _)) = s.frames.front() else {
            return if s.ended { Tick::Ended } else { Tick::Same };
        };
        if self.clock.is_none() && s.frames.len() < HEAD_START && !s.ended {
            return Tick::Same;
        }
        let clock = self.clock.get_or_insert_with(|| {
            self.since = now;
            PlayClock::start(now, first)
        });
        clock.tick(now);
        if now - self.since > 1.0 {
            s.refresh = clock.refresh();
        }
        let mut next = None;
        while s.frames.front().is_some_and(|(t, _)| clock.due(now, *t)) {
            if next.is_some() {
                trace::SKIPPED.fetch_add(1, Relaxed);
            }
            next = s.frames.pop_front();
        }
        let Some((t, img)) = next else { return Tick::Same };
        trace::SHOWN.fetch_add(1, Relaxed);
        if clock.shown(now, t) {
            trace::SLIPS.fetch_add(1, Relaxed);
            if s.slips == 0 || now - s.slips_from > SLIPS_WITHIN {
                (s.slips, s.slips_from) = (0, now);
            }
            s.slips += 1;
            s.coarse |= !self.best || s.slips > SLIPS_ALLOWED;
        }
        drop(s);
        self.shared.wake.notify_one();
        Tick::Show(t, img)
    }
}

fn run(tx: &Tx, ver: u64, path: &Path, best: bool, shared: &Shared) {
    let mut pv = match PreviewHandle::open(path, PREVIEW_W, best) {
        Ok(p) => p,
        Err(e) => {
            shared.lock().closed = true;
            return toast(tx, format!("Can't preview this clip: {e}"), true);
        }
    };
    // Whether the graphics card is at it, as last written to the log.
    let mut on_card = None;
    let mut ahead = AHEAD;
    let mut playing: Option<Gate> = None;
    loop {
        if best && !backend::is_demo() && on_card != Some(pv.how().is_ok()) {
            on_card = Some(pv.how().is_ok());
            match pv.how() {
                Ok(()) => trace::log("full quality playback, on the graphics card"),
                Err(why) => trace::log(&format!("full quality playback, on the processor: {why}")),
            }
        }
        let (cmd, run, gap, width) = {
            let mut s = shared.lock();
            loop {
                if s.closed {
                    return;
                }
                if s.cmd.is_some() || (playing.is_some() && s.frames.len() < ahead) {
                    break (s.cmd.take(), s.run, playclock::gap(s.coarse, best, s.refresh), s.width);
                }
                s = shared.wake.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        };
        if let Some(w) = width {
            pv.set_max_width(w);
        }
        let mut queue = |t: f64, f: Bgra| {
            if best {
                ahead = (AHEAD_BYTES / f.pixels.len().max(1)).clamp(AHEAD_BEST.0, AHEAD_BEST.1);
            }
            let Some(img) = jobs::to_image(f) else { return };
            let mut s = shared.lock();
            if s.run == run {
                s.frames.push_back((t, img));
            }
        };
        let end = || {
            let mut s = shared.lock();
            if s.run == run {
                s.ended = true;
            }
        };
        let started = Instant::now();
        let failed = match cmd {
            Some(Cmd::Seek(t)) => {
                playing = None;
                match pv.frame_at(t) {
                    Ok(f) => {
                        if let Some(img) = jobs::to_image(f) {
                            let _ = tx.send(Msg::EditorFrame { ver, img });
                        }
                        None
                    }
                    Err(e) => Some(format!("Preview failed: {e}")),
                }
            }
            Some(Cmd::Play(t)) => match pv.frame_at(t) {
                Ok(f) => {
                    playing = Some(Gate::after(t));
                    queue(t, f);
                    None
                }
                Err(e) => {
                    playing = None;
                    Some(format!("Preview failed: {e}"))
                }
            },
            None => {
                let Some(gate) = playing.as_mut() else { continue };
                let next = pv.next_frame(|t| gate.wants(t, gap));
                match next {
                    Ok(Some((t, Some(f)))) => {
                        queue(t, f);
                        trace::MAX_DECODE_MS.fetch_max(started.elapsed().as_millis() as u64, Relaxed);
                        None
                    }
                    Ok(Some((_, None))) => None, // not needed
                    Ok(None) => {
                        playing = None;
                        end();
                        None
                    }
                    Err(e) => {
                        playing = None;
                        Some(format!("Playback stopped: {e}"))
                    }
                }
            }
        };
        if let Some(why) = failed {
            toast(tx, why, true);
            let _ = tx.send(Msg::EditorFailed { ver });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn full_quality_forgives_a_hitch() {
        // 60 fps on a 60 Hz monitor, with no new frames for 1/2 s after each of
        // these times. Are fewer made at the end?
        let coarse = |best: bool, hitches: &[f64]| {
            let mut p = Player { shared: Arc::default(), clock: None, since: 0.0, best, sound: None };
            let img = jobs::to_image(Bgra { width: 1, height: 1, pixels: vec![0; 4] }).unwrap();
            let mut made = 0;
            for i in 0..60 * 40 {
                let now = i as f64 / 60.0;
                let stuck = hitches.iter().any(|h| (*h..*h + 0.5).contains(&now));
                while !stuck && p.shared.lock().frames.len() < if i == 0 { AHEAD } else { 1 } {
                    p.shared.lock().frames.push_back((made as f64 / 60.0, img.clone()));
                    made += 1;
                }
                p.tick(now);
            }
            p.shared.lock().coarse
        };
        assert!(!coarse(false, &[]) && !coarse(true, &[]));
        assert!(coarse(false, &[5.0]));
        assert!(!coarse(true, &[5.0]) && !coarse(true, &[5.0, 7.0]));
        assert!(!coarse(true, &[5.0, 16.0, 27.0, 38.0]));
        assert!(coarse(true, &[5.0, 7.0, 9.0]));
    }

    #[test]
    fn plays_stops_and_skips() {
        crate::backend::use_demo();
        let (tx, rx) = Tx::channel();
        // The demo player only needs a file that exists.
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut p = Player::open(&tx, 1, file, false);
        let epoch = Instant::now();
        // Refresh like a 100 Hz monitor for `ms`.
        let watch = |p: &mut Player, ms: u64| {
            let until = Instant::now() + Duration::from_millis(ms);
            let mut times = vec![];
            while Instant::now() < until {
                if let Tick::Show(t, _) = p.tick(epoch.elapsed().as_secs_f64()) {
                    times.push(t);
                }
                thread::sleep(Duration::from_millis(10));
            }
            times
        };
        p.play(2.0);
        let first = watch(&mut p, 1500);
        assert!(first.len() >= 8, "{} pictures", first.len());
        assert_eq!(first[0], 2.0);
        assert!(first.windows(2).all(|w| w[1] > w[0]), "{first:?}");
        assert!(watch(&mut p, 500).len() >= 4, "it stopped");
        // It decodes ahead, but not without end.
        thread::sleep(Duration::from_millis(500));
        assert!(p.shared.lock().frames.len() <= AHEAD);
        // A skip shows just that frame.
        p.seek(5.0);
        assert!(watch(&mut p, 1000).is_empty());
        assert!(matches!(rx.try_recv(), Ok(Msg::EditorFrame { .. })));
        assert!(rx.try_recv().is_err());
        // And it plays on from there.
        p.play(5.0);
        let again = watch(&mut p, 1500);
        assert!(again.len() >= 8 && again.iter().all(|t| (5.0..7.0).contains(t)), "{again:?}");
        // To the very end (demo clips are 15 to 60 s long).
        p.play(1000.0);
        thread::sleep(Duration::from_millis(500));
        watch(&mut p, 500);
        assert!(matches!(p.tick(epoch.elapsed().as_secs_f64()), Tick::Ended));
    }
}
