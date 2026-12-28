//! Re-encode a clip (trimmed) to H.264 + AAC: IMFSourceReader (decode) ->
//! IMFSinkWriter (MPEG-4). All of it on the graphics card if possible, see
//! `Way`.
//!
//! Decoded frames are copied into pictures of our own on the way. The decoder
//! announces a new format with its first frame (1080p comes out as 1088 rows
//! plus a note on which part to show), which an encoder that's already set up
//! can't follow. The copy leaves out the padding, and makes the picture
//! smaller when the bitrate is too low for the full size.

use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use super::gpu::{Fitter, Gpu};
use super::reader::{self, AUDIO, Unlock1D, VIDEO, VideoInfo};
use super::{MfGuard, ctx, ensure_com, hr, pack, wide};
use crate::pure::{self, HNS_PER_SEC, Shape, Thin, Window};
use crate::{CompressJob, Compressed};

/// How an attempt failed.
enum Fail {
    Cancelled,
    /// Retrying will not help (bad input, bad arguments).
    Fatal(String),
    /// The encoder/writer side failed; try the next encoder.
    Retry(String),
}

impl Fail {
    fn src(what: &'static str) -> impl FnOnce(windows::core::Error) -> Fail {
        move |e| Fail::Fatal(hr(what, e))
    }
    fn sink(what: &'static str) -> impl FnOnce(windows::core::Error) -> Fail {
        move |e| Fail::Retry(hr(what, e))
    }
}

/// Who does the work, fastest first. Each is there for when the one before
/// fails: drivers differ, and a clip that compresses slowly beats an error.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    /// The graphics card, start to finish.
    Card,
    /// The processor decodes, the graphics card encodes.
    Hardware,
    /// The processor, start to finish.
    Software,
}

impl Way {
    fn name(self) -> &'static str {
        match self {
            Way::Card => "all on the graphics card",
            Way::Hardware => "encoding on the graphics card",
            Way::Software => "all on the processor",
        }
    }
}

pub fn compress(job: &CompressJob, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<Compressed, String> {
    ensure_com();
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    if job.input == job.output {
        return Err("compress: input and output are the same file".into());
    }
    if !job.input.is_file() {
        return Err(format!("compress: input file not found: {}", job.input.display()));
    }
    if let Some(dir) = job.output.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|e| format!("compress: can't create {}: {e}", dir.display()))?;
        }
    }
    let _mf = MfGuard::acquire()?;

    // Another way starts over, but the bar doesn't go back.
    let furthest = Cell::new(0.0);
    let progress = |p: f32| {
        if p > furthest.get() {
            furthest.set(p);
            progress(p);
        }
    };
    let mut failed = String::new();
    for way in [Way::Card, Way::Hardware, Way::Software] {
        let began = Instant::now();
        let result = attempt(job, way, &progress, cancel);
        if result.is_err() {
            // The writer is gone by now (dropped inside `attempt`).
            remove_partial(&job.output);
        }
        let why = match result {
            Ok((size, what)) => {
                progress(1.0);
                let took = began.elapsed().as_secs_f64();
                return Ok(Compressed { size, how: format!("{}, {what}, in {took:.1} s{failed}", way.name()) });
            }
            Err(Fail::Cancelled) => return Err("cancelled".into()),
            // On the card, a clip it can't read may still work without.
            Err(Fail::Fatal(m)) if way != Way::Card => return Err(m + &failed),
            Err(Fail::Fatal(m) | Fail::Retry(m)) => m,
        };
        if way == Way::Software {
            return Err(why + &failed);
        }
        failed += &format!("\n  failed {}: {why}", way.name());
    }
    Err("compress: no encoder available".into())
}

fn remove_partial(path: &Path) {
    // Retry briefly: the file handle can linger a moment after release.
    for _ in 0..5 {
        match std::fs::remove_file(path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

struct Range {
    start: i64,
    end: i64,
}

/// One input stream and its position in the interleave.
struct Track {
    is_video: bool,
    /// Index of this stream in the sink writer.
    sink_index: u32,
    done: bool,
    /// Next sample to write (already trimmed and retimed), with its source time.
    pending: Option<(i64, i64, IMFSample)>, // (output time, source time, sample)
    rate: u32,
    block_align: u32,
    /// How the decoder lays out the pending video frame.
    layout: Option<VideoInfo>,
    /// The visible part of it.
    visible: (u32, u32),
    /// Which video frames to keep.
    thin: Thin,
}

impl Track {
    fn new(is_video: bool) -> Self {
        Self {
            is_video,
            sink_index: 0,
            done: false,
            pending: None,
            rate: 0,
            block_align: 0,
            layout: None,
            visible: (0, 0),
            thin: Thin::new(1, 0),
        }
    }

    fn set_layout(&mut self, t: &IMFMediaType) -> Result<(), Fail> {
        let info = VideoInfo::from_type(t).map_err(Fail::Fatal)?;
        self.visible = reader::visible_size(t, &info);
        self.layout = Some(info);
        Ok(())
    }
}

/// The file's size, and what there is to say about how it was made.
fn attempt(job: &CompressJob, way: Way, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<(u64, String), Fail> {
    let gpu = match way {
        Way::Card | Way::Hardware => Some(Gpu::open(D3D_DRIVER_TYPE_HARDWARE).map_err(Fail::Retry)?),
        Way::Software => None,
    };
    let reader = match &gpu {
        Some(gpu) if way == Way::Card => reader::open_reader_on(&job.input, &gpu.manager),
        _ => reader::open_reader(&job.input),
    }
    .map_err(Fail::Fatal)?;
    unsafe {
        reader.SetStreamSelection(reader::ALL, false).map_err(Fail::src("deselect all streams"))?;
        reader.SetStreamSelection(VIDEO, true).map_err(Fail::src("select the video stream (does the clip have one?)"))?;
    }
    let vtype = reader::request_video_type(&reader, &MFVideoFormat_NV12).map_err(Fail::Fatal)?;
    let mut video = Track::new(true);
    video.set_layout(&vtype)?;

    // Audio: first track to 48 kHz stereo PCM if possible, else whatever PCM the reader offers.
    let has_audio = unsafe { reader.GetNativeMediaType(AUDIO, 0) }.is_ok();
    let atype = if has_audio {
        unsafe { reader.SetStreamSelection(AUDIO, true) }.map_err(Fail::src("select the audio stream"))?;
        Some(request_pcm(&reader).map_err(Fail::Fatal)?)
    } else {
        None
    };

    // Range.
    let duration = reader::duration_hns(&reader);
    let start = pure::secs_to_hns(job.start);
    let mut end = if job.end.is_finite() && job.end > 0.0 { pure::secs_to_hns(job.end) } else { i64::MAX };
    if duration > 0 {
        end = end.min(duration);
    }
    if end == i64::MAX {
        return Err(Fail::Fatal("compress: the clip's duration is unknown and no end time was given".into()));
    }
    if end <= start {
        return Err(Fail::Fatal(format!("compress: empty range {:.3}s..{:.3}s", job.start, pure::hns_to_secs(end))));
    }
    let range = Range { start, end };

    if start > 0 {
        reader::seek(&reader, start).map_err(Fail::Fatal)?;
    }

    // The real picture size is only certain once the first frame is out.
    fill(&reader, &mut video, &range)?;
    let source = video.layout.filter(|_| video.pending.is_some());
    let Some(source) = source else {
        return Err(Fail::Fatal("compress: no video frames in the selected range".into()));
    };
    let vtype = unsafe { reader.GetCurrentMediaType(VIDEO) }.map_err(Fail::src("IMFSourceReader::GetCurrentMediaType(video)"))?;
    let (width, height) = video.visible;
    let fps = source.fps_num as f64 / source.fps_den as f64;
    let shape = pure::shape_for(width, height, fps, pure::clamp_video_bps(job.video_bps));
    if !pure::is_encodable(shape.width, shape.height) {
        return Err(Fail::Fatal(format!("a {width}x{height} video is too small to be H.264 encoded")));
    }
    video.thin = Thin::new(shape.every, source.frame_duration());
    if let Some((out_t, _, _)) = video.pending {
        video.thin.keep(out_t);
    }

    // Output.
    let _ = std::fs::remove_file(&job.output);
    let picture = picture_type(&vtype, &source, video.visible, shape)?;
    let sink = Sink::create(job, way, gpu.as_ref(), &picture, &source, shape, atype.as_ref())?;
    let mut pictures = match &gpu {
        Some(gpu) if way == Way::Card => {
            Pictures::OnCard(Fitter::new(gpu, &source, &picture, (shape.width, shape.height)).map_err(Fail::Retry)?)
        }
        _ => Pictures::InMemory(Queue::new(pure::nv12_size(shape.width, shape.height))),
    };

    video.sink_index = sink.video_index;
    let mut tracks = vec![video];
    if let (Some(a), Some(idx)) = (atype.as_ref(), sink.audio_index) {
        let (rate, ch, bits) = pcm_format(a);
        tracks.push(Track { sink_index: idx, rate, block_align: (ch * bits / 8).max(1), ..Track::new(false) });
    }

    let pump = pump(&reader, &sink.writer, &mut tracks, &range, shape, &mut pictures, progress, cancel);
    // Always finalize once writing began (flushes the encoders, closes the file).
    let fin = unsafe { sink.writer.Finalize() };
    let frames = pump?;
    fin.map_err(Fail::sink("IMFSinkWriter::Finalize"))?;
    if frames == 0 {
        return Err(Fail::Fatal("compress: no video frames in the selected range".into()));
    }
    let mut what = format!("{frames} frames of {}x{}, encoder: {}", shape.width, shape.height, sink.encoder());
    if matches!(&pictures, Pictures::OnCard(f) if f.uploaded() > 0) {
        what += ", decoded on the processor";
    }
    drop(sink);
    drop(reader);
    let size = std::fs::metadata(&job.output).map(|m| m.len()).map_err(|e| Fail::Fatal(format!("compress: can't read the output size: {e}")))?;
    Ok((size, what))
}

/// The frames as we hand them to the encoder: NV12 without padding.
fn picture_type(source: &IMFMediaType, info: &VideoInfo, visible: (u32, u32), shape: Shape) -> Result<IMFMediaType, Fail> {
    let Shape { width, height, every } = shape;
    unsafe {
        let t = MFCreateMediaType().map_err(Fail::src("MFCreateMediaType"))?;
        let set = |key, v| t.SetUINT32(key, v).map_err(Fail::src("describe the picture"));
        let set2 = |key, a, b| t.SetUINT64(key, pack(a, b)).map_err(Fail::src("describe the picture"));
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(Fail::src("describe the picture"))?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(Fail::src("describe the picture"))?;
        set2(&MF_MT_FRAME_SIZE, width, height)?;
        set2(&MF_MT_FRAME_RATE, info.fps_num, info.fps_den.saturating_mul(every))?;
        set2(&MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
        set(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        set(&MF_MT_DEFAULT_STRIDE, width)?;
        set(&MF_MT_SAMPLE_SIZE, pure::nv12_size(width, height) as u32)?;
        set(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
        set(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        // Keep the source's colour description if it has one.
        for key in [&MF_MT_VIDEO_PRIMARIES, &MF_MT_TRANSFER_FUNCTION, &MF_MT_YUV_MATRIX, &MF_MT_VIDEO_NOMINAL_RANGE] {
            if let Ok(v) = source.GetUINT32(key) {
                set(key, v)?;
            }
        }
        // Players guess the colours by size when a video doesn't say, and the
        // size may be about to change.
        if (width, height) != visible && t.GetUINT32(&MF_MT_YUV_MATRIX).is_err() {
            let matrix = if visible.1 <= 576 { MFVideoTransferMatrix_BT601 } else { MFVideoTransferMatrix_BT709 };
            set(&MF_MT_YUV_MATRIX, matrix.0 as u32)?;
        }
        Ok(t)
    }
}

/// Where the encoder's pictures are made.
enum Pictures {
    OnCard(Fitter),
    InMemory(Queue),
}

impl Pictures {
    /// A copy of a decoded frame as `picture_type` describes it. Waits if the
    /// encoder is far behind.
    fn next(
        &mut self,
        sample: &IMFSample,
        track: &Track,
        shape: Shape,
        at: i64,
        writer: &IMFSinkWriter,
        cancel: &AtomicBool,
    ) -> Result<IMFSample, Fail> {
        let info = track.layout.as_ref().ok_or_else(|| Fail::Fatal("a frame came without a format".into()))?;
        let new = match self {
            Pictures::InMemory(queue) => {
                let new = picture_in_memory(sample, info, track.visible, shape)?;
                queue.wait(writer, track.sink_index, cancel);
                new
            }
            Pictures::OnCard(fitter) => {
                let began = Instant::now();
                loop {
                    if let Some(new) = fitter.fit(sample, info, track.visible).map_err(Fail::Retry)? {
                        break new;
                    }
                    if cancel.load(Ordering::Relaxed) {
                        return Err(Fail::Cancelled);
                    }
                    if began.elapsed() > Duration::from_secs(10) {
                        return Err(Fail::Retry("the encoder stalled for 10 s".into()));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        };
        let lasts = track.thin.duration().or(unsafe { sample.GetSampleDuration() }.ok().filter(|d| *d > 0));
        unsafe {
            new.SetSampleTime(at).map_err(Fail::src("IMFSample::SetSampleTime"))?;
            new.SetSampleDuration(lasts.unwrap_or_else(|| info.frame_duration())).map_err(Fail::src("IMFSample::SetSampleDuration(video)"))?;
        }
        Ok(new)
    }
}

fn picture_in_memory(sample: &IMFSample, info: &VideoInfo, visible: (u32, u32), shape: Shape) -> Result<IMFSample, Fail> {
    let size = pure::nv12_size(shape.width, shape.height);
    unsafe {
        let buffer = MFCreateMemoryBuffer(size as u32).map_err(Fail::src("MFCreateMemoryBuffer(video)"))?;
        {
            let mut p = std::ptr::null_mut::<u8>();
            buffer.Lock(&mut p, None, None).map_err(Fail::src("IMFMediaBuffer::Lock(new video)"))?;
            let _unlock = Unlock1D(&buffer);
            if p.is_null() {
                return Err(Fail::Fatal("IMFMediaBuffer::Lock returned a null pointer".into()));
            }
            // A buffer of `size` bytes, all of them written below. Zeroed first,
            // because a slice mustn't point at uninitialised memory.
            std::ptr::write_bytes(p, 0, size);
            let out = std::slice::from_raw_parts_mut(p, size);
            reader::with_nv12(sample, info, |src, layout| {
                pure::nv12_fit(src, layout, visible, (shape.width, shape.height), out)
            })
            .map_err(Fail::Fatal)?;
        }
        buffer.SetCurrentLength(size as u32).map_err(Fail::src("IMFMediaBuffer::SetCurrentLength(video)"))?;
        let new = MFCreateSample().map_err(Fail::src("MFCreateSample(video)"))?;
        new.AddBuffer(&buffer).map_err(Fail::src("IMFSample::AddBuffer(video)"))?;
        Ok(new)
    }
}

fn pcm_format(t: &IMFMediaType) -> (u32, u32, u32) {
    unsafe {
        (
            t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(48_000),
            t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2),
            t.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(16),
        )
    }
}

/// Ask for 16-bit 48 kHz stereo PCM; if the reader can't convert that far,
/// take plain 16-bit PCM and let the sink writer convert.
fn request_pcm(reader: &windows::Win32::Media::MediaFoundation::IMFSourceReader) -> Result<IMFMediaType, String> {
    unsafe {
        let mut last = String::new();
        for full in [true, false] {
            let t = MFCreateMediaType().map_err(ctx("MFCreateMediaType"))?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(ctx("set audio major type"))?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(ctx("set PCM subtype"))?;
            t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(ctx("set audio bits"))?;
            if full {
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).map_err(ctx("set audio rate"))?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(ctx("set audio channels"))?;
            }
            match reader.SetCurrentMediaType(AUDIO, None, &t) {
                Ok(()) => return reader.GetCurrentMediaType(AUDIO).map_err(ctx("IMFSourceReader::GetCurrentMediaType(audio)")),
                Err(e) => last = hr("IMFSourceReader::SetCurrentMediaType(audio PCM)", e),
            }
        }
        Err(format!("can't decode the audio track to PCM: {last}"))
    }
}

struct Sink {
    writer: IMFSinkWriter,
    video_index: u32,
    audio_index: Option<u32>,
}

impl Sink {
    fn create(
        job: &CompressJob,
        way: Way,
        gpu: Option<&Gpu>,
        vtype: &IMFMediaType,
        vinfo: &VideoInfo,
        shape: Shape,
        atype: Option<&IMFMediaType>,
    ) -> Result<Self, Fail> {
        let writer = Self::open_writer(job, gpu).map_err(Fail::Retry)?;
        let kind = if gpu.is_some() { "hardware" } else { "software" };
        let name = |e: windows::core::Error, what: &str| Fail::Retry(format!("{kind} encoder: {}", hr(what, e)));

        unsafe {
            // Video out: H.264 High, same size and rate as the frames going in.
            let out = MFCreateMediaType().map_err(|e| name(e, "MFCreateMediaType"))?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| name(e, "set video major"))?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| name(e, "set H264 subtype"))?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, pure::clamp_video_bps(job.video_bps)).map_err(|e| name(e, "set bitrate"))?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, pack(shape.width, shape.height)).map_err(|e| name(e, "set frame size"))?;
            let (fps_num, fps_den) = (vinfo.fps_num, vinfo.fps_den.saturating_mul(shape.every));
            out.SetUINT64(&MF_MT_FRAME_RATE, pack(fps_num, fps_den)).map_err(|e| name(e, "set frame rate"))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1)).map_err(|e| name(e, "set pixel aspect"))?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(|e| name(e, "set interlace"))?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32).map_err(|e| name(e, "set profile"))?;
            for key in [&MF_MT_VIDEO_PRIMARIES, &MF_MT_TRANSFER_FUNCTION, &MF_MT_YUV_MATRIX, &MF_MT_VIDEO_NOMINAL_RANGE] {
                if let Ok(v) = vtype.GetUINT32(key) {
                    let _ = out.SetUINT32(key, v);
                }
            }
            let video_index = writer.AddStream(&out).map_err(|e| name(e, "IMFSinkWriter::AddStream(video)"))?;

            // Encoder knobs ride along as attributes on the input type call.
            let params = Self::codec_params(job, way, fps_num, fps_den);
            let with_params = match &params {
                Some(p) => writer.SetInputMediaType(video_index, vtype, p),
                None => writer.SetInputMediaType(video_index, vtype, None::<&IMFAttributes>),
            };
            if with_params.is_err() {
                // Some encoders refuse unknown knobs: retry plain (the output
                // type's average bitrate still applies).
                writer
                    .SetInputMediaType(video_index, vtype, None::<&IMFAttributes>)
                    .map_err(|e| name(e, "IMFSinkWriter::SetInputMediaType(video)"))?;
            }

            let audio_index = match atype {
                None => None,
                Some(a) => {
                    let (rate, ch, _) = pcm_format(a);
                    let out_rate = if rate == 44_100 { 44_100 } else { 48_000 };
                    let out_ch = ch.clamp(1, 2);
                    let bps = if out_ch == 1 { 96_000 } else { pure::snap_audio_bps(job.audio_bps) };
                    let aout = MFCreateMediaType().map_err(|e| name(e, "MFCreateMediaType"))?;
                    aout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| name(e, "set audio major"))?;
                    aout.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).map_err(|e| name(e, "set AAC subtype"))?;
                    aout.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| name(e, "set AAC bits"))?;
                    aout.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, out_rate).map_err(|e| name(e, "set AAC rate"))?;
                    aout.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, out_ch).map_err(|e| name(e, "set AAC channels"))?;
                    aout.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bps / 8).map_err(|e| name(e, "set AAC bitrate"))?;
                    aout.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0).map_err(|e| name(e, "set AAC payload"))?;
                    let _ = aout.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29);
                    let idx = writer.AddStream(&aout).map_err(|e| name(e, "IMFSinkWriter::AddStream(audio)"))?;
                    writer
                        .SetInputMediaType(idx, a, None::<&IMFAttributes>)
                        .map_err(|e| name(e, "IMFSinkWriter::SetInputMediaType(audio PCM)"))?;
                    Some(idx)
                }
            };

            writer.BeginWriting().map_err(|e| name(e, "IMFSinkWriter::BeginWriting"))?;
            Ok(Self { writer, video_index, audio_index })
        }
    }

    /// The index stays at the end of the file. Windows can put it in front
    /// (MF_MPEG4SINK_MOOV_BEFORE_MDAT), but that either fails at the very end
    /// with "access denied" or leaves a file nothing can play.
    fn open_writer(job: &CompressJob, gpu: Option<&Gpu>) -> Result<IMFSinkWriter, String> {
        let url = wide(&job.output);
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 6).map_err(ctx("MFCreateAttributes"))?;
            let attrs = attrs.ok_or("MFCreateAttributes returned nothing")?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4).map_err(ctx("set container type"))?;
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1).map_err(ctx("set DISABLE_THROTTLING"))?;
            attrs
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, gpu.is_some() as u32)
                .map_err(ctx("set ENABLE_HARDWARE_TRANSFORMS"))?;
            if let Some(gpu) = gpu {
                attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &gpu.manager).map_err(ctx("set SINK_WRITER_D3D_MANAGER"))?;
            }
            MFCreateSinkWriterFromURL(windows::core::PCWSTR(url.as_ptr()), None::<&IMFByteStream>, &attrs)
                .map_err(|e| hr(&format!("MFCreateSinkWriterFromURL({})", job.output.display()), e))
        }
    }

    /// CODECAPI settings as attributes (rate control, bitrate, GOP).
    fn codec_params(job: &CompressJob, way: Way, fps_num: u32, fps_den: u32) -> Option<IMFAttributes> {
        unsafe {
            let mut a = None;
            MFCreateAttributes(&mut a, 6).ok()?;
            let a = a?;
            let bps = pure::clamp_video_bps(job.video_bps);
            // CBR keeps the file size predictable, which is the point of compressing.
            a.SetUINT32(&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_CBR.0 as u32).ok()?;
            a.SetUINT32(&CODECAPI_AVEncCommonMeanBitRate, bps).ok()?;
            a.SetUINT32(&CODECAPI_AVEncMPVGOPSize, pure::gop_frames(fps_num, fps_den)).ok()?;
            if way == Way::Software {
                a.SetUINT32(&CODECAPI_AVEncCommonQualityVsSpeed, 80).ok()?;
            }
            Some(a)
        }
    }

    /// The encoder Windows picked: it may be its own, on the processor, even
    /// when it was offered the graphics card.
    fn encoder(&self) -> String {
        let find = || unsafe {
            let writer: IMFSinkWriterEx = self.writer.cast().ok()?;
            for i in 0.. {
                let (mut category, mut transform) = (windows::core::GUID::zeroed(), None);
                writer.GetTransformForStream(self.video_index, i, Some(&mut category), &mut transform).ok()?;
                if category == MFT_CATEGORY_VIDEO_ENCODER {
                    return transform;
                }
            }
            None::<IMFTransform>
        };
        let Some(encoder) = find() else { return "unknown".into() };
        // Hardware encoders have to carry these; Windows' own has neither.
        let Ok(attrs) = (unsafe { encoder.GetAttributes() }) else { return "software".into() };
        if unsafe { attrs.GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute) }.is_err() {
            return "software".into();
        }
        let (mut name, mut len) = ([0u16; 128], 0);
        match unsafe { attrs.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut name, Some(&mut len)) } {
            Ok(()) => format!("hardware, {}", String::from_utf16_lossy(&name[..(len as usize).min(name.len())])),
            Err(_) => "hardware".into(),
        }
    }
}

/// Read both streams in timestamp order and write them. Returns the number
/// of video frames written.
fn pump(
    reader: &IMFSourceReader,
    writer: &IMFSinkWriter,
    tracks: &mut [Track],
    range: &Range,
    shape: Shape,
    pictures: &mut Pictures,
    progress: &dyn Fn(f32),
    cancel: &AtomicBool,
) -> Result<u64, Fail> {
    let mut frames = 0u64;
    let mut last_reported = -1.0f32;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Fail::Cancelled);
        }
        for t in tracks.iter_mut() {
            fill(reader, t, range)?;
        }
        // Earliest pending sample across tracks keeps audio and video interleaved.
        let Some(i) = tracks
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.pending.as_ref().map(|p| (i, p.0)))
            .min_by_key(|&(_, out_t)| out_t)
            .map(|(i, _)| i)
        else {
            return Ok(frames);
        };
        let (out_t, src_t, mut sample) = tracks[i].pending.take().unwrap_or_else(|| unreachable!());
        if tracks[i].is_video {
            sample = pictures.next(&sample, &tracks[i], shape, out_t, writer, cancel)?;
        }
        write_sample(writer, tracks[i].sink_index, &sample, cancel)?;
        if tracks[i].is_video {
            frames += 1;
            let p = pure::progress(src_t, range.start, range.end);
            if p - last_reported >= 0.001 {
                last_reported = p;
                progress(p.min(0.999));
            }
        }
    }
}

/// Make sure `t.pending` holds the next in-range sample, or mark the track done.
fn fill(reader: &IMFSourceReader, t: &mut Track, range: &Range) -> Result<(), Fail> {
    let stream = if t.is_video { VIDEO } else { AUDIO };
    while t.pending.is_none() && !t.done {
        let (mut flags, mut ts) = (0u32, 0i64);
        let mut sample: Option<IMFSample> = None;
        unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)) }
            .map_err(Fail::src("IMFSourceReader::ReadSample"))?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err(Fail::Fatal("IMFSourceReader::ReadSample reported a stream error".into()));
        }
        if t.is_video && flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            let new = unsafe { reader.GetCurrentMediaType(VIDEO) }.map_err(Fail::src("GetCurrentMediaType after type change"))?;
            t.set_layout(&new)?;
        }
        let Some(s) = sample else {
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                t.done = true;
            }
            continue;
        };
        let st = unsafe { s.GetSampleTime() }.unwrap_or(ts);
        if t.is_video {
            let dur = unsafe { s.GetSampleDuration() }.unwrap_or(0);
            match pure::video_window(st, dur, range.start, range.end) {
                Window::Before => {}
                Window::After => t.done = true,
                Window::Keep(out_t) => {
                    if t.thin.keep(out_t) {
                        t.pending = Some((out_t, st, s));
                    }
                }
            }
        } else {
            let bytes = unsafe { s.GetTotalLength() }.map_err(Fail::src("IMFSample::GetTotalLength"))? as u64;
            let frames = bytes / t.block_align as u64;
            match pure::audio_window(st, frames, t.rate, range.start, range.end) {
                None => {
                    if st >= range.end {
                        t.done = true;
                    }
                }
                Some((skip, keep, out_t)) => {
                    let s = if skip == 0 && keep == frames { s } else { slice_pcm(&s, skip, keep, t)? };
                    unsafe { s.SetSampleTime(out_t) }.map_err(Fail::src("IMFSample::SetSampleTime"))?;
                    t.pending = Some((out_t, st, s));
                }
            }
        }
    }
    Ok(())
}

/// A new sample holding frames [skip, skip+keep) of a PCM sample.
fn slice_pcm(s: &IMFSample, skip: u64, keep: u64, t: &Track) -> Result<IMFSample, Fail> {
    unsafe {
        let buf = s.ConvertToContiguousBuffer().map_err(Fail::src("IMFSample::ConvertToContiguousBuffer(audio)"))?;
        let (mut p, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
        buf.Lock(&mut p, None, Some(&mut len)).map_err(Fail::src("IMFMediaBuffer::Lock(audio)"))?;
        let _g = Unlock1D(&buf);
        let ba = t.block_align as usize;
        let from = (skip as usize * ba).min(len as usize);
        let to = ((skip + keep) as usize * ba).min(len as usize);
        if p.is_null() || to <= from {
            return Err(Fail::Fatal("audio sample trimming produced an empty buffer".into()));
        }
        let out = MFCreateMemoryBuffer((to - from) as u32).map_err(Fail::src("MFCreateMemoryBuffer"))?;
        let (mut q, mut max) = (std::ptr::null_mut::<u8>(), 0u32);
        out.Lock(&mut q, Some(&mut max), None).map_err(Fail::src("IMFMediaBuffer::Lock(new audio)"))?;
        let _g2 = Unlock1D(&out);
        if q.is_null() || (max as usize) < to - from {
            return Err(Fail::Fatal("audio buffer allocation was too small".into()));
        }
        std::ptr::copy_nonoverlapping(p.add(from), q, to - from);
        drop(_g2);
        out.SetCurrentLength((to - from) as u32).map_err(Fail::src("IMFMediaBuffer::SetCurrentLength"))?;
        let ns = MFCreateSample().map_err(Fail::src("MFCreateSample"))?;
        ns.AddBuffer(&out).map_err(Fail::src("IMFSample::AddBuffer"))?;
        let frames = (to - from) / ba;
        ns.SetSampleDuration(frames as i64 * HNS_PER_SEC / t.rate.max(1) as i64).map_err(Fail::src("IMFSample::SetSampleDuration"))?;
        Ok(ns)
    }
}

/// Keeps the decoder from running far ahead of a slower encoder: the frames
/// waiting in between are full pictures and would fill the memory. On the
/// graphics card, the number of pictures there are does that.
struct Queue {
    most: u64,
    /// Off once the counts turn out to be of no use.
    on: bool,
}

impl Queue {
    fn new(frame: usize) -> Self {
        // 256 MB, but always more frames than an encoder may hold on to.
        Self { most: (256_000_000 / frame.max(1) as u64).clamp(48, 600), on: true }
    }

    fn wait(&mut self, writer: &IMFSinkWriter, index: u32, cancel: &AtomicBool) {
        let mut seen = 0;
        let mut moved = Instant::now();
        while self.on && !cancel.load(Ordering::Relaxed) {
            let mut stats = MF_SINK_WRITER_STATISTICS { cb: size_of::<MF_SINK_WRITER_STATISTICS>() as u32, ..Default::default() };
            if unsafe { writer.GetStatistics(index, &mut stats) }.is_err() {
                self.on = false;
                return;
            }
            let done = stats.qwNumSamplesEncoded;
            if stats.qwNumSamplesReceived.saturating_sub(done) < self.most {
                return;
            }
            if done != seen {
                (seen, moved) = (done, Instant::now());
            } else if moved.elapsed() > Duration::from_secs(5) {
                self.on = false;
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn write_sample(writer: &IMFSinkWriter, index: u32, sample: &IMFSample, cancel: &AtomicBool) -> Result<(), Fail> {
    let began = Instant::now();
    loop {
        match unsafe { writer.WriteSample(index, sample) } {
            Ok(()) => return Ok(()),
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                // The encoder's input queue is full: wait for it to drain.
                if cancel.load(Ordering::Relaxed) {
                    return Err(Fail::Cancelled);
                }
                if began.elapsed() > Duration::from_secs(30) {
                    return Err(Fail::Retry(hr("IMFSinkWriter::WriteSample (encoder stalled for 30 s)", e)));
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            Err(e) => return Err(Fail::Retry(hr("IMFSinkWriter::WriteSample", e))),
        }
    }
}
