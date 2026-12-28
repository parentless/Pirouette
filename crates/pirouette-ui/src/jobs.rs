//! Background work: thumbnails, the editor's strip/estimate threads,
//! trimming and the compress-for-Discord flow. Every thread reports back with
//! a `Msg`; panics and errors become toasts instead of taking the window down.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use pirouette_core::discord::limit_bytes;
use pirouette_core::mp4::TrimRange;
use pirouette_core::sound::Levels;
use gpui::RenderImage;
use image::{Frame, RgbaImage};

use crate::backend::{self, Bgra, CompressJob, PreviewHandle, Rgba};
use crate::editor::Plan;
use crate::msg::{Finished, Msg, SaveKind};
use crate::platform;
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

/// A picture from the media layer as a GPUI image, which has the bytes of BGRA
/// whatever the type is called.
pub fn to_image(picture: impl Into<Bgra>) -> Option<Arc<RenderImage>> {
    let Bgra { width, height, pixels } = picture.into();
    if pixels.len() != (width as usize) * (height as usize) * 4 || width == 0 {
        return None;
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
    /// The size to stay under.
    pub limit_mb: u32,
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
    let limit = limit_bytes(req.limit_mb);
    let output = backend::unused_copy_path(&req.naming, "discord");
    let made = backend::temp_path(&output);
    if let Some(size) = backend::fit_without_extras(&req.input, &made, req.duration, limit) {
        return finish(&made, output, size, true);
    }
    // The sound goes in as it was recorded, unless a long clip needs the room.
    let mut sound = backend::whole_sound(&req.input);
    let audio_bps = sound.as_ref().map_or(squeeze::AUDIO_BPS, |s| s.1);
    let plan = backend::plan(req.duration, audio_bps, limit).ok_or_else(|| {
        format!("This clip is too long for {} MB. Trim it first, or pick a bigger size in Settings.", req.limit_mb)
    })?;
    sound = sound.filter(|_| plan.audio_bps == audio_bps);
    // A short clip would get more than there is to keep.
    let mut video_bps = backend::probe(&req.input).map_or(plan.video_bps, |p| squeeze::enough(plan.video_bps, &p));
    for attempt in 0..squeeze::MAX_ATTEMPTS {
        let job = CompressJob {
            input: req.input.clone(),
            output: made.clone(),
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
        let done = backend::compress(&job, &report, cancel).map_err(|e| {
            crate::trace::log(&format!("compress: {e}"));
            e.lines().next().unwrap_or_default().to_string()
        })?;
        crate::trace::log(&format!("compress: {} s of video {}", req.duration.round(), done.how));
        let mut size = std::fs::metadata(&made).map(|m| m.len()).unwrap_or(done.size);
        let mut file = &made;
        let joined = backend::temp_path(&made);
        if let Some((aac, _)) = &sound {
            // If that fails, there's still the sound Windows encoded.
            match pirouette_core::mp4::join(&made, aac.clone(), &joined) {
                Ok(n) => {
                    let _ = std::fs::remove_file(&made);
                    (size, file) = (n, &joined);
                }
                Err(e) => crate::trace::log(&format!("compress: couldn't keep the original sound: {e}")),
            }
        }
        if size <= limit {
            return finish(file, output, size, false);
        }
        let _ = std::fs::remove_file(file);
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        video_bps = squeeze::retry_video_bps(video_bps, limit, size);
    }
    Err(format!("Couldn't get this clip under {} MB", req.limit_mb))
}

/// Give a finished copy its real name, and put it on the clipboard.
fn finish(made: &Path, output: PathBuf, size: u64, lossless: bool) -> Result<Finished, String> {
    if let Err(e) = std::fs::rename(made, &output) {
        let _ = std::fs::remove_file(made);
        return Err(format!("Couldn't save the copy: {e}"));
    }
    Ok(Finished { copied: platform::copy_file(&output), path: output, size, lossless })
}

// ----------------------------------------------------------------- editor

/// Fills the timeline strip with evenly spaced frames, left to right.
pub fn spawn_strip(tx: &Tx, ver: u64, path: PathBuf, duration: f64, n: usize, stop: Arc<AtomicBool>) {
    spawn(tx, "strip", move |tx| {
        let Ok(mut pv) = PreviewHandle::open(&path, 160, false) else { return };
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

pub fn spawn_estimator(tx: &Tx, ver: u64, path: PathBuf) -> Sender<Plan> {
    let tx = tx.clone();
    latest_worker(move |plan: Plan| {
        let range = TrimRange { start: plan.start, end: plan.end };
        if let Ok(size) = backend::estimate_size(&path, range, &plan.sounds) {
            let _ = tx.send(Msg::EditorEstimate { ver, plan, size });
        }
    })
}

/// Points in a lane's picture of its sound. Enough for a wide window.
const PEAKS: usize = 1024;

/// Listens through `tracks` one after the other, for the lanes' pictures.
pub fn spawn_peaks(tx: &Tx, ver: u64, path: PathBuf, tracks: Vec<usize>, duration: f64, stop: Arc<AtomicBool>) {
    spawn(tx, "peaks", move |tx| {
        for track in tracks {
            let send = |peaks: &[f32]| {
                let _ = tx.send(Msg::EditorPeaks { ver, track, peaks: Arc::new(peaks.to_vec()) });
            };
            // A long clip fills in from the left.
            let mut sent = Instant::now();
            let mut progress = |peaks: &[f32]| {
                if sent.elapsed() > Duration::from_millis(250) {
                    sent = Instant::now();
                    send(peaks);
                }
                !stop.load(Ordering::Relaxed)
            };
            // Without it the lane works too, so an error isn't worth a toast.
            // Playing or saving will say what's wrong.
            if let Ok(peaks) = backend::peaks(&path, track, duration, PEAKS, &mut progress) {
                send(&peaks);
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
        }
    });
}

pub fn probe(tx: &Tx, ver: u64, path: PathBuf) {
    spawn(tx, "probe", move |tx| {
        let result = backend::probe(&path).map_err(|e| e.to_string());
        let _ = tx.send(Msg::EditorProbe { ver, result });
    });
}

/// Trim next to the original ("<stem> (trim).mp4") or replace the original.
pub fn save_trim(tx: &Tx, ver: u64, kind: SaveKind, path: PathBuf, range: TrimRange, levels: Levels) {
    spawn(tx, "save", move |tx| {
        let result = match kind {
            SaveKind::Copy => {
                let out = backend::unused_copy_path(&path, "trim");
                let saved = backend::trim(&path, &out, range, &levels);
                saved.map(|_| out).map_err(|e| format!("Couldn't save: {e}"))
            }
            _ => replace_original(&path, range, &levels),
        };
        let _ = tx.send(Msg::EditorSaved { ver, kind, result });
    });
}

fn replace_original(path: &Path, range: TrimRange, levels: &Levels) -> Result<PathBuf, String> {
    let tmp = backend::temp_path(path);
    if let Err(e) = backend::trim(path, &tmp, range, levels) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Couldn't save: {e}"));
    }
    if let Err(e) = platform::trash(path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Couldn't remove the original: {e}"));
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("The new clip is at {} ({e})", tmp.display()))?;
    Ok(path.to_path_buf())
}

/// Trim to a scratch file, then run the compress flow on it. Progress and
/// the result show on the original's card.
pub fn trim_then_compress(
    tx: &Tx,
    path: PathBuf,
    range: TrimRange,
    levels: Levels,
    limit_mb: u32,
    cancel: Arc<AtomicBool>,
) {
    let tx = tx.clone();
    let _ = thread::Builder::new().name("trim-compress".into()).spawn(move || {
        let tmp = backend::temp_path(&path);
        let r = catch_unwind(AssertUnwindSafe(|| backend::trim(&path, &tmp, range, &levels)));
        match r {
            Ok(Ok(t)) => {
                let req = CompressReq {
                    key: path.clone(),
                    input: tmp.clone(),
                    naming: path,
                    duration: (t.end - t.start).max(1.0),
                    limit_mb,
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
