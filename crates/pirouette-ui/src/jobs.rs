//! Background work: thumbnails, the editor's preview/strip/estimate threads,
//! trimming and the compress-for-Discord flow. Every thread reports back with
//! a `Msg`; panics and errors become toasts instead of taking the window down.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use pirouette_core::discord::LIMIT_BYTES;
use pirouette_core::mp4::TrimRange;
use gpui::RenderImage;
use image::{Frame, RgbaImage};

use crate::backend::{self, CompressJob, PreviewHandle, Rgba};
use crate::msg::{Finished, Msg, SaveKind};
use crate::platform;
use crate::playclock::PlayClock;
use crate::squeeze;

/// Sends messages to the window. Unbounded and async-aware on the receiving
/// side, so the UI sleeps until something arrives instead of polling.
#[derive(Clone)]
pub struct Tx(async_channel::Sender<Msg>);

impl Tx {
    pub fn channel() -> (Tx, async_channel::Receiver<Msg>) {
        let (tx, rx) = async_channel::unbounded();
        (Tx(tx), rx)
    }

    /// Never blocks (the channel is unbounded). Errors once the window is gone.
    pub fn send(&self, m: Msg) -> Result<(), ()> {
        self.0.send_blocking(m).map_err(|_| ())
    }
}

pub fn toast(tx: &Tx, text: impl Into<String>, error: bool) {
    let _ = tx.send(Msg::Toast { text: text.into(), error });
}

/// Run `f` on a fresh thread; a panic inside becomes an error toast.
pub fn spawn(tx: &Tx, name: &str, f: impl FnOnce(&Tx) + Send + 'static) {
    let tx = tx.clone();
    let _ = thread::Builder::new().name(name.into()).spawn(move || {
        if catch_unwind(AssertUnwindSafe(|| f(&tx))).is_err() {
            toast(&tx, "Something went wrong in a background task", true);
        }
    });
}

/// A worker that only ever runs the newest request (older ones are skipped).
pub fn latest_worker<T: Send + 'static>(mut f: impl FnMut(T) + Send + 'static) -> Sender<T> {
    let (tx, rx) = channel::<T>();
    let _ = thread::Builder::new().name("latest".into()).spawn(move || {
        while let Ok(mut v) = rx.recv() {
            while let Ok(n) = rx.try_recv() {
                v = n;
            }
            let _ = catch_unwind(AssertUnwindSafe(|| f(v)));
        }
    });
    tx
}

/// Straight RGBA from the media layer to a GPUI image (which wants BGRA).
pub fn to_image(rgba: Rgba) -> Option<Arc<RenderImage>> {
    let Rgba { width, height, mut pixels } = rgba;
    if pixels.len() != (width as usize) * (height as usize) * 4 || width == 0 {
        return None;
    }
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let buf = RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buf)])))
}

// ---------------------------------------------------------------- scanning

pub fn refresh(tx: &Tx, folder: PathBuf) {
    spawn(tx, "scan", move |tx| {
        let clips = backend::scan(&folder);
        let _ = tx.send(Msg::Scanned { folder, clips });
    });
}

pub fn refresh_status(tx: &Tx) {
    spawn(tx, "status", |tx| {
        let _ = tx.send(Msg::Status(backend::read_status()));
    });
}

// -------------------------------------------------------------- thumbnails

pub const THUMB_W: u32 = 320;

struct ThumbReq {
    path: PathBuf,
    modified: SystemTime,
    size: u64,
}

/// Newest request first, so what is on screen now beats what scrolled past.
pub struct ThumbPool {
    q: Mutex<Vec<ThumbReq>>,
    cv: Condvar,
}

impl ThumbPool {
    pub fn start(tx: Tx, cache_dir: PathBuf) -> Arc<Self> {
        let pool = Arc::new(Self { q: Mutex::new(Vec::new()), cv: Condvar::new() });
        let _ = std::fs::create_dir_all(&cache_dir);
        for _ in 0..2 {
            let (pool, tx, dir) = (pool.clone(), tx.clone(), cache_dir.clone());
            let _ = thread::Builder::new().name("thumbs".into()).spawn(move || {
                loop {
                    let req = {
                        let mut q = pool.q.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(r) = q.pop() {
                                break r;
                            }
                            q = pool.cv.wait(q).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let img = catch_unwind(AssertUnwindSafe(|| load_thumb(&dir, &req))).ok().flatten();
                    let _ = tx.send(Msg::Thumb { path: req.path, img });
                }
            });
        }
        pool
    }

    pub fn request(&self, path: PathBuf, modified: SystemTime, size: u64) {
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        q.retain(|r| r.path != path);
        q.push(ThumbReq { path, modified, size });
        self.cv.notify_one();
    }
}

fn load_thumb(dir: &Path, req: &ThumbReq) -> Option<Arc<RenderImage>> {
    let file = dir.join(format!("{}.png", crate::library::thumb_key(&req.path, req.modified, req.size)));
    if let Ok(bytes) = std::fs::read(&file) {
        if let Ok(img) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png) {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            return to_image(Rgba { width: w, height: h, pixels: rgba.into_raw() });
        }
    }
    let rgba = backend::thumbnail(&req.path, THUMB_W).ok()?;
    let _ = image::save_buffer(&file, &rgba.pixels, rgba.width, rgba.height, image::ColorType::Rgba8);
    to_image(rgba)
}

// ---------------------------------------------------------------- compress

pub struct CompressReq {
    /// Which card shows the progress (the original clip).
    pub key: PathBuf,
    /// What to encode: the clip itself, or a trimmed scratch copy.
    pub input: PathBuf,
    /// Output is named after this: "<stem> (discord).mp4".
    pub naming: PathBuf,
    pub duration: f64,
    /// Scratch file to delete when done.
    pub cleanup: Option<PathBuf>,
}

pub fn start_compress(tx: &Tx, req: CompressReq, cancel: Arc<AtomicBool>) {
    let cleanup = req.cleanup.clone();
    let done_tx = tx.clone();
    let key = req.key.clone();
    let tx2 = tx.clone();
    let _ = thread::Builder::new().name("compress".into()).spawn(move || {
        let result = catch_unwind(AssertUnwindSafe(|| compress_flow(&tx2, &req, &cancel)))
            .unwrap_or_else(|_| Err("Compression crashed".to_string()));
        if let Some(t) = cleanup {
            let _ = std::fs::remove_file(t);
        }
        let _ = done_tx.send(Msg::CompressDone { key, result });
    });
}

fn compress_flow(tx: &Tx, req: &CompressReq, cancel: &AtomicBool) -> Result<Finished, String> {
    let plan = backend::plan(req.duration, squeeze::AUDIO_BPS, LIMIT_BYTES)
        .ok_or("This clip is too long to fit in 50 MB")?;
    let mut video_bps = plan.video_bps;
    for attempt in 0..squeeze::MAX_ATTEMPTS {
        let output = backend::unused_copy_path(&req.naming, "discord");
        let job = CompressJob {
            input: req.input.clone(),
            output: output.clone(),
            start: 0.0,
            end: req.duration,
            video_bps,
            audio_bps: plan.audio_bps,
        };
        let note = (attempt > 0).then(|| format!("Retrying {attempt}/{}", squeeze::MAX_ATTEMPTS - 1));
        let _ = tx.send(Msg::Progress {
            key: req.key.clone(),
            p: squeeze::overall_progress(attempt, 0.0),
            note: note.clone(),
        });
        let report = |p: f32| {
            let _ = tx.send(Msg::Progress {
                key: req.key.clone(),
                p: squeeze::overall_progress(attempt, p),
                note: note.clone(),
            });
        };
        let reported = backend::compress(&job, &report, cancel)?;
        let size = std::fs::metadata(&output).map(|m| m.len()).unwrap_or(reported);
        if size <= LIMIT_BYTES {
            return Ok(Finished { copied: platform::copy_file(&output), path: output, size });
        }
        let _ = std::fs::remove_file(&output);
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        video_bps = squeeze::retry_video_bps(video_bps, LIMIT_BYTES, size);
    }
    Err("Couldn't get this clip under 50 MB".into())
}

// ----------------------------------------------------------------- editor

#[derive(Clone, Copy, Debug)]
pub enum PreviewCmd {
    Seek(f64),
    Play(f64),
    Pause,
}

/// Owns the editor's Preview. Seeks are coalesced; playing is real time.
pub fn spawn_preview(tx: &Tx, ver: u64, path: PathBuf, stop: Arc<AtomicBool>) -> Sender<PreviewCmd> {
    let (ctx, rx) = channel::<PreviewCmd>();
    spawn(tx, "preview", move |tx| preview_loop(tx, ver, &path, rx, &stop));
    ctx
}

fn send_frame(tx: &Tx, ver: u64, t: f64, rgba: Rgba) {
    use std::sync::atomic::Ordering::Relaxed;
    if let Some(img) = to_image(rgba) {
        crate::trace::IN_FLIGHT.fetch_add(1, Relaxed);
        crate::trace::SENT.fetch_add(1, Relaxed);
        let _ = tx.send(Msg::EditorFrame { ver, t, img });
    }
}

/// If the window is this many pictures behind, skip frames instead of piling up.
const MAX_IN_FLIGHT: usize = 2;

fn preview_loop(tx: &Tx, ver: u64, path: &Path, rx: Receiver<PreviewCmd>, stop: &AtomicBool) {
    let mut pv = match PreviewHandle::open(path, 720) {
        Ok(p) => p,
        Err(e) => return toast(tx, format!("Can't preview this clip: {e}"), true),
    };
    let epoch = Instant::now();
    let now = || epoch.elapsed().as_secs_f64();
    let mut playing: Option<PlayClock> = None;
    // A command that came in while waiting to show a frame.
    let mut early: Option<PreviewCmd> = None;
    while !stop.load(Ordering::Relaxed) {
        let mut cmd = early.take();
        if playing.is_none() && cmd.is_none() {
            match rx.recv() {
                Ok(c) => cmd = Some(c),
                Err(_) => return,
            }
        }
        while let Ok(c) = rx.try_recv() {
            cmd = Some(c);
        }
        match cmd {
            Some(PreviewCmd::Seek(t)) => {
                playing = None;
                match pv.frame_at(t) {
                    Ok(f) => send_frame(tx, ver, t, f),
                    Err(e) => toast(tx, format!("Preview failed: {e}"), true),
                }
            }
            Some(PreviewCmd::Play(t)) => match pv.frame_at(t) {
                Ok(f) => {
                    send_frame(tx, ver, t, f);
                    playing = Some(PlayClock::start(now(), t));
                }
                Err(e) => toast(tx, format!("Preview failed: {e}"), true),
            },
            Some(PreviewCmd::Pause) => playing = None,
            None => {}
        }
        let Some(clock) = playing.as_mut() else { continue };
        let started = Instant::now();
        let next = pv.next_frame(|t| clock.wants(now(), t));
        crate::trace::MAX_DECODE_MS.fetch_max(started.elapsed().as_millis() as u64, Ordering::Relaxed);
        crate::trace::SLIPS.fetch_add(std::mem::take(&mut clock.slips), Ordering::Relaxed);
        match next {
            Ok(Some((_, None))) => {} // not needed
            Ok(Some((t, Some(f)))) => {
                match rx.recv_timeout(Duration::from_secs_f64(clock.wait(now(), t))) {
                    Ok(c) => {
                        early = Some(c);
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                if crate::trace::IN_FLIGHT.load(Ordering::Relaxed) < MAX_IN_FLIGHT {
                    send_frame(tx, ver, t, f);
                }
            }
            Ok(None) => {
                playing = None;
                let _ = tx.send(Msg::EditorEnded { ver });
            }
            Err(e) => {
                playing = None;
                toast(tx, format!("Playback stopped: {e}"), true);
                let _ = tx.send(Msg::EditorEnded { ver });
            }
        }
    }
}

/// Fills the timeline strip with evenly spaced frames, left to right.
pub fn spawn_strip(tx: &Tx, ver: u64, path: PathBuf, duration: f64, n: usize, stop: Arc<AtomicBool>) {
    spawn(tx, "strip", move |tx| {
        let Ok(mut pv) = PreviewHandle::open(&path, 160) else { return };
        for (i, t) in crate::timeline::strip_times(duration, n).into_iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if let Ok(f) = pv.frame_at(t) {
                if let Some(img) = to_image(f) {
                    let _ = tx.send(Msg::EditorStrip { ver, i, img });
                }
            }
        }
    });
}

pub fn spawn_estimator(tx: &Tx, ver: u64, path: PathBuf) -> Sender<(f64, f64)> {
    let tx = tx.clone();
    latest_worker(move |(start, end): (f64, f64)| {
        if let Ok(size) = backend::estimate_size(&path, TrimRange { start, end }) {
            let _ = tx.send(Msg::EditorEstimate { ver, start, end, size });
        }
    })
}

pub fn probe(tx: &Tx, ver: u64, path: PathBuf) {
    spawn(tx, "probe", move |tx| {
        let result = backend::probe(&path).map_err(|e| e.to_string());
        let _ = tx.send(Msg::EditorProbe { ver, result });
    });
}

/// Trim next to the original ("<stem> (trim).mp4") or replace the original.
pub fn save_trim(tx: &Tx, ver: u64, kind: SaveKind, path: PathBuf, range: TrimRange) {
    spawn(tx, "save", move |tx| {
        let result = match kind {
            SaveKind::Copy => {
                let out = backend::unused_copy_path(&path, "trim");
                backend::trim(&path, &out, range).map(|_| out).map_err(|e| format!("Trim failed: {e}"))
            }
            _ => replace_original(&path, range),
        };
        let _ = tx.send(Msg::EditorSaved { ver, kind, result });
    });
}

fn replace_original(path: &Path, range: TrimRange) -> Result<PathBuf, String> {
    let tmp = backend::temp_path(path);
    if let Err(e) = backend::trim(path, &tmp, range) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Trim failed: {e}"));
    }
    if let Err(e) = platform::trash(path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Couldn't remove the original: {e}"));
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("The trimmed clip is at {} ({e})", tmp.display()))?;
    Ok(path.to_path_buf())
}

/// Trim to a scratch file, then run the compress flow on it. Progress and
/// the result show on the original's card.
pub fn trim_then_compress(tx: &Tx, path: PathBuf, range: TrimRange, cancel: Arc<AtomicBool>) {
    let tx = tx.clone();
    let _ = thread::Builder::new().name("trim-compress".into()).spawn(move || {
        let tmp = backend::temp_path(&path);
        let r = catch_unwind(AssertUnwindSafe(|| backend::trim(&path, &tmp, range)));
        match r {
            Ok(Ok(t)) => {
                let req = CompressReq {
                    key: path.clone(),
                    input: tmp.clone(),
                    naming: path,
                    duration: (t.end - t.start).max(1.0),
                    cleanup: Some(tmp),
                };
                start_compress(&tx, req, cancel);
            }
            other => {
                let _ = std::fs::remove_file(&tmp);
                let msg = match other {
                    Ok(Err(e)) => format!("Trim failed: {e}"),
                    _ => "Trim crashed".to_string(),
                };
                let _ = tx.send(Msg::CompressDone { key: path, result: Err(msg) });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::Relaxed;

    #[test]
    fn plays_pauses_and_skips() {
        backend::use_demo();
        let (tx, rx) = Tx::channel();
        let stop = Arc::new(AtomicBool::new(false));
        // The demo player only needs a file that exists.
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let cmd = spawn_preview(&tx, 1, file, stop.clone());
        // Take what arrives for `ms`, like the window does.
        let watch = |ms: u64| {
            let until = Instant::now() + Duration::from_millis(ms);
            let mut times = vec![];
            while Instant::now() < until {
                while let Ok(m) = rx.try_recv() {
                    match m {
                        Msg::EditorFrame { t, .. } => {
                            crate::trace::IN_FLIGHT.fetch_sub(1, Relaxed);
                            times.push(t);
                        }
                        Msg::Toast { text, .. } => panic!("{text}"),
                        _ => {}
                    }
                }
                thread::sleep(Duration::from_millis(4));
            }
            times
        };
        cmd.send(PreviewCmd::Play(2.0)).unwrap();
        let first = watch(1000);
        assert!(first.len() >= 8, "{} pictures in a second", first.len());
        assert!(first.windows(2).all(|w| w[1] > w[0]), "{first:?}");
        assert!(watch(500).len() >= 4, "it stopped");
        cmd.send(PreviewCmd::Pause).unwrap();
        watch(200);
        assert_eq!(watch(300), Vec::<f64>::new());
        // Skip somewhere else and play on from there.
        cmd.send(PreviewCmd::Seek(5.0)).unwrap();
        assert_eq!(watch(1000), [5.0]);
        cmd.send(PreviewCmd::Play(5.0)).unwrap();
        let again = watch(1000);
        assert!(again.len() >= 8 && again.iter().all(|t| (5.0..6.5).contains(t)), "{again:?}");
        stop.store(true, Relaxed);
    }
}
