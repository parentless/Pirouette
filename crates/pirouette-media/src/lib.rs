//! Windows-only media helpers built on Media Foundation. On other OSes every
//! function compiles and returns Err("Windows only") so the UI crate can be
//! developed and screenshotted on a Mac. THE PUBLIC API IS A CONTRACT.
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[cfg_attr(not(windows), allow(dead_code))]
mod pure;
#[cfg(windows)]
mod win;

#[derive(Clone, Debug)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    /// width*height*4 bytes, straight (non-premultiplied) RGBA.
    pub pixels: Vec<u8>,
}

pub type Result<T> = std::result::Result<T, String>;

/// A small picture of the clip (a frame about one second in), at most
/// `max_width` wide. Decoded with Media Foundation; should take well under
/// 100 ms for a 1080p H.264 clip.
pub fn thumbnail(path: &Path, max_width: u32) -> Result<Rgba> {
    #[cfg(windows)]
    return win::reader::thumbnail(path, max_width);
    #[cfg(not(windows))]
    {
        let _ = (path, max_width);
        Err("Windows only".into())
    }
}

/// Frame-accurate preview for the editor. Seeking decodes from the previous
/// keyframe; `next_frame` just keeps reading (used to "play" in real time,
/// silently).
pub struct Preview {
    #[cfg(windows)]
    inner: win::reader::VideoReader,
}

impl Preview {
    pub fn open(path: &Path, max_width: u32) -> Result<Self> {
        #[cfg(windows)]
        return Ok(Self { inner: win::reader::VideoReader::open(path, max_width)? });
        #[cfg(not(windows))]
        {
            let _ = (path, max_width);
            Err("Windows only".into())
        }
    }
    pub fn duration_secs(&self) -> f64 {
        #[cfg(windows)]
        return self.inner.duration_secs();
        #[cfg(not(windows))]
        0.0
    }
    /// The frame shown at `secs`.
    pub fn frame_at(&mut self, secs: f64) -> Result<Rgba> {
        #[cfg(windows)]
        return self.inner.frame_at(secs);
        #[cfg(not(windows))]
        {
            let _ = secs;
            Err("Windows only".into())
        }
    }
    /// The next frame's time, and its picture if `want` says so for that
    /// time (making one costs more than decoding on). None at the end.
    pub fn next_frame(&mut self, want: impl FnOnce(f64) -> bool) -> Result<Option<(f64, Option<Rgba>)>> {
        #[cfg(windows)]
        return self.inner.next_frame(want);
        #[cfg(not(windows))]
        {
            let _ = want;
            Err("Windows only".into())
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompressJob {
    pub input: PathBuf,
    pub output: PathBuf,
    /// Keep only [start, end] seconds (re-encoded, so any start works).
    pub start: f64,
    pub end: f64,
    /// Target video bitrate (from pirouette_core::discord::plan).
    pub video_bps: u32,
    /// Audio bitrate for the AAC re-encode of the mixed track(s).
    pub audio_bps: u32,
}

/// Re-encode to H.264 (hardware encoder when available, software fallback)
/// at the planned bitrate and write `output`. Resolution and frame rate stay
/// as they are unless the bitrate is too low for them. Reports progress 0.0..=1.0. Stops early (deleting the partial
/// file, returning Err("cancelled")) when `cancel` is set. Returns the final
/// file size in bytes.
pub fn compress(job: &CompressJob, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<u64> {
    #[cfg(windows)]
    return win::compress::compress(job, progress, cancel);
    #[cfg(not(windows))]
    {
        let _ = (job, progress, cancel);
        Err("Windows only".into())
    }
}
