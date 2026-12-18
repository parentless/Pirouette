//! Re-encode a clip (trimmed) to H.264 + AAC: IMFSourceReader (decode) ->
//! IMFSinkWriter (MPEG-4). Hardware encoder first, software fallback.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use super::reader::{self, AUDIO, VIDEO, VideoInfo};
use super::{MfGuard, ctx, ensure_com, hr, pack, wide};
use crate::CompressJob;
use crate::pure::{self, HNS_PER_SEC, Window};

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Encoder {
    Hardware,
    Software,
}

pub fn compress(job: &CompressJob, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<u64, String> {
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

    let mut hw_error = None;
    for enc in [Encoder::Hardware, Encoder::Software] {
        let result = attempt(job, enc, progress, cancel);
        if result.is_err() {
            // The writer is gone by now (dropped inside `attempt`).
            remove_partial(&job.output);
        }
        match result {
            Ok(size) => {
                progress(1.0);
                return Ok(size);
            }
            Err(Fail::Cancelled) => return Err("cancelled".into()),
            Err(Fail::Fatal(m)) => return Err(m),
            Err(Fail::Retry(m)) => {
                if enc == Encoder::Software {
                    return Err(match hw_error {
                        Some(h) => format!("{m} (hardware encoder had failed first: {h})"),
                        None => m,
                    });
                }
                hw_error = Some(m);
            }
        }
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
}

fn attempt(job: &CompressJob, enc: Encoder, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<u64, Fail> {
    let reader = reader::open_reader(&job.input).map_err(Fail::Fatal)?;
    unsafe {
        reader.SetStreamSelection(reader::ALL, false).map_err(Fail::src("deselect all streams"))?;
        reader.SetStreamSelection(VIDEO, true).map_err(Fail::src("select the video stream (does the clip have one?)"))?;
    }
    let vtype = reader::request_video_type(&reader, &MFVideoFormat_NV12).map_err(Fail::Fatal)?;
    let vinfo = VideoInfo::from_type(&vtype).map_err(Fail::Fatal)?;
    if !pure::is_encodable(vinfo.width, vinfo.height) {
        return Err(Fail::Fatal(format!("video size {}x{} can't be H.264 encoded (needs even sides, at least 16)", vinfo.width, vinfo.height)));
    }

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

    // Output.
    let _ = std::fs::remove_file(&job.output);
    let sink = Sink::create(job, enc, &vtype, &vinfo, atype.as_ref())?;

    let mut tracks = vec![Track { is_video: true, sink_index: sink.video_index, done: false, pending: None, rate: 0, block_align: 0 }];
    if let (Some(a), Some(idx)) = (atype.as_ref(), sink.audio_index) {
        let (rate, ch, bits) = pcm_format(a);
        tracks.push(Track { is_video: false, sink_index: idx, done: false, pending: None, rate, block_align: (ch * bits / 8).max(1) });
    }

    let pump = pump(&reader, &sink.writer, &mut tracks, &range, progress, cancel);
    // Always finalize once writing began (flushes the encoders, closes the file).
    let fin = unsafe { sink.writer.Finalize() };
    let frames = pump?;
    fin.map_err(Fail::sink("IMFSinkWriter::Finalize"))?;
    if frames == 0 {
        return Err(Fail::Fatal("compress: no video frames in the selected range".into()));
    }
    drop(sink);
    drop(reader);
    std::fs::metadata(&job.output).map(|m| m.len()).map_err(|e| Fail::Fatal(format!("compress: can't read the output size: {e}")))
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
    // Keep the device alive as long as the writer uses its manager.
    _d3d: Option<(ID3D11Device, IMFDXGIDeviceManager)>,
}

fn d3d_manager() -> Result<(ID3D11Device, IMFDXGIDeviceManager), String> {
    unsafe {
        let mut device = None;
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .map_err(ctx("D3D11CreateDevice(VIDEO_SUPPORT)"))?;
        let device = device.ok_or("D3D11CreateDevice returned no device")?;
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let (mut token, mut manager) = (0u32, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(ctx("MFCreateDXGIDeviceManager"))?;
        let manager = manager.ok_or("MFCreateDXGIDeviceManager returned nothing")?;
        manager.ResetDevice(&device, token).map_err(ctx("IMFDXGIDeviceManager::ResetDevice"))?;
        Ok((device, manager))
    }
}

impl Sink {
    fn create(job: &CompressJob, enc: Encoder, vtype: &IMFMediaType, vinfo: &VideoInfo, atype: Option<&IMFMediaType>) -> Result<Self, Fail> {
        let retry = |m: String| Fail::Retry(m);
        let d3d = if enc == Encoder::Hardware { Some(d3d_manager().map_err(retry)?) } else { None };
        let writer = Self::open_writer(job, enc, d3d.as_ref().map(|d| &d.1))?;
        let name = |e: windows::core::Error, what: &str| Fail::Retry(format!("{} encoder: {}", if enc == Encoder::Hardware { "hardware" } else { "software" }, hr(what, e)));

        unsafe {
            // Video out: H.264 High, same size and rate as the source.
            let out = MFCreateMediaType().map_err(|e| name(e, "MFCreateMediaType"))?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| name(e, "set video major"))?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| name(e, "set H264 subtype"))?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, pure::clamp_video_bps(job.video_bps)).map_err(|e| name(e, "set bitrate"))?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, pack(vinfo.width, vinfo.height)).map_err(|e| name(e, "set frame size"))?;
            out.SetUINT64(&MF_MT_FRAME_RATE, pack(vinfo.fps_num, vinfo.fps_den)).map_err(|e| name(e, "set frame rate"))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1)).map_err(|e| name(e, "set pixel aspect"))?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(|e| name(e, "set interlace"))?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32).map_err(|e| name(e, "set profile"))?;
            // Keep the source's colour description if it has one.
            for key in [&MF_MT_VIDEO_PRIMARIES, &MF_MT_TRANSFER_FUNCTION, &MF_MT_YUV_MATRIX, &MF_MT_VIDEO_NOMINAL_RANGE] {
                if let Ok(v) = vtype.GetUINT32(key) {
                    let _ = out.SetUINT32(key, v);
                }
            }
            let video_index = writer.AddStream(&out).map_err(|e| name(e, "IMFSinkWriter::AddStream(video)"))?;

            // Encoder knobs ride along as attributes on the input type call.
            let params = Self::codec_params(job, enc, vinfo);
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
            Ok(Self { writer, video_index, audio_index, _d3d: d3d })
        }
    }

    fn open_writer(job: &CompressJob, enc: Encoder, manager: Option<&IMFDXGIDeviceManager>) -> Result<IMFSinkWriter, Fail> {
        // First try with moov-before-mdat (fast start); older/odd setups may
        // reject that attribute, so fall back without it.
        let mut last = String::new();
        for faststart in [true, false] {
            match Self::build_writer(job, enc, manager, faststart) {
                Ok(w) => return Ok(w),
                Err(e) => last = e,
            }
            let _ = std::fs::remove_file(&job.output);
        }
        Err(Fail::Retry(last))
    }

    fn build_writer(job: &CompressJob, enc: Encoder, manager: Option<&IMFDXGIDeviceManager>, faststart: bool) -> Result<IMFSinkWriter, String> {
        let url = wide(&job.output);
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 6).map_err(ctx("MFCreateAttributes"))?;
            let attrs = attrs.ok_or("MFCreateAttributes returned nothing")?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4).map_err(ctx("set container type"))?;
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1).map_err(ctx("set DISABLE_THROTTLING"))?;
            attrs
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, (enc == Encoder::Hardware) as u32)
                .map_err(ctx("set ENABLE_HARDWARE_TRANSFORMS"))?;
            if let Some(m) = manager {
                attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, m).map_err(ctx("set SINK_WRITER_D3D_MANAGER"))?;
            }
            if faststart {
                attrs.SetUINT32(&MF_MPEG4SINK_MOOV_BEFORE_MDAT, 1).map_err(ctx("set MOOV_BEFORE_MDAT"))?;
            }
            MFCreateSinkWriterFromURL(windows::core::PCWSTR(url.as_ptr()), None::<&IMFByteStream>, &attrs)
                .map_err(|e| hr(&format!("MFCreateSinkWriterFromURL({})", job.output.display()), e))
        }
    }

    /// CODECAPI settings as attributes (rate control, bitrate, GOP).
    fn codec_params(job: &CompressJob, enc: Encoder, vinfo: &VideoInfo) -> Option<IMFAttributes> {
        unsafe {
            let mut a = None;
            MFCreateAttributes(&mut a, 6).ok()?;
            let a = a?;
            let bps = pure::clamp_video_bps(job.video_bps);
            // CBR keeps the file size predictable, which is the point of compressing.
            a.SetUINT32(&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_CBR.0 as u32).ok()?;
            a.SetUINT32(&CODECAPI_AVEncCommonMeanBitRate, bps).ok()?;
            a.SetUINT32(&CODECAPI_AVEncMPVGOPSize, pure::gop_frames(vinfo.fps_num, vinfo.fps_den)).ok()?;
            if enc == Encoder::Software {
                a.SetUINT32(&CODECAPI_AVEncCommonQualityVsSpeed, 80).ok()?;
            }
            Some(a)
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
        let (_, src_t, sample) = tracks[i].pending.take().unwrap_or_else(|| unreachable!());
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
            return Err(Fail::Fatal("the video changes format mid-clip, which can't be re-encoded in one pass".into()));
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
                    unsafe { s.SetSampleTime(out_t) }.map_err(Fail::src("IMFSample::SetSampleTime"))?;
                    t.pending = Some((out_t, st, s));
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
    struct Unlock<'a>(&'a IMFMediaBuffer);
    impl Drop for Unlock<'_> {
        fn drop(&mut self) {
            let _ = unsafe { self.0.Unlock() };
        }
    }
    unsafe {
        let buf = s.ConvertToContiguousBuffer().map_err(Fail::src("IMFSample::ConvertToContiguousBuffer(audio)"))?;
        let (mut p, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
        buf.Lock(&mut p, None, Some(&mut len)).map_err(Fail::src("IMFMediaBuffer::Lock(audio)"))?;
        let _g = Unlock(&buf);
        let ba = t.block_align as usize;
        let from = (skip as usize * ba).min(len as usize);
        let to = ((skip + keep) as usize * ba).min(len as usize);
        if p.is_null() || to <= from {
            return Err(Fail::Fatal("audio sample trimming produced an empty buffer".into()));
        }
        let out = MFCreateMemoryBuffer((to - from) as u32).map_err(Fail::src("MFCreateMemoryBuffer"))?;
        let (mut q, mut max) = (std::ptr::null_mut::<u8>(), 0u32);
        out.Lock(&mut q, Some(&mut max), None).map_err(Fail::src("IMFMediaBuffer::Lock(new audio)"))?;
        let _g2 = Unlock(&out);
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
