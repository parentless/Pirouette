//! Windows-only media helpers built on Media Foundation. On other OSes every
//! function compiles and returns Err("Windows only") so the UI crate can be
//! developed and screenshotted on a Mac. THE PUBLIC API IS A CONTRACT.
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use pirouette_core::mp4::{Aac, TrimRange};
use pirouette_core::sound::Gain;

#[cfg_attr(not(windows), allow(dead_code))]
mod mix;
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

/// The same with the bytes the way screens want them, always opaque.
#[derive(Clone, Debug)]
pub struct Bgra {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl From<Rgba> for Bgra {
    fn from(Rgba { width, height, mut pixels }: Rgba) -> Self {
        for px in pixels.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        Self { width, height, pixels }
    }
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

/// Whether this PC can show HEVC clips: Windows leaves that to an extension
/// from its store, which some PCs come with. Plays a tiny clip to find out.
pub fn can_play_hevc() -> bool {
    #[cfg(windows)]
    return win::reader::can_play_hevc();
    #[cfg(not(windows))]
    false
}

/// Frame-accurate preview for the editor. Seeking decodes from the previous
/// keyframe; `next_frame` just keeps reading (used to "play" in real time;
/// the sound is `Playback`'s).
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
    /// The same, but the graphics card decodes and scales, for pictures as large
    /// and as many as the screen can show. Does without it if it has to.
    pub fn open_on_card(path: &Path, max_width: u32) -> Result<Self> {
        #[cfg(windows)]
        return Ok(Self { inner: win::reader::VideoReader::open_on_card(path, max_width)? });
        #[cfg(not(windows))]
        Self::open(path, max_width)
    }
    /// Whether the graphics card does the work, or else why not.
    pub fn how(&self) -> std::result::Result<(), &str> {
        #[cfg(windows)]
        return self.inner.how();
        #[cfg(not(windows))]
        Err("Windows only")
    }
    pub fn duration_secs(&self) -> f64 {
        #[cfg(windows)]
        return self.inner.duration_secs();
        #[cfg(not(windows))]
        0.0
    }
    /// For the pictures from now on.
    pub fn set_max_width(&mut self, max_width: u32) {
        #[cfg(windows)]
        self.inner.set_max_width(max_width);
        #[cfg(not(windows))]
        let _ = max_width;
    }
    /// The frame shown at `secs`.
    pub fn frame_at(&mut self, secs: f64) -> Result<Bgra> {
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
    pub fn next_frame(&mut self, want: impl FnOnce(f64) -> bool) -> Result<Option<(f64, Option<Bgra>)>> {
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

#[derive(Clone, Debug)]
pub struct Compressed {
    /// Of the file, in bytes.
    pub size: u64,
    /// Which hardware did it and how long it took, for the log.
    pub how: String,
}

/// Re-encode to H.264 at the planned bitrate and write `output`: on the
/// graphics card if possible, else on the processor. Resolution and frame rate
/// stay as they are unless the bitrate is too low for them. Reports progress
/// 0.0..=1.0. Stops early (deleting the partial file, returning
/// Err("cancelled")) when `cancel` is set. Only an error's first line is worth
/// showing: the ones after it say what else was tried.
pub fn compress(job: &CompressJob, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<Compressed> {
    #[cfg(windows)]
    return win::compress::compress(job, progress, cancel);
    #[cfg(not(windows))]
    {
        let _ = (job, progress, cancel);
        Err("Windows only".into())
    }
}

/// These audio tracks of a clip at these volumes as one, from exactly `start`
/// to `end`.
pub fn mix(path: &Path, gains: &[Gain], range: TrimRange) -> Result<Aac> {
    #[cfg(windows)]
    return win::sound::mix(path, gains, range);
    #[cfg(not(windows))]
    {
        let _ = (path, gains, range);
        Err("Windows only".into())
    }
}

/// How loud an audio track is in each of `buckets` equal parts of the clip,
/// 0 to 1. `progress` gets what's there so far after each part, and stops it by
/// returning false.
pub fn peaks(
    path: &Path,
    track: usize,
    duration: f64,
    buckets: usize,
    progress: &mut dyn FnMut(&[f32]) -> bool,
) -> Result<Vec<f32>> {
    #[cfg(windows)]
    return win::sound::peaks(path, track, duration, buckets, progress);
    #[cfg(not(windows))]
    {
        let _ = (path, track, duration, buckets, progress);
        Err("Windows only".into())
    }
}

/// Plays a clip's sound along with a picture that something else shows. Has a
/// thread of its own, and opens nothing until it's first played.
pub struct Playback {
    #[cfg(windows)]
    inner: win::sound::Playback,
}

impl Playback {
    /// `tracks`: all that will ever be heard. `failed` is told once each time
    /// the sound can't be played.
    pub fn open(path: &Path, tracks: Vec<usize>, length: f64, failed: impl Fn(String) + Send + 'static) -> Self {
        #[cfg(windows)]
        return Self { inner: win::sound::Playback::open(path, tracks, length, failed) };
        #[cfg(not(windows))]
        {
            let _ = (path, tracks, length, failed);
            Self {}
        }
    }

    /// Call at every refresh with the clip time on screen this instant, and
    /// with None to stop.
    pub fn follow(&self, at: Option<f64>) {
        #[cfg(windows)]
        self.inner.follow(at);
        #[cfg(not(windows))]
        let _ = at;
    }

    /// Tracks that aren't mentioned are silent.
    pub fn set_gains(&self, gains: Vec<Gain>) {
        #[cfg(windows)]
        self.inner.set_gains(gains);
        #[cfg(not(windows))]
        let _ = gains;
    }
}
