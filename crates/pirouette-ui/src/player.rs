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

use crate::backend::PreviewHandle;
use crate::jobs::{self, Tx, toast};
use crate::msg::Msg;
use crate::playclock::{Gate, PlayClock};
use crate::trace;

/// Width of the pictures while the clip is shown in the window.
pub const PREVIEW_W: u32 = 720;

/// Pictures decoded ahead, about 1 MB each: rides out a hitch of 1/8 s.
const AHEAD: usize = 8;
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
    pub fn open(tx: &Tx, ver: u64, path: PathBuf) -> Self {
        let shared = Arc::new(Shared::default());
        let theirs = shared.clone();
        jobs::spawn(tx, "preview", move |tx| run(tx, ver, &path, &theirs));
        Self { shared, clock: None, sound: None }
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
        drop(s);
        self.shared.wake.notify_one();
    }

    /// From the next picture made. A clip is never enlarged.
    pub fn set_width(&mut self, width: u32) {
        let mut s = self.shared.lock();
        s.width = Some(width);
        // Smaller pictures may be quick enough again.
        s.coarse = false;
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
        let clock = self.clock.get_or_insert_with(|| PlayClock::start(now, first));
        clock.tick(now);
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
            s.coarse = true;
        }
        drop(s);
        self.shared.wake.notify_one();
        Tick::Show(t, img)
    }
}

fn run(tx: &Tx, ver: u64, path: &Path, shared: &Shared) {
    let mut pv = match PreviewHandle::open(path, PREVIEW_W) {
        Ok(p) => p,
        Err(e) => {
            shared.lock().closed = true;
            return toast(tx, format!("Can't preview this clip: {e}"), true);
        }
    };
    let mut playing: Option<Gate> = None;
    loop {
        let (cmd, run, coarse, width) = {
            let mut s = shared.lock();
            loop {
                if s.closed {
                    return;
                }
                if s.cmd.is_some() || (playing.is_some() && s.frames.len() < AHEAD) {
                    break (s.cmd.take(), s.run, s.coarse, s.width);
                }
                s = shared.wake.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        };
        if let Some(w) = width {
            pv.set_max_width(w);
        }
        let queue = |t: f64, img: Arc<RenderImage>| {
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
                    if let Some(img) = jobs::to_image(f) {
                        queue(t, img);
                    }
                    None
                }
                Err(e) => {
                    playing = None;
                    Some(format!("Preview failed: {e}"))
                }
            },
            None => {
                let Some(gate) = playing.as_mut() else { continue };
                let next = pv.next_frame(|t| gate.wants(t, coarse));
                match next {
                    Ok(Some((t, Some(f)))) => {
                        if let Some(img) = jobs::to_image(f) {
                            queue(t, img);
                        }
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
    fn plays_stops_and_skips() {
        crate::backend::use_demo();
        let (tx, rx) = Tx::channel();
        // The demo player only needs a file that exists.
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut p = Player::open(&tx, 1, file);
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
