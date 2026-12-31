//! Background work: thumbnails, the editor's strip/estimate threads,
//! trimming and compressing. Every thread reports back with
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
use crate::ink::Mark;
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

pub fn refresh_shots(tx: &Tx, folder: PathBuf) {
    spawn(tx, "shots", move |tx| {
        let shots = backend::scan_shots(&folder);
        let _ = tx.send(Msg::Shots { folder, shots });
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
    /// Where the clip was made: its picture is kept under that path, also
    /// while it's in the Recycle Bin.
    home: PathBuf,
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

    pub fn request(&self, path: PathBuf, home: PathBuf, modified: SystemTime, size: u64) {
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        q.retain(|r| r.path != path);
        q.push(ThumbReq { path, home, modified, size });
        self.cv.notify_one();
    }
}

fn load_thumb(dir: &Path, req: &ThumbReq) -> Option<Arc<RenderImage>> {
    let file = dir.join(format!("{}.png", crate::library::thumb_key(&req.home, req.modified, req.size)));
    if let Ok(bytes) = std::fs::read(&file) {
        if let Ok(img) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png) {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            return to_image(Rgba { width: w, height: h, pixels: rgba.into_raw() });
        }
    }
    let rgba = backend::thumbnail(&req.path, &req.home, THUMB_W).ok()?;
    let _ = image::save_buffer(&file, &rgba.pixels, rgba.width, rgba.height, image::ColorType::Rgba8);
    to_image(rgba)
}

// ---------------------------------------------------------------- compress

pub struct CompressReq {
    /// Which card shows the progress (the original clip).
    pub key: PathBuf,
    /// What to encode: the clip itself, or a trimmed scratch copy.
    pub input: PathBuf,
    /// Output is named after this: "<stem> (20 MB).mp4".
    pub naming: PathBuf,
    pub duration: f64,
    /// The size to stay under, and to fill.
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

/// A file that goes away unless it's renamed.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn compress_flow(tx: &Tx, req: &CompressReq, cancel: &AtomicBool) -> Result<Finished, String> {
    let limit = limit_bytes(req.limit_mb);
    let output = backend::unused_copy_path(&req.naming, &format!("{} MB", req.limit_mb));
    let made = Scratch(backend::temp_path(&output));
    if let Some(size) = backend::fit_without_extras(&req.input, &made.0, req.duration, limit) {
        return finish(&made.0, output, size, true);
    }
    // The sound goes in as it was recorded, unless a long clip needs the room.
    let mut sound = backend::whole_sound(&req.input);
    let audio_bps = sound.as_ref().map_or(squeeze::AUDIO_BPS, |s| s.1);
    let plan = backend::plan(req.duration, audio_bps, limit)
        .ok_or_else(|| format!("This clip is too long for {} MB. Trim it first, or pick a bigger size.", req.limit_mb))?;
    sound = sound.filter(|_| plan.audio_bps == audio_bps);
    // A short clip would get more than there is to keep.
    let clip = backend::probe(&req.input).ok();
    let goal = squeeze::goal(limit, clip.as_ref());
    let mut video_bps = clip.map_or(plan.video_bps, |p| squeeze::enough(plan.video_bps, &p));
    let joined = Scratch(backend::temp_path(&made.0));
    // The best one so far that fits.
    let kept = Scratch(backend::temp_path(&joined.0));
    let mut kept_size = None;
    let mut tries = Vec::new();
    for attempt in 0..squeeze::MAX_ATTEMPTS {
        let job = CompressJob {
            input: req.input.clone(),
            output: made.0.clone(),
            start: 0.0,
            end: req.duration,
            video_bps,
            audio_bps: plan.audio_bps,
        };
        let note = (attempt > 0).then(|| match kept_size {
            Some(_) => format!("Filling up to {} MB", req.limit_mb),
            None => format!("Retrying {attempt}/{}", squeeze::MAX_ATTEMPTS - 1),
        });
        let report = |p: f32| {
            let _ = tx.send(Msg::Progress {
                key: req.key.clone(),
                p: squeeze::overall_progress(attempt, p),
                note: note.clone(),
            });
        };
        report(0.0);
        let done = match backend::compress(&job, &report, cancel) {
            Ok(done) => done,
            Err(e) => {
                crate::trace::log(&format!("compress: {e}"));
                match kept_size {
                    // There's one that fits already.
                    Some(_) if e != "cancelled" => break,
                    _ => return Err(e.lines().next().unwrap_or_default().to_string()),
                }
            }
        };
        let mut size = std::fs::metadata(&made.0).map(|m| m.len()).unwrap_or(done.size);
        let mut file = &made.0;
        if let Some((aac, _)) = &sound {
            // If that fails, there's still the sound Windows encoded.
            match pirouette_core::mp4::join(&made.0, aac.clone(), &joined.0) {
                Ok(n) => (size, file) = (n, &joined.0),
                Err(e) => crate::trace::log(&format!("compress: couldn't keep the original sound: {e}")),
            }
        }
        crate::trace::log(&format!(
            "compress: {} s of video {}, {size} of {limit} bytes at {video_bps} bit/s",
            req.duration.round(),
            done.how
        ));
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        tries.push((video_bps, size));
        let sound_size = (plan.audio_bps as f64 / 8.0 * req.duration) as u64;
        let next = squeeze::closer(&tries, sound_size, goal, limit);
        if size <= limit && kept_size.is_none_or(|k| size > k) {
            if next.is_none() {
                return finish(file, output, size, false);
            }
            let _ = std::fs::remove_file(&kept.0);
            if std::fs::rename(file, &kept.0).is_ok() {
                kept_size = Some(size);
            }
        }
        let Some(next) = next else { break };
        video_bps = next;
    }
    match kept_size {
        Some(size) => finish(&kept.0, output, size, false),
        None => Err(format!("Couldn't get this clip under {} MB", req.limit_mb)),
    }
}

/// Give a finished copy its real name, and put it on the clipboard.
fn finish(made: &Path, output: PathBuf, size: u64, lossless: bool) -> Result<Finished, String> {
    std::fs::rename(made, &output).map_err(|e| format!("Couldn't save the copy: {e}"))?;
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
            _ => replace_original(&path, |out| backend::trim(&path, out, range, &levels).map(|_| ())),
        };
        let _ = tx.send(Msg::EditorSaved { ver, kind, result });
    });
}

/// Write a new version of a file next to it, and then put it in its place. The
/// old one goes to the Recycle Bin.
fn replace_original(path: &Path, write: impl FnOnce(&Path) -> Result<(), String>) -> Result<PathBuf, String> {
    let tmp = backend::temp_path(path);
    if let Err(e) = write(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Couldn't save: {e}"));
    }
    if let Err(e) = backend::trash(path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Couldn't remove the original: {e}"));
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("The new one is at {} ({e})", tmp.display()))?;
    Ok(path.to_path_buf())
}

// ----------------------------------------------------- drawing on a picture

pub fn fit_picture(tx: &Tx, ver: u64, path: PathBuf, size: (u32, u32)) {
    spawn(tx, "picture", move |tx| {
        let picture = backend::fitted_picture(&path, size);
        let result = picture.and_then(|p| to_image(p).ok_or_else(|| "it's empty".into()));
        let _ = tx.send(Msg::Picture { ver, result });
    });
}

/// Next to the original ("<stem> (edited).png"), or in its place.
pub fn save_drawing(tx: &Tx, ver: u64, kind: SaveKind, path: PathBuf, marks: Vec<Arc<Mark>>) {
    spawn(tx, "save", move |tx| {
        let write = |out: &Path| backend::save_drawing(&path, out, &marks);
        let result = if kind == SaveKind::Copy {
            let out = backend::unused_copy_path(&path, "edited");
            write(&out).map(|_| out.clone()).map_err(|e| {
                let _ = std::fs::remove_file(&out);
                format!("Couldn't save: {e}")
            })
        } else {
            replace_original(&path, write)
        };
        let _ = tx.send(Msg::DrawingSaved { ver, kind, result });
    });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_fills_the_size_that_was_picked() {
        backend::use_demo();
        let dir = std::env::temp_dir().join(format!("pirouette-fill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("cs2 2026-12-16 21-14-03.mp4");
        std::fs::File::create(&clip).and_then(|f| f.set_len(limit_bytes(140))).unwrap();
        let (tx, rx) = Tx::channel();
        let make = |cancel: bool| {
            let req = CompressReq {
                key: clip.clone(),
                input: clip.clone(),
                naming: clip.clone(),
                duration: 60.0,
                limit_mb: 20,
                cleanup: None,
            };
            compress_flow(&tx, &req, &AtomicBool::new(cancel))
        };
        let part = |f: &Finished| f.size as f64 / limit_bytes(20) as f64;
        let full = make(false).unwrap();
        assert!((0.97..=1.0).contains(&part(&full)), "{}", part(&full));
        assert_eq!(full.path.file_name().unwrap(), "cs2 2026-12-16 21-14-03 (20 MB).mp4");
        assert_eq!(std::fs::metadata(&full.path).unwrap().len(), full.size);
        // Another one doesn't take its place.
        let again = make(false).unwrap();
        assert!(again.path.ends_with("cs2 2026-12-16 21-14-03 (20 MB 2).mp4"));
        assert_eq!(make(true).err().as_deref(), Some("cancelled"));
        // Nothing but the clip and its two copies is left.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        let mut notes = std::iter::from_fn(|| rx.try_recv().ok());
        assert!(notes.any(|m| matches!(m, Msg::Progress { note: Some(n), .. } if n == "Filling up to 20 MB")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
