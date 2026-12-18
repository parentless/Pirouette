//! Thumbnails and the editor preview: an IMFSourceReader that decodes the
//! first video stream to RGB32 and a CPU box-filter downscale to RGBA.

use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, Interface};

use super::{MfGuard, ctx, ensure_com, unpack, wide};
use crate::Rgba;
use crate::pure::{self, HNS_PER_SEC};

pub const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
pub const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
pub const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
pub const MEDIA_SOURCE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

/// Open `path` with MF's video processing enabled (colour conversion and
/// deinterlacing inside the reader, so we can ask for RGB32 / NV12).
pub fn open_reader(path: &Path) -> Result<IMFSourceReader, String> {
    if !path.is_file() {
        return Err(format!("input file not found: {}", path.display()));
    }
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2).map_err(ctx("MFCreateAttributes"))?;
        let attrs = attrs.ok_or("MFCreateAttributes returned nothing")?;
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).map_err(ctx("set ENABLE_VIDEO_PROCESSING"))?;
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
        reader
            .SetCurrentMediaType(VIDEO, None, &t)
            .map_err(ctx("IMFSourceReader::SetCurrentMediaType(video)"))?;
        reader.GetCurrentMediaType(VIDEO).map_err(ctx("IMFSourceReader::GetCurrentMediaType(video)"))
    }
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

struct Unlock1D<'a>(&'a IMFMediaBuffer);
impl Drop for Unlock1D<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Unlock() };
    }
}

/// Convert a decoded RGB32 sample to (scaled) straight RGBA.
fn sample_to_rgba(sample: &IMFSample, info: &VideoInfo, max_width: u32) -> Result<Rgba, String> {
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

/// An open video stream (RGB32) with seek and sequential reads.
pub struct VideoReader {
    // Drop order matters: the reader must go before MF shuts down.
    reader: IMFSourceReader,
    info: VideoInfo,
    max_width: u32,
    duration: i64,
    _mf: MfGuard,
}

/// Most frames `frame_at` will decode and discard looking for its target.
const MAX_SKIPPED_FRAMES: usize = 4000;

impl VideoReader {
    pub fn open(path: &Path, max_width: u32) -> Result<Self, String> {
        ensure_com();
        let mf = MfGuard::acquire()?;
        let reader = open_reader(path)?;
        unsafe {
            reader.SetStreamSelection(ALL, false).map_err(ctx("deselect all streams"))?;
            reader
                .SetStreamSelection(VIDEO, true)
                .map_err(|e| super::hr(&format!("select the video stream (is there one in {}?)", path.display()), e))?;
        }
        let t = request_video_type(&reader, &MFVideoFormat_RGB32)?;
        let info = VideoInfo::from_type(&t)?;
        let duration = duration_hns(&reader);
        Ok(Self { reader, info, max_width, duration, _mf: mf })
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
            }
            if let Some(s) = sample {
                let t = unsafe { s.GetSampleTime() }.unwrap_or(ts);
                let d = unsafe { s.GetSampleDuration() }.ok().filter(|d| *d > 0).unwrap_or_else(|| self.info.frame_duration());
                return Ok(Some((t, d, s)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }

    /// The frame on screen at `secs`.
    pub fn frame_at(&mut self, secs: f64) -> Result<Rgba, String> {
        ensure_com();
        let mut target = pure::secs_to_hns(secs);
        if self.duration > 0 {
            target = target.min(self.duration - 1).max(0);
        }
        seek(&self.reader, target)?;
        let mut last: Option<IMFSample> = None;
        for _ in 0..MAX_SKIPPED_FRAMES {
            match self.read()? {
                None => break,
                Some((t, d, s)) => {
                    if t + d > target {
                        return sample_to_rgba(&s, &self.info, self.max_width);
                    }
                    last = Some(s);
                }
            }
        }
        match last {
            Some(s) => sample_to_rgba(&s, &self.info, self.max_width),
            None => Err(format!("no video frame at {secs:.3}s")),
        }
    }

    /// The next frame and its time in seconds, or None at the end.
    pub fn next_frame(&mut self) -> Result<Option<(f64, Rgba)>, String> {
        ensure_com();
        match self.read()? {
            None => Ok(None),
            Some((t, _, s)) => Ok(Some((pure::hns_to_secs(t), sample_to_rgba(&s, &self.info, self.max_width)?))),
        }
    }

    /// First frame delivered after seeking near `secs` (no pre-roll skipping).
    fn first_frame_near(&mut self, secs: f64) -> Result<Rgba, String> {
        seek(&self.reader, pure::secs_to_hns(secs))?;
        match self.read()? {
            Some((_, _, s)) => sample_to_rgba(&s, &self.info, self.max_width),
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
