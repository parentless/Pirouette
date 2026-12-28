//! Thumbnails and the editor preview: an IMFSourceReader that decodes the
//! first video stream, and a CPU box-filter downscale to RGBA for the frames
//! that are shown. The decoder's own NV12 is used as it is: having the reader
//! turn every full-size frame into RGB can take longer than playing it. For the
//! best quality, the graphics card does both instead.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, Interface};

use super::gpu::{Gpu, Viewer};
use super::{MfGuard, ctx, ensure_com, unpack, wide};
use crate::{Bgra, Rgba};
use crate::pure::{self, HNS_PER_SEC, Nv12Layout, Yuv};

pub const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
pub const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
pub const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
pub const MEDIA_SOURCE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

/// Open `path` with MF's video processing enabled (colour conversion and
/// deinterlacing inside the reader, so we can ask for RGB32 / NV12). That's done
/// by the processor, and so is the decoding.
pub fn open_reader(path: &Path) -> Result<IMFSourceReader, String> {
    open_with(path, |attrs| {
        unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }.map_err(ctx("set ENABLE_VIDEO_PROCESSING"))
    })
}

/// Open `path` to be decoded by the graphics card, into its own memory. Gives
/// only what the decoder does: NV12 for all but 10-bit video.
pub fn open_reader_on(path: &Path, card: &IMFDXGIDeviceManager) -> Result<IMFSourceReader, String> {
    open_with(path, |attrs| {
        unsafe { attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, card) }.map_err(ctx("set SOURCE_READER_D3D_MANAGER"))
    })
}

fn open_with(path: &Path, set: impl FnOnce(&IMFAttributes) -> Result<(), String>) -> Result<IMFSourceReader, String> {
    if !path.is_file() {
        return Err(format!("input file not found: {}", path.display()));
    }
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2).map_err(ctx("MFCreateAttributes"))?;
        let attrs = attrs.ok_or("MFCreateAttributes returned nothing")?;
        set(&attrs)?;
        let url = wide(path);
        MFCreateSourceReaderFromURL(windows::core::PCWSTR(url.as_ptr()), &attrs)
            .map_err(|e| super::hr(&format!("open {} with IMFSourceReader", path.display()), e))
    }
}

/// Duration of the presentation in 100 ns units (0 if unknown).
pub fn duration_hns(reader: &IMFSourceReader) -> i64 {
    unsafe {
        reader
            .GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_DURATION)
            .ok()
            .and_then(|pv| u64::try_from(&pv).ok())
            .map(|d| d.min(i64::MAX as u64) as i64)
            .unwrap_or(0)
    }
}

/// Move the reader to `hns` (VT_I8, 100 ns units).
pub fn seek(reader: &IMFSourceReader, hns: i64) -> Result<(), String> {
    let pv = PROPVARIANT::from(hns.max(0));
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pv) }.map_err(ctx("IMFSourceReader::SetCurrentPosition"))
}

/// Ask the reader to deliver the first video stream as `subtype` and return
/// the type it settled on.
pub fn request_video_type(reader: &IMFSourceReader, subtype: &GUID) -> Result<IMFMediaType, String> {
    unsafe {
        let t = MFCreateMediaType().map_err(ctx("MFCreateMediaType"))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(ctx("set major type"))?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype).map_err(ctx("set video subtype"))?;
        reader.SetCurrentMediaType(VIDEO, None, &t).map_err(|e| {
            let why = super::hr("IMFSourceReader::SetCurrentMediaType(video)", e);
            if is_hevc(reader) { format!("{HEVC_HINT} ({why})") } else { why }
        })?;
        reader.GetCurrentMediaType(VIDEO).map_err(ctx("IMFSourceReader::GetCurrentMediaType(video)"))
    }
}

/// What to do about a clip that Windows has no decoder for.
const HEVC_HINT: &str = "Windows can't play this HEVC clip yet. Get the HEVC Video Extensions from the Microsoft Store";

fn is_hevc(reader: &IMFSourceReader) -> bool {
    let subtype = unsafe { reader.GetNativeMediaType(VIDEO, 0).and_then(|t| t.GetGUID(&MF_MT_SUBTYPE)) };
    subtype.is_ok_and(|s| [MFVideoFormat_HEVC, MFVideoFormat_H265, MFVideoFormat_HEVC_ES].contains(&s))
}

pub fn can_play_hevc() -> bool {
    /// Three frames of 256x144.
    const CLIP: &[u8] = include_bytes!("../../assets/hevc-check.mp4");
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let name = format!("pirouette-check-{}-{}.mp4", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    let path = std::env::temp_dir().join(name);
    let plays = std::fs::write(&path, CLIP).is_ok() && thumbnail(&path, 0).is_ok();
    let _ = std::fs::remove_file(&path);
    plays
}

/// Geometry and timing of a decoded video type.
#[derive(Clone, Copy, Debug)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// Signed stride when the type carries one (negative = bottom-up).
    pub stride: Option<i32>,
    pub fps_num: u32,
    pub fps_den: u32,
}

impl VideoInfo {
    pub fn from_type(t: &IMFMediaType) -> Result<Self, String> {
        unsafe {
            let (w, h) = unpack(t.GetUINT64(&MF_MT_FRAME_SIZE).map_err(ctx("read MF_MT_FRAME_SIZE"))?);
            if w == 0 || h == 0 {
                return Err(format!("video has an invalid size {w}x{h}"));
            }
            let (n, d) = t.GetUINT64(&MF_MT_FRAME_RATE).map(unpack).unwrap_or((0, 0));
            let (fps_num, fps_den) = if n == 0 || d == 0 { (30, 1) } else { (n, d) };
            let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok().map(|s| s as i32);
            Ok(Self { width: w, height: h, stride, fps_num, fps_den })
        }
    }

    pub fn frame_duration(&self) -> i64 {
        (HNS_PER_SEC as i128 * self.fps_den as i128 / self.fps_num.max(1) as i128) as i64
    }
}

struct Unlock2D<'a>(&'a IMF2DBuffer);
impl Drop for Unlock2D<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Unlock2D() };
    }
}

pub struct Unlock1D<'a>(pub &'a IMFMediaBuffer);
impl Drop for Unlock1D<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Unlock() };
    }
}

/// The part of a decoded frame that is picture. H.264 works in blocks of 16,
/// so 1080p decodes to 1088 rows; the aperture says how much of that to show.
pub fn visible_size(t: &IMFMediaType, info: &VideoInfo) -> (u32, u32) {
    let mut area = [0u8; size_of::<MFVideoArea>()];
    if unsafe { t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None) }.is_ok() {
        // Offsets (always 0 here in practice), then the size as two i32.
        let at = |i: usize| i32::from_le_bytes([area[i], area[i + 1], area[i + 2], area[i + 3]]);
        let (w, h) = (at(8), at(12));
        if w > 0 && h > 0 && w as u32 <= info.width && h as u32 <= info.height {
            return (w as u32, h as u32);
        }
    }
    (info.width, info.height)
}

/// Run `f` on the bytes of a decoded NV12 sample.
pub fn with_nv12<T>(
    sample: &IMFSample,
    info: &VideoInfo,
    f: impl FnOnce(&[u8], Nv12Layout) -> Result<T, String>,
) -> Result<T, String> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer().map_err(ctx("IMFSample::ConvertToContiguousBuffer"))?;
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        // Plain Lock gives the documented layout: chroma right after the
        // luma's full (padded) height, whatever kind of buffer it is.
        buffer.Lock(&mut p, None, Some(&mut len)).map_err(ctx("IMFMediaBuffer::Lock"))?;
        let _unlock = Unlock1D(&buffer);
        if p.is_null() {
            return Err("IMFMediaBuffer::Lock returned a null pointer".into());
        }
        // The buffer itself is the best witness for its row length; the type
        // may describe the decoder's own layout instead.
        let (rows, len) = (info.height as usize, len as usize);
        let pitch = if len * 2 % (rows * 3) == 0 && len * 2 / (rows * 3) >= info.width as usize {
            len * 2 / (rows * 3)
        } else {
            info.stride.filter(|s| *s > 0).map_or(info.width as usize, |s| s as usize)
        };
        f(std::slice::from_raw_parts(p, len), Nv12Layout { pitch, rows })
    }
}

/// What a decoded frame looks like in memory.
#[derive(Clone, Copy, Debug)]
enum Pixels {
    /// `width` x `height`: the visible part, without the decoder's padding.
    Nv12 { width: u32, height: u32, yuv: Yuv },
    Rgb32,
}

impl Pixels {
    fn from_type(t: &IMFMediaType, info: &VideoInfo) -> Self {
        if unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.ok() != Some(MFVideoFormat_NV12) {
            return Self::Rgb32;
        }
        let (width, height) = visible_size(t, info);
        let value = |key| unsafe { t.GetUINT32(key) }.unwrap_or(0) as i32;
        let bt601 = match value(&MF_MT_YUV_MATRIX) {
            v if v == MFVideoTransferMatrix_BT601.0 => true,
            v if v == MFVideoTransferMatrix_BT709.0 => false,
            // Not said: the usual convention.
            _ => height <= 576,
        };
        let full_range = value(&MF_MT_VIDEO_NOMINAL_RANGE) == MFNominalRange_0_255.0;
        Self::Nv12 { width, height, yuv: Yuv { bt601, full_range } }
    }
}

/// Convert a decoded sample to (scaled) straight RGBA.
fn sample_to_rgba(sample: &IMFSample, info: &VideoInfo, pixels: Pixels, max_width: u32) -> Result<Rgba, String> {
    match pixels {
        Pixels::Nv12 { width, height, yuv } => nv12_sample_to_rgba(sample, info, (width, height), yuv, max_width),
        Pixels::Rgb32 => rgb32_sample_to_rgba(sample, info, max_width),
    }
}

fn nv12_sample_to_rgba(
    sample: &IMFSample,
    info: &VideoInfo,
    (w, h): (u32, u32),
    yuv: Yuv,
    max_width: u32,
) -> Result<Rgba, String> {
    let (dw, dh) = pure::target_size(w, h, max_width);
    let pixels = with_nv12(sample, info, |src, layout| pure::nv12_to_rgba_scaled(src, layout, (w, h), (dw, dh), yuv))?;
    Ok(Rgba { width: dw, height: dh, pixels })
}

fn rgb32_sample_to_rgba(sample: &IMFSample, info: &VideoInfo, max_width: u32) -> Result<Rgba, String> {
    let (w, h) = (info.width, info.height);
    let (dw, dh) = pure::target_size(w, h, max_width);
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer().map_err(ctx("IMFSample::ConvertToContiguousBuffer"))?;
        let pixels = if let Ok(b2d) = buffer.cast::<IMF2DBuffer>() {
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut pitch = 0i32;
            b2d.Lock2D(&mut p, &mut pitch).map_err(ctx("IMF2DBuffer::Lock2D"))?;
            let _unlock = Unlock2D(&b2d);
            if p.is_null() || pitch == 0 {
                return Err("IMF2DBuffer::Lock2D returned an empty buffer".into());
            }
            // Lock2D points at the TOP row; a negative pitch means the rows
            // below it sit at lower addresses. Rebase to the lowest address.
            let span = pitch.unsigned_abs() as usize * (h as usize - 1) + w as usize * 4;
            let base = if pitch < 0 { p.offset(pitch as isize * (h as isize - 1)) } else { p };
            pure::bgra_to_rgba_scaled(std::slice::from_raw_parts(base, span), pitch, w, h, dw, dh)?
        } else {
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut p, None, Some(&mut len)).map_err(ctx("IMFMediaBuffer::Lock"))?;
            let _unlock = Unlock1D(&buffer);
            if p.is_null() {
                return Err("IMFMediaBuffer::Lock returned a null pointer".into());
            }
            // RGB frames are bottom-up (DIB convention) unless told otherwise.
            let stride = info.stride.unwrap_or(-(w as i32 * 4));
            pure::bgra_to_rgba_scaled(std::slice::from_raw_parts(p, len as usize), stride, w, h, dw, dh)?
        };
        Ok(Rgba { width: dw, height: dh, pixels })
    }
}

/// An open video stream with seek and sequential reads.
pub struct VideoReader {
    // Drop order matters: the reader must go before MF shuts down.
    reader: IMFSourceReader,
    info: VideoInfo,
    pixels: Pixels,
    max_width: u32,
    duration: i64,
    path: PathBuf,
    /// When the last frame that was read is shown.
    at: i64,
    /// Set while the graphics card does the work.
    card: Option<Card>,
    /// Why it doesn't, if it was meant to.
    why_not: Option<String>,
    _mf: MfGuard,
}

/// The graphics card, at work for one reader.
struct Card {
    gpu: Gpu,
    /// With the size of its pictures.
    viewer: Option<(Viewer, (u32, u32))>,
}

/// Most frames `frame_at` will decode and discard looking for its target.
const MAX_SKIPPED_FRAMES: usize = 4000;

impl VideoReader {
    pub fn open(path: &Path, max_width: u32) -> Result<Self, String> {
        Self::open_with(path, max_width, None)
    }

    /// Decode and scale on the graphics card, or without it if it can't.
    pub fn open_on_card(path: &Path, max_width: u32) -> Result<Self, String> {
        Self::open_on(path, max_width, D3D_DRIVER_TYPE_HARDWARE).or_else(|why| {
            let mut r = Self::open(path, max_width)?;
            r.why_not = Some(why);
            Ok(r)
        })
    }

    fn open_on(path: &Path, max_width: u32, kind: D3D_DRIVER_TYPE) -> Result<Self, String> {
        ensure_com();
        let mf = MfGuard::acquire()?;
        let mut r = Self::open_with(path, max_width, Some(Gpu::open(kind)?))?;
        drop(mf);
        // Some things only fail once there's a picture to make.
        let Some((_, _, s)) = r.read()? else { return Err("no video frame".into()) };
        r.view(&s)?;
        seek(&r.reader, 0)?;
        Ok(r)
    }

    fn open_with(path: &Path, max_width: u32, gpu: Option<Gpu>) -> Result<Self, String> {
        ensure_com();
        let mf = MfGuard::acquire()?;
        let reader = match &gpu {
            Some(gpu) => open_reader_on(path, &gpu.manager)?,
            None => open_reader(path)?,
        };
        unsafe {
            reader.SetStreamSelection(ALL, false).map_err(ctx("deselect all streams"))?;
            reader
                .SetStreamSelection(VIDEO, true)
                .map_err(|e| super::hr(&format!("select the video stream (is there one in {}?)", path.display()), e))?;
        }
        let t = request_video_type(&reader, &MFVideoFormat_NV12)
            .or_else(|e| if gpu.is_some() { Err(e) } else { request_video_type(&reader, &MFVideoFormat_RGB32) })?;
        let info = VideoInfo::from_type(&t)?;
        let pixels = Pixels::from_type(&t, &info);
        let duration = duration_hns(&reader);
        let card = gpu.map(|gpu| Card { gpu, viewer: None });
        Ok(Self { reader, info, pixels, max_width, duration, path: path.into(), at: 0, card, why_not: None, _mf: mf })
    }

    pub fn set_max_width(&mut self, max_width: u32) {
        self.max_width = max_width;
    }

    pub fn duration_secs(&self) -> f64 {
        pure::hns_to_secs(self.duration)
    }

    /// Next decoded frame as (time, duration in 100 ns), skipping gaps. None at end of stream.
    fn read(&mut self) -> Result<Option<(i64, i64, IMFSample)>, String> {
        loop {
            let (mut flags, mut ts) = (0u32, 0i64);
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.reader
                    .ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
                    .map_err(ctx("IMFSourceReader::ReadSample(video)"))?;
            }
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err("IMFSourceReader::ReadSample(video) reported a stream error".into());
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                let t = unsafe { self.reader.GetCurrentMediaType(VIDEO) }.map_err(ctx("GetCurrentMediaType after type change"))?;
                self.info = VideoInfo::from_type(&t)?;
                self.pixels = Pixels::from_type(&t, &self.info);
                if let Some(card) = self.card.as_mut() {
                    card.viewer = None;
                }
            }
            if let Some(s) = sample {
                let t = unsafe { s.GetSampleTime() }.unwrap_or(ts);
                let d = unsafe { s.GetSampleDuration() }.ok().filter(|d| *d > 0).unwrap_or_else(|| self.info.frame_duration());
                self.at = t;
                return Ok(Some((t, d, s)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }

    fn convert(&self, sample: &IMFSample) -> Result<Rgba, String> {
        sample_to_rgba(sample, &self.info, self.pixels, self.max_width)
    }

    /// Whether the graphics card does the work, or why it doesn't if it was
    /// meant to.
    pub fn how(&self) -> Result<(), &str> {
        if self.card.is_some() { Ok(()) } else { Err(self.why_not.as_deref().unwrap_or("not asked to")) }
    }

    /// A picture for the window.
    fn view(&mut self, sample: &IMFSample) -> Result<Bgra, String> {
        let Some(card) = self.card.as_mut() else { return Ok(self.convert(sample)?.into()) };
        let Pixels::Nv12 { width, height, yuv } = self.pixels else { return Err("the graphics card gave no NV12".into()) };
        let size = pure::target_size(width, height, self.max_width);
        if card.viewer.as_ref().is_none_or(|(_, s)| *s != size) {
            card.viewer = Some((Viewer::new(&card.gpu, &self.info, yuv, size)?, size));
        }
        let Some((viewer, _)) = card.viewer.as_mut() else { unreachable!() };
        viewer.view(sample, &self.info, (width, height))
    }

    /// The graphics card stopped working (a driver update does that): go on
    /// without it. If it wasn't in use, `why` is the caller's to report.
    fn leave_card(&mut self, why: String) -> Result<(), String> {
        if self.card.is_none() {
            return Err(why);
        }
        let mut new = Self::open(&self.path, self.max_width)?;
        (new.at, new.why_not) = (self.at, Some(why));
        *self = new;
        Ok(())
    }

    /// The picture on screen at `secs`.
    pub fn frame_at(&mut self, secs: f64) -> Result<Bgra, String> {
        ensure_com();
        let mut target = pure::secs_to_hns(secs);
        if self.duration > 0 {
            target = target.min(self.duration - 1).max(0);
        }
        match self.sample_at(target).and_then(|s| self.view(&s)) {
            Err(why) => {
                self.leave_card(why)?;
                let s = self.sample_at(target)?;
                self.view(&s)
            }
            done => done,
        }
    }

    /// The frame on screen at `target`.
    fn sample_at(&mut self, target: i64) -> Result<IMFSample, String> {
        seek(&self.reader, target)?;
        let mut last: Option<IMFSample> = None;
        for _ in 0..MAX_SKIPPED_FRAMES {
            match self.read()? {
                None => break,
                Some((t, d, s)) => {
                    if t + d > target {
                        return Ok(s);
                    }
                    last = Some(s);
                }
            }
        }
        last.ok_or_else(|| format!("no video frame at {:.3}s", pure::hns_to_secs(target)))
    }

    /// The next frame's time in seconds, and its picture if `want` says so
    /// for that time. None at the end.
    pub fn next_frame(&mut self, want: impl FnOnce(f64) -> bool) -> Result<Option<(f64, Option<Bgra>)>, String> {
        ensure_com();
        let next = match self.read() {
            Err(why) => {
                let last = self.at;
                self.leave_card(why)?;
                self.sample_at(last)?;
                self.read()?
            }
            Ok(next) => next,
        };
        let Some((at, _, s)) = next else { return Ok(None) };
        let t = pure::hns_to_secs(at);
        if !want(t) {
            return Ok(Some((t, None)));
        }
        let picture = match self.view(&s) {
            Err(why) => {
                self.leave_card(why)?;
                let s = self.sample_at(at)?;
                self.view(&s)?
            }
            Ok(p) => p,
        };
        Ok(Some((t, Some(picture))))
    }

    /// First frame delivered after seeking near `secs` (no pre-roll skipping).
    fn first_frame_near(&mut self, secs: f64) -> Result<Rgba, String> {
        seek(&self.reader, pure::secs_to_hns(secs))?;
        match self.read()? {
            Some((_, _, s)) => self.convert(&s),
            None => Err("no video frame after seeking".into()),
        }
    }
}

/// A frame about one second in (or the first frame of a shorter clip).
pub fn thumbnail(path: &Path, max_width: u32) -> Result<Rgba, String> {
    let mut r = VideoReader::open(path, max_width)?;
    if r.duration > 3 * HNS_PER_SEC / 2 {
        if let Ok(img) = r.first_frame_near(1.0) {
            return Ok(img);
        }
    }
    r.first_frame_near(0.0).map_err(|e| format!("thumbnail of {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    fn far(a: &Bgra, b: &Bgra) -> f64 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        let sum: u64 = a.pixels.iter().zip(&b.pixels).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        sum as f64 / a.pixels.len() as f64
    }

    /// Windows' software graphics card stands in for a real one. Then it's
    /// taken away in the middle of the clip.
    #[test]
    fn the_card_shows_the_same_frames_and_can_be_lost() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/quarters.mp4");
        let mut card = match VideoReader::open_on(&path, 640, D3D_DRIVER_TYPE_WARP) {
            Ok(r) => r,
            Err(e) => return eprintln!("SKIPPED, the software graphics can't play clips: {e}"),
        };
        let mut plain = VideoReader::open(&path, 640).unwrap();
        assert!(card.how().is_ok() && plain.how().is_err());
        for t in [0.0, 0.5, 0.2] {
            let d = far(&card.frame_at(t).unwrap(), &plain.frame_at(t).unwrap());
            assert!(d < 4.0, "{t}: {d} away");
        }
        let mut n = 0;
        loop {
            if n == 5 {
                card.leave_card("taken away".into()).unwrap();
                card.sample_at(card.at).unwrap();
            }
            let (a, b) = (card.next_frame(|_| true).unwrap(), plain.next_frame(|_| true).unwrap());
            let (Some((t, Some(a))), Some((u, Some(b)))) = (&a, &b) else {
                assert!(a.is_none() && b.is_none());
                break;
            };
            assert_eq!(t, u);
            let d = far(a, b);
            assert!(d < 4.0, "{t}: {d} away");
            n += 1;
        }
        assert!(n > 10, "{n} frames");
        assert_eq!(card.how(), Err("taken away"));
    }
}
