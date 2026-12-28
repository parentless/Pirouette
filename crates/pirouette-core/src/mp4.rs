//! MP4 reading and lossless trimming for the files Pirouette writes (H.264 or
//! HEVC + AAC-LC, 1 video track, 0-N audio tracks) and ordinary ffmpeg-made MP4s
//! of the same kind. No re-encoding anywhere in this module.
//!
//! Supported: classic (non-fragmented) MP4 with `moov` anywhere, `stco`/`co64`,
//! any `stsc` layout, `stts`, `ctts` (v0/v1), `stss`, and edit lists made of
//! optional leading empty edits followed by one real edit (that is what both
//! Pirouette and ffmpeg write). Not supported: fragmented MP4 (`moof`), edit lists
//! with several real edits (only the first is honoured), non-A/V tracks (they
//! are dropped from trimmed output).
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::sound::Action;

#[derive(Clone, Debug)]
pub struct Probe {
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    /// Keyframe times in seconds, ascending. A trim can only START on these.
    pub keyframes: Vec<f64>,
    pub audio_tracks: usize,
    /// What the audio tracks are called, in order.
    pub audio_names: Vec<String>,
    pub file_size: u64,
    /// HEVC video, which not everything can play. H.264 otherwise.
    pub hevc: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrimRange {
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug)]
pub struct TrimResult {
    /// What was actually kept (start snapped back to a keyframe).
    pub start: f64,
    pub end: f64,
    pub size: u64,
}

pub fn probe(path: &Path) -> io::Result<Probe> {
    Movie::open(path)?.probe()
}

/// The latest keyframe at or before `t` (or the first keyframe).
pub fn snap_start(keyframes: &[f64], t: f64) -> f64 {
    if keyframes.is_empty() {
        return t.max(0.0);
    }
    let n = keyframes.partition_point(|&k| k <= t + EPS);
    keyframes[n.saturating_sub(1)]
}

/// Losslessly copy `range` of `input` into `output`: start snaps back to a
/// keyframe, end is exact to the frame, all tracks stay in sync, the result
/// plays everywhere (moov-first / faststart layout, like Pirouette's own clips).
pub fn trim(input: &Path, output: &Path, range: TrimRange) -> io::Result<TrimResult> {
    Movie::open(input)?.trim(output, range)
}

/// What a trim does with one of the file's audio tracks.
#[derive(Clone, Debug, Default)]
pub enum Sound {
    #[default]
    Copy,
    Drop,
    /// Put this in its place. It has to be as long as what `kept` says.
    New(Aac),
}

/// Newly encoded sound: AAC-LC, 48 kHz, stereo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Aac {
    /// Raw frames of 1024 samples.
    pub packets: Vec<Vec<u8>>,
    /// Samples in front that aren't played, like the ones an encoder adds. If
    /// it's negative, the sound starts that much after the picture.
    pub delay: i32,
}

pub const AAC_RATE: u32 = 48_000;
pub const AAC_FRAME: u32 = 1024;
/// AAC-LC, 48 kHz, stereo.
const AAC_CONFIG: u16 = 2 << 11 | 3 << 7 | 2 << 3;
/// Bits per second new sound is encoded with, the same as when recording.
pub const AAC_BITRATE: u32 = 192_000;

/// The picture of one file with sound from another, both as they are, and
/// starting together. `picture`'s own sound (it has to have some) is left out.
pub fn join(picture: &Path, sound: Aac, output: &Path) -> io::Result<u64> {
    let movie = Movie::open(picture)?;
    if movie.audio.is_empty() {
        return Err(bad("no sound to replace"));
    }
    let mut sounds = vec![Sound::Drop; movie.audio.len()];
    sounds[0] = Sound::New(sound);
    Ok(movie.trim_with(output, TrimRange { start: 0.0, end: f64::MAX }, &sounds)?.size)
}

/// Cheap estimate of the trimmed file's size from the sample tables
/// (sum of sample sizes in range), for the editor's live "≈ 92 MB" readout.
pub fn estimate_size(input: &Path, range: TrimRange) -> io::Result<u64> {
    Movie::open(input)?.estimate_size(range)
}

// ---------------------------------------------------------------------------
// Errors and byte reading

const EPS: f64 = 1e-6;
const MAX_MOOV: u64 = 512 << 20;
const MAX_SAMPLES: u64 = 4_000_000;
const OUT_MOVIE_TS: u32 = 1000;

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

struct Rd<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    fn new(d: &'a [u8]) -> Self {
        Self { d, p: 0 }
    }
    fn left(&self) -> usize {
        self.d.len() - self.p
    }
    fn bytes(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if n > self.left() {
            return Err(bad("truncated box"));
        }
        let s = &self.d[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn skip(&mut self, n: usize) -> io::Result<()> {
        self.bytes(n).map(|_| ())
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_be_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> io::Result<i32> {
        Ok(self.u32()? as i32)
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_be_bytes(self.bytes(8)?.try_into().unwrap()))
    }
    /// Version byte and 24-bit flags of a full box.
    fn full(&mut self) -> io::Result<(u8, u32)> {
        let v = self.u32()?;
        Ok(((v >> 24) as u8, v & 0xff_ffff))
    }
    /// A table entry count that must be backed by `entry_size` bytes each.
    fn count(&mut self, entry_size: usize) -> io::Result<usize> {
        let n = self.u32()? as usize;
        if n.checked_mul(entry_size).is_none_or(|b| b > self.left()) {
            return Err(bad("table larger than its box"));
        }
        Ok(n)
    }
}

struct BoxRef<'a> {
    kind: [u8; 4],
    /// The whole box including its header.
    full: &'a [u8],
    hdr: usize,
}

impl<'a> BoxRef<'a> {
    fn payload(&self) -> &'a [u8] {
        &self.full[self.hdr..]
    }
}

fn child_boxes(data: &[u8]) -> io::Result<Vec<BoxRef<'_>>> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p < data.len() {
        let rest = &data[p..];
        if rest.len() < 8 {
            return Err(bad("truncated box header"));
        }
        let mut size = u32::from_be_bytes(rest[0..4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = rest[4..8].try_into().unwrap();
        let mut hdr = 8usize;
        if size == 1 {
            if rest.len() < 16 {
                return Err(bad("truncated box header"));
            }
            size = u64::from_be_bytes(rest[8..16].try_into().unwrap());
            hdr = 16;
        } else if size == 0 {
            size = rest.len() as u64;
        }
        if size < hdr as u64 || size > rest.len() as u64 {
            return Err(bad("box size out of range"));
        }
        out.push(BoxRef { kind, full: &rest[..size as usize], hdr });
        p += size as usize;
    }
    Ok(out)
}

fn find<'a, 'b>(boxes: &'b [BoxRef<'a>], kind: &[u8; 4]) -> Option<&'b BoxRef<'a>> {
    boxes.iter().find(|b| &b.kind == kind)
}

fn need<'a, 'b>(boxes: &'b [BoxRef<'a>], kind: &[u8; 4]) -> io::Result<&'b BoxRef<'a>> {
    find(boxes, kind).ok_or_else(|| bad(&format!("missing '{}' box", String::from_utf8_lossy(kind))))
}

/// Read the contents of the first top-level `moov` box, seeking past everything else.
fn read_moov(f: &mut File, file_size: u64) -> io::Result<Vec<u8>> {
    let mut pos = 0u64;
    while pos + 8 <= file_size {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 16];
        let got = f.read(&mut h[..8])?;
        if got < 8 {
            break;
        }
        let mut size = u32::from_be_bytes(h[0..4].try_into().unwrap()) as u64;
        let mut hdr = 8u64;
        if size == 1 {
            f.read_exact(&mut h[8..16])?;
            size = u64::from_be_bytes(h[8..16].try_into().unwrap());
            hdr = 16;
        } else if size == 0 {
            size = file_size - pos;
        }
        if size < hdr {
            return Err(bad("box size out of range"));
        }
        if &h[4..8] == b"moov" {
            let len = size - hdr;
            if len > MAX_MOOV || pos + size > file_size {
                return Err(bad("moov box truncated or too large"));
            }
            let mut buf = vec![0u8; len as usize];
            f.read_exact(&mut buf)?;
            return Ok(buf);
        }
        pos = pos.checked_add(size).ok_or_else(|| bad("box size overflow"))?;
    }
    Err(bad("no moov box (not an MP4, truncated, or fragmented)"))
}

// ---------------------------------------------------------------------------
// Parsed model

#[derive(Clone, Debug)]
struct Tkhd {
    flags: u32,
    layer: u16,
    alt_group: u16,
    volume: u16,
    matrix: [u32; 9],
    width: u32,
    height: u32,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    size: u32,
    offset: u64,
    dts: u64,
    delta: u32,
    cts: i32,
    sync: bool,
}

struct Track {
    id: u32,
    is_video: bool,
    tkhd: Tkhd,
    timescale: u32,
    lang: u16,
    /// Payload of the hdlr box (carries the track name).
    hdlr: Vec<u8>,
    /// The whole stsd box, copied verbatim into trimmed output (except for
    /// sound that's new).
    stsd: Vec<u8>,
    /// Seconds the track's media is shifted later by leading empty edits.
    delay: f64,
    /// Media time (track timescale) of the first real edit.
    media_time: i64,
    stts: Vec<(u32, u32)>,
    ctts: Vec<(u32, i32)>,
    stss: Option<Vec<u32>>,
    stsc: Vec<(u32, u32)>,
    const_size: u32,
    sample_count: u32,
    sizes: Vec<u32>,
    chunk_offsets: Vec<u64>,
}

impl Track {
    fn parse(trak: &[u8], movie_ts: u32) -> io::Result<Option<Track>> {
        let kids = child_boxes(trak)?;
        let mut r = Rd::new(need(&kids, b"tkhd")?.payload());
        let (ver, flags) = r.full()?;
        let id;
        if ver == 1 {
            r.skip(16)?;
            id = r.u32()?;
            r.skip(4 + 8)?;
        } else {
            r.skip(8)?;
            id = r.u32()?;
            r.skip(4 + 4)?;
        }
        r.skip(8)?;
        let layer = r.u16()?;
        let alt_group = r.u16()?;
        let volume = r.u16()?;
        r.skip(2)?;
        let mut matrix = [0u32; 9];
        for m in &mut matrix {
            *m = r.u32()?;
        }
        let width = r.u32()?;
        let height = r.u32()?;
        let tkhd = Tkhd { flags, layer, alt_group, volume, matrix, width, height };

        // Edit list: leading empty edits delay the track; the first real edit
        // says where in the media playback starts.
        let (mut delay_ticks, mut media_time) = (0u64, 0i64);
        if let Some(edts) = find(&kids, b"edts") {
            let ek = child_boxes(edts.payload())?;
            if let Some(elst) = find(&ek, b"elst") {
                let mut r = Rd::new(elst.payload());
                let (ver, _) = r.full()?;
                let n = r.count(if ver == 1 { 20 } else { 12 })?;
                for _ in 0..n {
                    let (dur, mt) = if ver == 1 { (r.u64()?, r.u64()? as i64) } else { (r.u32()? as u64, r.i32()? as i64) };
                    r.skip(4)?;
                    if mt == -1 {
                        delay_ticks = delay_ticks.saturating_add(dur);
                    } else {
                        media_time = mt;
                        break;
                    }
                }
            }
        }
        let delay = delay_ticks as f64 / movie_ts.max(1) as f64;

        let mdia = child_boxes(need(&kids, b"mdia")?.payload())?;
        let mut r = Rd::new(need(&mdia, b"mdhd")?.payload());
        let (ver, _) = r.full()?;
        r.skip(if ver == 1 { 16 } else { 8 })?;
        let timescale = r.u32()?;
        if ver == 1 {
            r.skip(8)?;
        } else {
            r.skip(4)?;
        }
        let lang = r.u16()?;
        if timescale == 0 {
            return Err(bad("zero media timescale"));
        }
        let hdlr = need(&mdia, b"hdlr")?.payload();
        let handler: [u8; 4] = hdlr.get(8..12).ok_or_else(|| bad("short hdlr"))?.try_into().unwrap();
        let is_video = match &handler {
            b"vide" => true,
            b"soun" => false,
            _ => return Ok(None),
        };
        let minf = child_boxes(need(&mdia, b"minf")?.payload())?;
        let stbl = child_boxes(need(&minf, b"stbl")?.payload())?;
        let stsd = need(&stbl, b"stsd")?.full.to_vec();

        let mut stts = Vec::new();
        {
            let mut r = Rd::new(need(&stbl, b"stts")?.payload());
            r.full()?;
            for _ in 0..r.count(8)? {
                stts.push((r.u32()?, r.u32()?));
            }
        }
        let mut ctts = Vec::new();
        if let Some(b) = find(&stbl, b"ctts") {
            let mut r = Rd::new(b.payload());
            r.full()?;
            for _ in 0..r.count(8)? {
                ctts.push((r.u32()?, r.i32()?));
            }
        }
        let stss = match find(&stbl, b"stss") {
            Some(b) => {
                let mut r = Rd::new(b.payload());
                r.full()?;
                let n = r.count(4)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(r.u32()?);
                }
                Some(v)
            }
            None => None,
        };
        let mut stsc = Vec::new();
        {
            let mut r = Rd::new(need(&stbl, b"stsc")?.payload());
            r.full()?;
            for _ in 0..r.count(12)? {
                let (first, per) = (r.u32()?, r.u32()?);
                r.skip(4)?;
                stsc.push((first, per));
            }
        }
        let (const_size, sample_count, sizes);
        {
            let mut r = Rd::new(need(&stbl, b"stsz")?.payload());
            r.full()?;
            const_size = r.u32()?;
            sample_count = r.u32()?;
            if const_size == 0 {
                if (sample_count as usize).checked_mul(4).is_none_or(|b| b > r.left()) {
                    return Err(bad("stsz larger than its box"));
                }
                sizes = (0..sample_count).map(|_| r.u32()).collect::<io::Result<Vec<_>>>()?;
            } else {
                sizes = Vec::new();
            }
        }
        if sample_count as u64 > MAX_SAMPLES {
            return Err(bad("too many samples"));
        }
        let mut chunk_offsets = Vec::new();
        if let Some(b) = find(&stbl, b"co64") {
            let mut r = Rd::new(b.payload());
            r.full()?;
            for _ in 0..r.count(8)? {
                chunk_offsets.push(r.u64()?);
            }
        } else {
            let mut r = Rd::new(need(&stbl, b"stco")?.payload());
            r.full()?;
            for _ in 0..r.count(4)? {
                chunk_offsets.push(r.u32()? as u64);
            }
        }
        Ok(Some(Track {
            id,
            is_video,
            tkhd,
            timescale,
            lang,
            hdlr: hdlr.to_vec(),
            stsd,
            delay,
            media_time,
            stts,
            ctts,
            stss,
            stsc,
            const_size,
            sample_count,
            sizes,
            chunk_offsets,
        }))
    }

    /// Expand the sample tables. Every index is validated.
    fn samples(&self) -> io::Result<Vec<Sample>> {
        let n = self.sample_count as usize;
        let mut out: Vec<Sample> = Vec::with_capacity(n);
        for i in 0..n {
            let size = if self.const_size != 0 { self.const_size } else { self.sizes[i] };
            out.push(Sample { size, offset: 0, dts: 0, delta: 0, cts: 0, sync: self.stss.is_none() });
        }
        // Timing.
        let (mut i, mut dts) = (0usize, 0u64);
        'stts: for &(count, delta) in &self.stts {
            for _ in 0..count {
                if i >= n {
                    break 'stts;
                }
                out[i].dts = dts;
                out[i].delta = delta;
                dts += delta as u64;
                i += 1;
            }
        }
        if i < n && i > 0 {
            // Short stts: carry on with the last delta rather than failing.
            let delta = out[i - 1].delta;
            for s in &mut out[i..] {
                s.dts = dts;
                s.delta = delta;
                dts += delta as u64;
            }
        }
        let mut i = 0usize;
        'ctts: for &(count, off) in &self.ctts {
            for _ in 0..count {
                if i >= n {
                    break 'ctts;
                }
                out[i].cts = off;
                i += 1;
            }
        }
        if let Some(stss) = &self.stss {
            for &k in stss {
                if k >= 1 && (k as usize) <= n {
                    out[k as usize - 1].sync = true;
                }
            }
        }
        // Offsets via stsc + chunk offsets.
        let nchunks = self.chunk_offsets.len();
        let mut s = 0usize;
        'chunks: for (e, &(first, per)) in self.stsc.iter().enumerate() {
            let last = self.stsc.get(e + 1).map_or(nchunks as u64 + 1, |x| x.0 as u64);
            if first == 0 || last < first as u64 {
                return Err(bad("bad stsc"));
            }
            for c in first as u64..last {
                let mut off = *self.chunk_offsets.get(c as usize - 1).ok_or_else(|| bad("stsc points past the chunk table"))?;
                for _ in 0..per {
                    if s >= n {
                        break 'chunks;
                    }
                    out[s].offset = off;
                    off = off.checked_add(out[s].size as u64).ok_or_else(|| bad("offset overflow"))?;
                    s += 1;
                }
            }
        }
        if s < n {
            return Err(bad("sample tables are inconsistent"));
        }
        Ok(out)
    }

    fn name(&self) -> String {
        let text = self.hdlr.get(24..).unwrap_or_default();
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        String::from_utf8_lossy(&text[..end]).into_owned()
    }

    /// Presentation time in seconds on the file's own clock.
    fn pres(&self, s: &Sample) -> f64 {
        let ticks = s.dts as i128 + s.cts as i128 - self.media_time as i128;
        self.delay + ticks as f64 / self.timescale as f64
    }
}

/// An opened MP4: its tables, ready to probe / estimate / trim.
pub struct Movie {
    path: std::path::PathBuf,
    file_size: u64,
    video: Track,
    audio: Vec<Track>,
}

/// The video track's samples on a clock that starts at its first frame.
struct VideoTimeline {
    samples: Vec<Sample>,
    /// Presentation time relative to `origin`, per sample.
    pts: Vec<f64>,
    origin: f64,
    duration: f64,
}

impl Movie {
    pub fn open(path: &Path) -> io::Result<Movie> {
        let mut f = File::open(path)?;
        let file_size = f.metadata()?.len();
        let moov = read_moov(&mut f, file_size)?;
        let kids = child_boxes(&moov)?;
        let mut r = Rd::new(need(&kids, b"mvhd")?.payload());
        let (ver, _) = r.full()?;
        r.skip(if ver == 1 { 16 } else { 8 })?;
        let movie_ts = r.u32()?;
        if movie_ts == 0 {
            return Err(bad("zero movie timescale"));
        }
        let (mut video, mut audio) = (None, Vec::new());
        for b in kids.iter().filter(|b| &b.kind == b"trak") {
            match Track::parse(b.payload(), movie_ts)? {
                Some(t) if t.is_video => {
                    if video.is_none() {
                        video = Some(t);
                    }
                }
                Some(t) => audio.push(t),
                None => {}
            }
        }
        let video = video.ok_or_else(|| bad("no video track"))?;
        Ok(Movie { path: path.to_path_buf(), file_size, video, audio })
    }

    /// Whether the video is HEVC, by the name of its sample entry.
    pub fn is_hevc(&self) -> bool {
        // 8 (stsd) + 4 (version) + 4 (count) + 4 (entry size) bytes, then the name.
        matches!(self.video.stsd.get(20..24), Some(b"hvc1" | b"hev1"))
    }

    fn video_timeline(&self) -> io::Result<VideoTimeline> {
        let samples = self.video.samples()?;
        if samples.is_empty() {
            return Err(bad("video track has no samples"));
        }
        let ts = self.video.timescale as f64;
        let raw: Vec<f64> = samples.iter().map(|s| self.video.pres(s)).collect();
        let origin = raw.iter().cloned().fold(f64::INFINITY, f64::min);
        let pts: Vec<f64> = raw.iter().map(|p| p - origin).collect();
        let mut end = 0f64;
        for (p, s) in pts.iter().zip(&samples) {
            end = end.max(p + s.delta as f64 / ts);
        }
        Ok(VideoTimeline { samples, pts, origin, duration: end })
    }

    pub fn probe(&self) -> io::Result<Probe> {
        let vt = self.video_timeline()?;
        let mut keyframes: Vec<f64> = vt.samples.iter().zip(&vt.pts).filter(|(s, _)| s.sync).map(|(_, p)| *p).collect();
        keyframes.sort_by(|a, b| a.total_cmp(b));
        let total_ticks: u64 = vt.samples.iter().map(|s| s.delta as u64).sum();
        let fps = if total_ticks > 0 { vt.samples.len() as f64 * self.video.timescale as f64 / total_ticks as f64 } else { 0.0 };
        let (mut width, mut height) = (self.video.tkhd.width >> 16, self.video.tkhd.height >> 16);
        if width == 0 || height == 0 {
            // avc1 or hvc1 sample entry: 8 (stsd) + 8 (entry hdr) + 6 + 2 + 16 bytes, then width/height.
            if let Some(b) = self.video.stsd.get(8 + 8 + 8 + 8 + 16..).filter(|b| b.len() >= 4) {
                width = u16::from_be_bytes([b[0], b[1]]) as u32;
                height = u16::from_be_bytes([b[2], b[3]]) as u32;
            }
        }
        Ok(Probe {
            duration_secs: vt.duration,
            width,
            height,
            fps: fps as f32,
            keyframes,
            audio_tracks: self.audio.len(),
            audio_names: self.audio.iter().map(Track::name).collect(),
            file_size: self.file_size,
            hevc: self.is_hevc(),
        })
    }

    pub fn estimate_size(&self, range: TrimRange) -> io::Result<u64> {
        self.estimate_size_with(range, &[])
    }

    /// The size with other sound: what to do with each audio track, in order.
    /// Tracks beyond the list are copied.
    pub fn estimate_size_with(&self, range: TrimRange, sounds: &[Action]) -> io::Result<u64> {
        let vt = self.video_timeline()?;
        let plan = self.plan(&vt, range)?;
        let mut total: u64 = vt.samples[plan.video.clone()].iter().map(|s| s.size as u64).sum();
        for a in plan.audio.iter().filter(|a| matches!(sounds.get(a.track), None | Some(Action::Copy))) {
            total += a.samples[a.range.clone()].iter().map(|s| s.size as u64).sum::<u64>();
        }
        let new = sounds.iter().filter(|s| matches!(s, Action::Mix(_))).count() as f64;
        Ok(total + (new * (plan.ve - plan.vs) * AAC_BITRATE as f64 / 8.0) as u64)
    }

    /// What a trim to `range` really keeps, on the preview's clock.
    pub fn kept(&self, range: TrimRange) -> io::Result<TrimRange> {
        let plan = self.plan(&self.video_timeline()?, range)?;
        Ok(TrimRange { start: plan.vs, end: plan.ve })
    }

    /// The packets of an audio track (0 = the first).
    pub fn sound(&self, track: usize) -> io::Result<SoundTrack> {
        let t = self.audio.get(track).ok_or_else(|| bad("no such audio track"))?;
        let (config, channels) = aac_config(&t.stsd)?;
        let origin = self.video_timeline()?.origin;
        let samples = t.samples()?;
        let times = samples.iter().map(|s| t.pres(s) - origin).collect();
        let src = SourceReader::new(File::open(&self.path)?, self.file_size);
        Ok(SoundTrack { config, rate: t.timescale, channels, times, samples, src })
    }

    /// Decide which samples of which tracks belong to `range`.
    fn plan(&self, vt: &VideoTimeline, range: TrimRange) -> io::Result<Plan> {
        if !range.start.is_finite() || !range.end.is_finite() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "trim range is not a number"));
        }
        let s = range.start.max(0.0);
        let e = range.end.min(vt.duration);
        if e <= s + EPS {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "trim range is empty"));
        }
        let n = vt.samples.len();
        // Start: the last keyframe (in decode order) shown at or before `s`.
        let mut first_key: Option<usize> = None;
        let mut a: Option<usize> = None;
        for i in 0..n {
            if !vt.samples[i].sync {
                continue;
            }
            first_key.get_or_insert(i);
            if vt.pts[i] <= s + EPS {
                a = Some(i);
            }
        }
        let a = a.or(first_key).ok_or_else(|| bad("video has no keyframe"))?;
        let vs = vt.pts[a];
        // End: the first frame shown at or after `e` starts the cut; frames
        // decoded after it that are shown before it (B-frames) stay.
        let end_t = (a..n).map(|i| vt.pts[i]).filter(|&p| p >= e - EPS).fold(f64::INFINITY, f64::min);
        let end_t = if end_t.is_finite() { end_t } else { vt.duration };
        let mut j = a;
        for i in a..n {
            if vt.pts[i] < end_t - EPS {
                j = i;
            }
        }
        let ve = if end_t > vs + EPS { end_t } else { vs + vt.samples[a].delta as f64 / self.video.timescale as f64 };

        let mut audio = Vec::new();
        for (ti, t) in self.audio.iter().enumerate() {
            let samples = t.samples()?;
            let ts = t.timescale as f64;
            let pa = |s: &Sample| t.pres(s) - vt.origin;
            let end_of = |s: &Sample| pa(s) + s.delta as f64 / ts;
            let Some(first) = samples.iter().position(|x| end_of(x) > vs + EPS) else { continue };
            let Some(last) = samples.iter().rposition(|x| pa(x) < ve - EPS) else { continue };
            if last < first {
                continue;
            }
            let pa0 = pa(&samples[first]);
            let (empty, skip) = if pa0 >= vs { (pa0 - vs, 0) } else { (0.0, ((vs - pa0) * ts).round() as i64) };
            let play_start = pa0.max(vs);
            let play_end = end_of(&samples[last]).min(ve);
            if play_end <= play_start + EPS {
                continue;
            }
            audio.push(AudioPlan { track: ti, samples, range: first..last + 1, empty, skip, play: play_end - play_start, window_start: vs });
        }
        Ok(Plan { video: a..j + 1, vs, ve, audio })
    }

    /// Lossless trim into `output` (see [`trim`]).
    pub fn trim(&self, output: &Path, range: TrimRange) -> io::Result<TrimResult> {
        self.trim_with(output, range, &[])
    }

    /// A trim with other sound: what goes in the place of each audio track, in
    /// order. Tracks beyond the list are copied, and so is the picture, always.
    pub fn trim_with(&self, output: &Path, range: TrimRange, sounds: &[Sound]) -> io::Result<TrimResult> {
        if let (Ok(a), Ok(b)) = (output.canonicalize(), self.path.canonicalize()) {
            if a == b {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "output must differ from input"));
            }
        }
        let vt = self.video_timeline()?;
        let plan = self.plan(&vt, range)?;
        let result = self.write_trimmed(&vt, &plan, output, sounds);
        if result.is_err() {
            let _ = std::fs::remove_file(output);
        }
        result
    }

    fn write_trimmed(&self, vt: &VideoTimeline, plan: &Plan, output: &Path, sounds: &[Sound]) -> io::Result<TrimResult> {
        let ms = |secs: f64| (secs * OUT_MOVIE_TS as f64).round().max(0.0) as u64;
        let vts = self.video.timescale as f64;

        // Build the output tracks.
        let mut out: Vec<OutTrack> = Vec::new();
        let vsamples = &vt.samples[plan.video.clone()];
        let dts0 = vsamples[0].dts;
        let first_off = (vsamples[0].cts as i64).max(0);
        let video_dur = ms(plan.ve - plan.vs);
        out.push(OutTrack {
            src: &self.video,
            samples: vsamples.iter().map(|s| Sample { dts: s.dts.saturating_sub(dts0), ..*s }).collect(),
            edits: vec![(video_dur, first_off)],
            sort_keys: vsamples.iter().map(|s| s.dts.saturating_sub(dts0) as f64 / vts).collect(),
            offsets: Vec::new(),
            new: None,
        });
        let new_stsd = aac_stsd();
        for (i, t) in self.audio.iter().enumerate() {
            match sounds.get(i) {
                None | Some(Sound::Copy) => {}
                Some(Sound::Drop) => continue,
                Some(Sound::New(aac)) => {
                    out.push(OutTrack::encoded(t, aac, &new_stsd, ms(plan.ve - plan.vs)));
                    continue;
                }
            }
            let Some(a) = plan.audio.iter().find(|a| a.track == i) else { continue };
            let kept = &a.samples[a.range.clone()];
            let d0 = kept[0].dts;
            let mut edits = Vec::new();
            if a.empty > 0.0 {
                edits.push((ms(a.empty), -1));
            }
            edits.push((ms(a.play), a.skip));
            out.push(OutTrack {
                src: t,
                samples: kept.iter().map(|s| Sample { dts: s.dts.saturating_sub(d0), ..*s }).collect(),
                edits,
                sort_keys: kept
                    .iter()
                    .map(|s| (t.pres(s) - vt.origin) - a.window_start)
                    .collect(),
                offsets: Vec::new(),
                new: None,
            });
        }

        // Interleave by time like the recorder does (video in decode order).
        let mut order: Vec<(f64, usize, usize)> = Vec::new();
        for (ti, t) in out.iter().enumerate() {
            for (si, k) in t.sort_keys.iter().enumerate() {
                order.push((*k, ti, si));
            }
        }
        order.sort_by(|a, b| a.0.total_cmp(&b.0));

        let ftyp = write_ftyp(self.is_hevc());
        let assign = |base: u64, out: &mut Vec<OutTrack>| -> u64 {
            for t in out.iter_mut() {
                t.offsets = vec![0; t.samples.len()];
            }
            let mut off = base;
            for &(_, ti, si) in &order {
                out[ti].offsets[si] = off;
                off += out[ti].samples[si].size as u64;
            }
            off - base
        };
        let payload = assign(0, &mut out);
        let moov_len = write_moov(self, &out).len() as u64;
        let mdat_hdr = 16u64;
        let base = ftyp.len() as u64 + moov_len + mdat_hdr;
        assign(base, &mut out);
        let moov = write_moov(self, &out);
        debug_assert_eq!(moov.len() as u64, moov_len);

        let mut w = io::BufWriter::with_capacity(1 << 20, File::create(output)?);
        w.write_all(&ftyp)?;
        w.write_all(&moov)?;
        w.write_all(&1u32.to_be_bytes())?;
        w.write_all(b"mdat")?;
        w.write_all(&(mdat_hdr + payload).to_be_bytes())?;
        let mut src = SourceReader::new(File::open(&self.path)?, self.file_size);
        for &(_, ti, si) in &order {
            let s = &out[ti].samples[si];
            match &out[ti].new {
                Some(new) => w.write_all(&new.packets[si])?,
                None => src.copy(s.offset, s.size as usize, &mut w)?,
            }
        }
        w.flush()?;
        Ok(TrimResult { start: plan.vs, end: plan.ve, size: base + payload })
    }
}

struct AudioPlan {
    track: usize,
    samples: Vec<Sample>,
    range: std::ops::Range<usize>,
    /// Seconds of silence before the first kept frame.
    empty: f64,
    /// Media ticks to skip at the start of the first kept frame.
    skip: i64,
    /// Seconds of audio that play.
    play: f64,
    window_start: f64,
}

struct Plan {
    video: std::ops::Range<usize>,
    vs: f64,
    ve: f64,
    audio: Vec<AudioPlan>,
}

struct OutTrack<'a> {
    src: &'a Track,
    /// Kept samples; `dts` rebased to start at 0, `offset` still the source offset.
    samples: Vec<Sample>,
    /// (duration in output movie ticks, media_time or -1 for an empty edit).
    edits: Vec<(u64, i64)>,
    sort_keys: Vec<f64>,
    offsets: Vec<u64>,
    /// Sound that isn't from the file. `src` still names the track.
    new: Option<NewSound<'a>>,
}

#[derive(Clone, Copy)]
struct NewSound<'a> {
    packets: &'a [Vec<u8>],
    stsd: &'a [u8],
}

impl<'a> OutTrack<'a> {
    /// `aac` in the place of `src`, playing for `duration` (movie ticks).
    fn encoded(src: &'a Track, aac: &'a Aac, stsd: &'a [u8], duration: u64) -> Self {
        let sample = |(i, p): (usize, &Vec<u8>)| Sample {
            size: p.len() as u32,
            offset: 0,
            dts: i as u64 * AAC_FRAME as u64,
            delta: AAC_FRAME,
            cts: 0,
            sync: true,
        };
        let samples: Vec<Sample> = aac.packets.iter().enumerate().map(sample).collect();
        let late = (aac.delay.min(0).unsigned_abs() as u64 * OUT_MOVIE_TS as u64 / AAC_RATE as u64).min(duration);
        let mut edits = vec![(duration - late, aac.delay.max(0) as i64)];
        if late > 0 {
            edits.insert(0, (late, -1));
        }
        Self {
            src,
            sort_keys: samples.iter().map(|s| (s.dts as f64 - aac.delay as f64) / AAC_RATE as f64).collect(),
            samples,
            edits,
            offsets: Vec::new(),
            new: Some(NewSound { packets: &aac.packets, stsd }),
        }
    }

    fn timescale(&self) -> u32 {
        if self.new.is_some() { AAC_RATE } else { self.src.timescale }
    }

    fn stsd(&self) -> &[u8] {
        self.new.map_or(&self.src.stsd, |n| n.stsd)
    }

    fn media_duration(&self) -> u64 {
        self.samples.iter().map(|s| s.delta as u64).sum()
    }
    fn track_duration(&self) -> u64 {
        self.edits.iter().fold(0u64, |a, e| a.saturating_add(e.0))
    }
}

// ---------------------------------------------------------------------------
// Sound

/// The packets of one audio track, for decoding.
pub struct SoundTrack {
    /// MPEG-4 AudioSpecificConfig.
    pub config: Vec<u8>,
    pub rate: u32,
    pub channels: u16,
    /// When each packet starts, in seconds from the first picture. Can be
    /// before it.
    times: Vec<f64>,
    samples: Vec<Sample>,
    src: SourceReader,
}

impl SoundTrack {
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn time(&self, i: usize) -> f64 {
        self.times[i]
    }

    /// The packet playing at `t` (the first one if it's before that).
    pub fn at(&self, t: f64) -> usize {
        self.times.partition_point(|&x| x <= t + EPS).saturating_sub(1)
    }

    /// All of it, untouched. None if it isn't the kind of sound `Aac` is, or
    /// has holes.
    pub fn whole(&mut self) -> io::Result<Option<Aac>> {
        let frame = AAC_FRAME as f64 / AAC_RATE as f64;
        // Some encoders add that there's no extra high band.
        let extra = self.config.strip_prefix(&AAC_CONFIG.to_be_bytes());
        let plain = matches!(extra, Some([] | [0x56, 0xe5, 0]));
        let ours = plain && self.channels == 2 && self.rate == AAC_RATE;
        let Some(&first) = self.times.first().filter(|_| ours) else { return Ok(None) };
        if self.times.iter().enumerate().any(|(i, t)| (t - first - i as f64 * frame).abs() > 0.001) {
            return Ok(None);
        }
        let packets = (0..self.len()).map(|i| self.read(i)).collect::<io::Result<_>>()?;
        Ok(Some(Aac { packets, delay: (-first * AAC_RATE as f64).round() as i32 }))
    }

    /// Bits per second.
    pub fn bitrate(&self) -> u32 {
        let bytes: u64 = self.samples.iter().map(|s| s.size as u64).sum();
        let secs = self.len() as f64 * AAC_FRAME as f64 / self.rate.max(1) as f64;
        if secs > 0.0 { (bytes as f64 * 8.0 / secs).ceil() as u32 } else { 0 }
    }

    pub fn read(&mut self, i: usize) -> io::Result<Vec<u8>> {
        let s = self.samples[i];
        let mut data = Vec::with_capacity(s.size as usize);
        self.src.copy(s.offset, s.size as usize, &mut data)?;
        Ok(data)
    }
}

/// The AudioSpecificConfig and channel count from an AAC track's stsd box.
fn aac_config(stsd: &[u8]) -> io::Result<(Vec<u8>, u16)> {
    let not_aac = || bad("the sound isn't AAC");
    let stsd = child_boxes(stsd)?;
    let entries = child_boxes(stsd.first().and_then(|b| b.payload().get(8..)).ok_or_else(not_aac)?)?;
    let entry = need(&entries, b"mp4a").map_err(|_| not_aac())?.payload();
    let channels = entry.get(16..18).map(|b| u16::from_be_bytes([b[0], b[1]])).ok_or_else(not_aac)?;
    let kids = child_boxes(entry.get(28..).ok_or_else(not_aac)?)?;
    let mut r = Rd::new(need(&kids, b"esds").map_err(|_| not_aac())?.payload());
    r.full()?;
    // Descriptors inside descriptors: a tag, a length of up to four bytes with
    // seven bits each, and the contents.
    let open = |r: &mut Rd, tag: u8| -> io::Result<usize> {
        if r.bytes(1)?[0] != tag {
            return Err(not_aac());
        }
        let mut len = 0usize;
        for _ in 0..4 {
            let b = r.bytes(1)?[0];
            len = len << 7 | (b & 0x7f) as usize;
            if b & 0x80 == 0 {
                break;
            }
        }
        Ok(len)
    };
    open(&mut r, 3)?; // ES_Descriptor
    r.skip(2)?;
    let flags = r.bytes(1)?[0];
    if flags & 0x80 != 0 {
        r.skip(2)?;
    }
    if flags & 0x40 != 0 {
        let n = r.bytes(1)?[0];
        r.skip(n as usize)?;
    }
    if flags & 0x20 != 0 {
        r.skip(2)?;
    }
    open(&mut r, 4)?; // DecoderConfigDescriptor
    r.skip(13)?;
    let len = open(&mut r, 5)?; // DecoderSpecificInfo
    let config = r.bytes(len)?.to_vec();
    if config.len() < 2 {
        return Err(not_aac());
    }
    Ok((config, channels))
}

/// The stsd box for `Aac`, like the recorder's.
fn aac_stsd() -> Vec<u8> {
    let mut m = W::new();
    m.begin_full(b"stsd", 0, 0);
    m.u32(1);
    m.begin(b"mp4a");
    m.zeros(6);
    m.u16(1);
    m.zeros(8);
    m.u16(2); // channels
    m.u16(16);
    m.u32(0);
    m.u32(AAC_RATE << 16);
    m.begin_full(b"esds", 0, 0);
    m.bytes(&[3, 25, 0, 0, 0]);
    m.bytes(&[4, 17, 0x40, 0x15, 0, 0, 0]);
    m.u32(AAC_BITRATE);
    m.u32(AAC_BITRATE);
    m.bytes(&[5, 2]);
    m.u16(AAC_CONFIG);
    m.bytes(&[6, 1, 2]);
    m.end();
    m.end();
    m.end();
    m.buf
}

// ---------------------------------------------------------------------------
// Reading sample data with a sliding buffer (never the whole file)

struct SourceReader {
    f: File,
    size: u64,
    buf: Vec<u8>,
    pos: u64,
}

impl SourceReader {
    const CAP: usize = 1 << 20;
    fn new(f: File, size: u64) -> Self {
        Self { f, size, buf: Vec::new(), pos: 0 }
    }
    fn copy(&mut self, off: u64, len: usize, w: &mut impl Write) -> io::Result<()> {
        let end = off.checked_add(len as u64).filter(|&e| e <= self.size).ok_or_else(|| bad("sample lies outside the file"))?;
        if len > Self::CAP {
            self.f.seek(SeekFrom::Start(off))?;
            let mut left = len;
            let mut tmp = vec![0u8; Self::CAP];
            while left > 0 {
                let n = left.min(Self::CAP);
                self.f.read_exact(&mut tmp[..n])?;
                w.write_all(&tmp[..n])?;
                left -= n;
            }
            return Ok(());
        }
        if !(off >= self.pos && end <= self.pos + self.buf.len() as u64) {
            let want = (Self::CAP as u64).min(self.size - off) as usize;
            self.buf.resize(want, 0);
            self.f.seek(SeekFrom::Start(off))?;
            self.f.read_exact(&mut self.buf)?;
            self.pos = off;
        }
        let a = (off - self.pos) as usize;
        w.write_all(&self.buf[a..a + len])
    }
}

// ---------------------------------------------------------------------------
// Writing

struct W {
    buf: Vec<u8>,
    stack: Vec<usize>,
}

impl W {
    fn new() -> Self {
        Self { buf: Vec::new(), stack: Vec::new() }
    }
    fn begin(&mut self, kind: &[u8; 4]) {
        self.stack.push(self.buf.len());
        self.u32(0);
        self.buf.extend_from_slice(kind);
    }
    fn begin_full(&mut self, kind: &[u8; 4], version: u8, flags: u32) {
        self.begin(kind);
        self.u32((version as u32) << 24 | flags);
    }
    fn end(&mut self) {
        let start = self.stack.pop().expect("unbalanced box");
        let size = (self.buf.len() - start) as u32;
        self.buf[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }
    fn zeros(&mut self, n: usize) {
        self.buf.resize(self.buf.len() + n, 0);
    }
}

fn write_ftyp(hevc: bool) -> Vec<u8> {
    let mut m = W::new();
    m.begin(b"ftyp");
    m.bytes(b"isom");
    m.u32(0x200);
    m.bytes(if hevc { b"isomiso2hvc1mp41" } else { b"isomiso2avc1mp41" });
    m.end();
    m.buf
}

fn clamp32(v: u64) -> u32 {
    v.min(u32::MAX as u64) as u32
}

fn write_moov(movie: &Movie, tracks: &[OutTrack]) -> Vec<u8> {
    let mut m = W::new();
    m.begin(b"moov");
    let movie_dur = tracks.iter().map(|t| t.track_duration()).max().unwrap_or(0);
    let next_id = tracks.iter().map(|t| t.src.id).max().unwrap_or(0) + 1;
    m.begin_full(b"mvhd", 0, 0);
    m.u32(0);
    m.u32(0);
    m.u32(OUT_MOVIE_TS);
    m.u32(clamp32(movie_dur));
    m.u32(0x0001_0000);
    m.u16(0x0100);
    m.zeros(10);
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        m.u32(v);
    }
    m.zeros(24);
    m.u32(next_id);
    m.end();
    let _ = movie;

    for t in tracks {
        let src = t.src;
        m.begin(b"trak");
        m.begin_full(b"tkhd", 0, src.tkhd.flags);
        m.u32(0);
        m.u32(0);
        m.u32(src.id);
        m.u32(0);
        m.u32(clamp32(t.track_duration()));
        m.zeros(8);
        m.u16(src.tkhd.layer);
        m.u16(src.tkhd.alt_group);
        m.u16(src.tkhd.volume);
        m.u16(0);
        for v in src.tkhd.matrix {
            m.u32(v);
        }
        m.u32(src.tkhd.width);
        m.u32(src.tkhd.height);
        m.end();

        m.begin(b"edts");
        m.begin_full(b"elst", 1, 0);
        m.u32(t.edits.len() as u32);
        for &(dur, mt) in &t.edits {
            m.u64(dur);
            m.u64(mt as u64);
            m.u32(0x0001_0000);
        }
        m.end();
        m.end();

        m.begin(b"mdia");
        m.begin_full(b"mdhd", 0, 0);
        m.u32(0);
        m.u32(0);
        m.u32(t.timescale());
        m.u32(clamp32(t.media_duration()));
        m.u16(src.lang);
        m.u16(0);
        m.end();
        m.begin(b"hdlr");
        m.bytes(&src.hdlr);
        m.end();
        m.begin(b"minf");
        if src.is_video {
            m.begin_full(b"vmhd", 0, 1);
            m.zeros(8);
        } else {
            m.begin_full(b"smhd", 0, 0);
            m.u32(0);
        }
        m.end();
        m.begin(b"dinf");
        m.begin_full(b"dref", 0, 0);
        m.u32(1);
        m.begin_full(b"url ", 0, 1);
        m.end();
        m.end();
        m.end();
        m.begin(b"stbl");
        m.bytes(t.stsd());

        m.begin_full(b"stts", 0, 0);
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for s in &t.samples {
            match runs.last_mut() {
                Some((c, d)) if *d == s.delta => *c += 1,
                _ => runs.push((1, s.delta)),
            }
        }
        m.u32(runs.len() as u32);
        for (c, d) in runs {
            m.u32(c);
            m.u32(d);
        }
        m.end();

        if src.is_video {
            if t.samples.iter().any(|s| s.cts != 0) {
                let neg = t.samples.iter().any(|s| s.cts < 0);
                m.begin_full(b"ctts", neg as u8, 0);
                let mut runs: Vec<(u32, i32)> = Vec::new();
                for s in &t.samples {
                    match runs.last_mut() {
                        Some((c, o)) if *o == s.cts => *c += 1,
                        _ => runs.push((1, s.cts)),
                    }
                }
                m.u32(runs.len() as u32);
                for (c, o) in runs {
                    m.u32(c);
                    m.u32(o as u32);
                }
                m.end();
            }
            m.begin_full(b"stss", 0, 0);
            let keys: Vec<u32> = t.samples.iter().enumerate().filter(|(_, s)| s.sync).map(|(i, _)| i as u32 + 1).collect();
            m.u32(keys.len() as u32);
            for k in keys {
                m.u32(k);
            }
            m.end();
        }

        m.begin_full(b"stsc", 0, 0);
        m.u32(1);
        m.u32(1);
        m.u32(1);
        m.u32(1);
        m.end();
        m.begin_full(b"stsz", 0, 0);
        m.u32(0);
        m.u32(t.samples.len() as u32);
        for s in &t.samples {
            m.u32(s.size);
        }
        m.end();
        m.begin_full(b"co64", 0, 0);
        m.u32(t.offsets.len() as u32);
        for &o in &t.offsets {
            m.u64(o);
        }
        m.end();
        m.end(); // stbl
        m.end(); // minf
        m.end(); // mdia
        m.end(); // trak
    }
    m.end();
    m.buf
}

// ---------------------------------------------------------------------------
// Tests that need access to internals: a test-only muxer that writes the same
// layout as the recorder's src/mux.rs (co64, one sample per chunk, empty edit
// on a late track, enabled/alternate-group flags, track names, moov first or
// last), built from the samples of the ffmpeg fixtures.

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod pirouette_layout {
    use super::*;
    use crate::mp4::common::*;

    struct MuxTrack {
        id: u32,
        video: bool,
        enabled: bool,
        alt_group: u16,
        name: &'static str,
        delay_ms: u32,
        stsd: Vec<u8>,
        timescale: u32,
        samples: Vec<(Vec<u8>, bool)>,
        deltas: Vec<u32>,
    }

    fn load(path: &Path, audio_index: Option<usize>) -> (Track, Vec<(Vec<u8>, bool)>) {
        let mov = Movie::open(path).unwrap();
        let bytes = std::fs::read(path).unwrap();
        let t = match audio_index {
            None => mov.video,
            Some(i) => mov.audio.into_iter().nth(i).unwrap(),
        };
        let data = t.samples().unwrap().iter().map(|s| (bytes[s.offset as usize..s.offset as usize + s.size as usize].to_vec(), s.sync)).collect();
        (t, data)
    }

    fn make_tracks(audio2_delay_ms: u32) -> Vec<MuxTrack> {
        let (v, vdata) = load(&fixture("basic.mp4"), None);
        let (a1, a1data) = load(&fixture("two_audio.mp4"), Some(0));
        let (a2, a2data) = load(&fixture("two_audio.mp4"), Some(1));
        let deltas = |t: &Track| t.samples().unwrap().iter().map(|s| s.delta).collect::<Vec<_>>();
        vec![
            MuxTrack { id: 1, video: true, enabled: true, alt_group: 0, name: "VideoHandler", delay_ms: 0, stsd: v.stsd.clone(), timescale: v.timescale, deltas: deltas(&v), samples: vdata },
            MuxTrack { id: 2, video: false, enabled: true, alt_group: 1, name: "Mix", delay_ms: 0, stsd: a1.stsd.clone(), timescale: a1.timescale, deltas: deltas(&a1), samples: a1data },
            MuxTrack { id: 3, video: false, enabled: false, alt_group: 1, name: "Microphone", delay_ms: audio2_delay_ms, stsd: a2.stsd.clone(), timescale: a2.timescale, deltas: deltas(&a2), samples: a2data },
        ]
    }

    fn moov(tracks: &[MuxTrack], offsets: &[Vec<u64>]) -> Vec<u8> {
        let mut m = W::new();
        let dur_ms = |t: &MuxTrack| t.deltas.iter().map(|&d| d as u64).sum::<u64>() * 1000 / t.timescale as u64 + t.delay_ms as u64;
        m.begin(b"moov");
        m.begin_full(b"mvhd", 0, 0);
        m.u32(0);
        m.u32(0);
        m.u32(1000);
        m.u32(tracks.iter().map(dur_ms).max().unwrap() as u32);
        m.u32(0x0001_0000);
        m.u16(0x0100);
        m.zeros(10);
        for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
            m.u32(v);
        }
        m.zeros(24);
        m.u32(tracks.len() as u32 + 1);
        m.end();
        for (t, offs) in tracks.iter().zip(offsets) {
            m.begin(b"trak");
            m.begin_full(b"tkhd", 0, if t.enabled { 3 } else { 2 });
            m.u32(0);
            m.u32(0);
            m.u32(t.id);
            m.u32(0);
            m.u32(dur_ms(t) as u32);
            m.zeros(8);
            m.u16(0);
            m.u16(t.alt_group);
            m.u16(if t.video { 0 } else { 0x0100 });
            m.u16(0);
            for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
                m.u32(v);
            }
            let (w, h) = if t.video { (320u32, 180u32) } else { (0, 0) };
            m.u32(w << 16);
            m.u32(h << 16);
            m.end();
            if t.delay_ms > 0 {
                m.begin(b"edts");
                m.begin_full(b"elst", 0, 0);
                m.u32(2);
                m.u32(t.delay_ms);
                m.u32(u32::MAX);
                m.u32(0x0001_0000);
                m.u32((dur_ms(t) - t.delay_ms as u64) as u32);
                m.u32(0);
                m.u32(0x0001_0000);
                m.end();
                m.end();
            }
            m.begin(b"mdia");
            m.begin_full(b"mdhd", 0, 0);
            m.u32(0);
            m.u32(0);
            m.u32(t.timescale);
            m.u32(t.deltas.iter().sum());
            m.u16(0x55c4);
            m.u16(0);
            m.end();
            m.begin_full(b"hdlr", 0, 0);
            m.u32(0);
            m.bytes(if t.video { b"vide" } else { b"soun" });
            m.zeros(12);
            m.bytes(t.name.as_bytes());
            m.buf.push(0);
            m.end();
            m.begin(b"minf");
            if t.video {
                m.begin_full(b"vmhd", 0, 1);
                m.zeros(8);
            } else {
                m.begin_full(b"smhd", 0, 0);
                m.u32(0);
            }
            m.end();
            m.begin(b"dinf");
            m.begin_full(b"dref", 0, 0);
            m.u32(1);
            m.begin_full(b"url ", 0, 1);
            m.end();
            m.end();
            m.end();
            m.begin(b"stbl");
            m.bytes(&t.stsd);
            m.begin_full(b"stts", 0, 0);
            m.u32(t.deltas.len() as u32);
            for &d in &t.deltas {
                m.u32(1); // deliberately unmerged runs
                m.u32(d);
            }
            m.end();
            if t.video {
                m.begin_full(b"stss", 0, 0);
                let keys: Vec<u32> = t.samples.iter().enumerate().filter(|(_, s)| s.1).map(|(i, _)| i as u32 + 1).collect();
                m.u32(keys.len() as u32);
                for k in keys {
                    m.u32(k);
                }
                m.end();
            }
            m.begin_full(b"stsc", 0, 0);
            for v in [1u32, 1, 1, 1] {
                m.u32(v);
            }
            m.end();
            m.begin_full(b"stsz", 0, 0);
            m.u32(0);
            m.u32(t.samples.len() as u32);
            for s in &t.samples {
                m.u32(s.0.len() as u32);
            }
            m.end();
            m.begin_full(b"co64", 0, 0);
            m.u32(offs.len() as u32);
            for &o in offs {
                m.u64(o);
            }
            m.end();
            m.end();
            m.end();
            m.end();
            m.end();
        }
        m.end();
        m.buf
    }

    /// Write an Pirouette-layout file. Samples are interleaved by time.
    fn mux(path: &Path, moov_first: bool, tracks: &[MuxTrack]) {
        let mut order: Vec<(f64, usize, usize)> = Vec::new();
        for (ti, t) in tracks.iter().enumerate() {
            let mut dts = 0u64;
            for (si, d) in t.deltas.iter().enumerate() {
                order.push((t.delay_ms as f64 / 1000.0 + dts as f64 / t.timescale as f64, ti, si));
                dts += *d as u64;
            }
        }
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let offsets_for = |base: u64| {
            let mut offs: Vec<Vec<u64>> = tracks.iter().map(|t| vec![0; t.samples.len()]).collect();
            let mut o = base;
            for &(_, ti, si) in &order {
                offs[ti][si] = o;
                o += tracks[ti].samples[si].0.len() as u64;
            }
            (offs, o - base)
        };
        let ftyp = write_ftyp(false);
        let (_, payload) = offsets_for(0);
        let mut out = ftyp.clone();
        let (moov_bytes, base);
        if moov_first {
            let len = moov(tracks, &offsets_for(0).0).len() as u64;
            base = ftyp.len() as u64 + len + 16;
            moov_bytes = moov(tracks, &offsets_for(base).0);
            assert_eq!(moov_bytes.len() as u64, len);
            out.extend_from_slice(&moov_bytes);
        } else {
            base = ftyp.len() as u64 + 16;
            moov_bytes = moov(tracks, &offsets_for(base).0);
        }
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&(16 + payload).to_be_bytes());
        for &(_, ti, si) in &order {
            out.extend_from_slice(&tracks[ti].samples[si].0);
        }
        if !moov_first {
            out.extend_from_slice(&moov_bytes);
        }
        std::fs::write(path, out).unwrap();
    }

    fn trim_and_check(src: &Path, req: TrimRange, tag: &str) {
        let p = probe(src).unwrap();
        let out = scratch(&format!("al-{tag}-{:.1}-{:.1}.mp4", req.start, req.end));
        let res = trim(src, &out, req).unwrap();
        let frame = 1.0 / p.fps as f64;
        assert!(res.start <= req.start + 1e-6 && req.start < res.start + 1.0 + 1e-6, "{res:?}");
        assert!(res.end >= req.end.min(p.duration_secs) - 1e-4 && res.end <= req.end.min(p.duration_secs) + frame + 1e-4, "{res:?}");
        let o = probe(&out).unwrap();
        assert_eq!(o.audio_tracks, 2);
        assert!((o.duration_secs - (res.end - res.start)).abs() < frame + 1e-3);
        assert_eq!(top_level_boxes(&out), ["ftyp", "moov", "mdat"]);
        // Track flags, alternate group and names survive.
        let m = Movie::open(&out).unwrap();
        assert_eq!((m.audio[0].tkhd.flags, m.audio[0].tkhd.alt_group, m.audio[0].tkhd.volume), (3, 1, 0x100));
        assert_eq!((m.audio[1].tkhd.flags, m.audio[1].tkhd.alt_group), (2, 1));
        assert_eq!(m.video.tkhd.flags, 3);
        let name = |t: &Track| String::from_utf8_lossy(&t.hdlr[24..]).trim_end_matches('\0').to_string();
        assert_eq!((name(&m.audio[0]).as_str(), name(&m.audio[1]).as_str()), ("Mix", "Microphone"));
        assert_eq!(m.video.stsd, Movie::open(src).unwrap().video.stsd, "stsd copied verbatim");
        assert_eq!(m.audio[0].id, 2);
        assert_eq!(m.audio[1].id, 3);
        if have_ffmpeg() {
            let f = ffprobe(&out);
            let v = dur(f.of_type("video")[0]);
            assert!((v - (res.end - res.start)).abs() < frame + 1e-3, "video {v}");
            for a in f.of_type("audio") {
                // ffprobe reports a late track's duration without its start offset.
                let start: f64 = a.get("start_time").and_then(|x| x.parse().ok()).unwrap_or(0.0);
                assert!((start + dur(a) - v).abs() <= 0.040, "audio {start}+{} vs video {v} ({req:?} {tag})", dur(a));
            }
            let err = decode_errors(&out);
            assert!(err.is_empty(), "decode errors: {err}");
            assert_eq!(decoded_frames(&out), ((res.end - res.start) * p.fps as f64).round() as u64);
        }
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn pirouette_layout_files_trim_losslessly() {
        for (moov_first, delay) in [(true, 500u32), (false, 500), (true, 0)] {
            let src = scratch(&format!("pirouette-{moov_first}-{delay}.mp4"));
            mux(&src, moov_first, &make_tracks(delay));
            let p = probe(&src).unwrap();
            assert_eq!(p.audio_tracks, 2);
            assert!((p.duration_secs - 3.0).abs() < 0.05, "{p:?}");
            assert_eq!(p.keyframes.len(), 3);
            if have_ffmpeg() {
                assert_eq!(decode_errors(&src), "", "the test muxer's own output must be valid");
                let f = ffprobe(&src);
                assert_eq!(f.of_type("audio").len(), 2);
            }
            let tag = format!("{moov_first}{delay}");
            for (s, e) in [(0.0, 2.0), (0.3, 1.2), (1.0, 3.0), (1.3, 2.7), (2.6, 3.0), (0.0, 3.0)] {
                trim_and_check(&src, TrimRange { start: s, end: e }, &tag);
            }
            let _ = std::fs::remove_file(&src);
        }
    }

    /// What ffmpeg hears on an audio track, as 48 kHz mono samples.
    fn heard(path: &Path, track: usize) -> Vec<i16> {
        let map = format!("0:a:{track}");
        let out = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-map", &map, "-ac", "1", "-ar", "48000", "-f", "s16le", "-"])
            .output()
            .unwrap();
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        out.stdout.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect()
    }

    #[test]
    fn sounds_can_be_replaced_and_left_out() {
        let src = scratch("pirouette-sounds.mp4");
        mux(&src, true, &make_tracks(0));
        let m = Movie::open(&src).unwrap();
        assert_eq!(m.probe().unwrap().audio_names, ["Mix", "Microphone"]);
        let range = TrimRange { start: 1.2, end: 2.5 };
        let kept = m.kept(range).unwrap();
        assert!((kept.start - 1.0).abs() < 1e-6 && (kept.end - 2.5).abs() < 0.05, "{kept:?}");

        // The other track's packets stand in for newly encoded ones. ffmpeg's
        // encoder puts 1024 samples in front.
        let mut mic = m.sound(1).unwrap();
        assert_eq!((mic.rate, mic.channels), (48_000, 2));
        let packets: Vec<Vec<u8>> = (0..mic.len()).map(|i| mic.read(i).unwrap()).collect();
        let n = ((kept.end - kept.start) * 48_000.0) as usize / 1024 + 2;
        let aac = Aac { packets: packets[..n].to_vec(), delay: 1024 };
        let out = scratch("pirouette-sounds-out.mp4");
        let result = m.trim_with(&out, range, &[Sound::New(aac.clone()), Sound::Drop]).unwrap();
        let t = Movie::open(&out).unwrap();
        assert_eq!(t.probe().unwrap().audio_names, ["Mix"]);
        assert_eq!(result.size, std::fs::metadata(&out).unwrap().len());
        assert_eq!((t.audio[0].tkhd.flags, t.audio[0].media_time, t.audio[0].timescale), (3, 1024, 48_000));
        assert_eq!(t.audio[0].stsd, aac_stsd());
        let mut new = t.sound(0).unwrap();
        assert_eq!((new.config.as_slice(), new.channels, new.len()), ([0x11, 0x90].as_slice(), 2, n));
        assert!((new.time(0) + 1024.0 / 48_000.0).abs() < 1e-9 && new.time(1).abs() < 1e-9);
        assert_eq!((new.at(-1.0), new.at(0.0), new.at(0.03)), (0, 1, 2));
        assert_eq!(new.read(n - 1).unwrap(), aac.packets[n - 1]);
        // The picture is the same as in any other trim.
        let plain = scratch("pirouette-sounds-plain.mp4");
        m.trim(&plain, range).unwrap();
        let frames = |p: &Path| load(p, None).1;
        assert_eq!(frames(&out), frames(&plain));

        // No sound at all.
        m.trim_with(&out, range, &[Sound::Drop, Sound::Drop]).unwrap();
        assert_eq!(probe(&out).unwrap().audio_tracks, 0);
        if have_ffmpeg() {
            assert_eq!(decode_errors(&out), "");
        }
        // A copy next to a new one.
        m.trim_with(&out, range, &[Sound::Copy, Sound::New(aac)]).unwrap();
        assert_eq!(probe(&out).unwrap().audio_names, ["Mix", "Microphone"]);

        let size = |a: &[Action]| m.estimate_size_with(range, a).unwrap();
        let mix = Action::Mix(vec![(0, 0.5)]);
        assert_eq!(size(&[]), size(&[Action::Copy, Action::Copy]));
        let silent = size(&[Action::Drop, Action::Drop]);
        assert!(silent < size(&[Action::Drop]) && size(&[Action::Drop]) < size(&[]));
        let grown = size(&[mix, Action::Drop]) - silent;
        assert_eq!(grown, ((kept.end - kept.start) * 24_000.0) as u64);
        for f in [&src, &out, &plain] {
            let _ = std::fs::remove_file(f);
        }
    }

    /// Sound encoded with a known delay lands exactly where it was.
    #[test]
    fn new_sound_is_in_time() {
        if !have_ffmpeg() {
            return;
        }
        // 3 s of silence with a click at 0.7 s, as an ffmpeg-made AAC track.
        let made = scratch("click.mp4");
        let click = "aevalsrc='if(between(t,0.7,0.702),0.8,0)':s=48000:d=3:c=stereo";
        let ok = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(fixture("basic.mp4"))
            .args(["-f", "lavfi", "-i", click, "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac"])
            .arg(&made)
            .status()
            .unwrap();
        assert!(ok.success());
        let loudest = |v: &[i16]| v.iter().enumerate().max_by_key(|(_, s)| s.unsigned_abs()).unwrap().0 as f64 / 48_000.0;
        let before = loudest(&heard(&made, 0));
        assert!((before - 0.701).abs() < 0.003, "{before}");
        let m = Movie::open(&made).unwrap();
        let mut s = m.sound(0).unwrap();
        let packets = (0..s.len()).map(|i| s.read(i).unwrap()).collect();
        let out = scratch("click-out.mp4");
        m.trim_with(&out, TrimRange { start: 0.0, end: 2.0 }, &[Sound::New(Aac { packets, delay: 1024 })]).unwrap();
        assert_eq!(decode_errors(&out), "");
        let after = loudest(&heard(&out, 0));
        assert!((after - before).abs() < 0.0002, "{before} {after}");
        for f in [&made, &out] {
            let _ = std::fs::remove_file(f);
        }
    }

    /// What compressing does: the picture is made anew, and the sound comes
    /// from the original, packet for packet and at the same time.
    #[test]
    fn sound_moves_to_another_picture_untouched() {
        let made = scratch("join-picture.mp4");
        mux(&made, false, &make_tracks(0));
        for late in [0, 500] {
            let src = scratch("join-src.mp4");
            mux(&src, true, &make_tracks(late));
            let mut from = Movie::open(&src).unwrap().sound(1).unwrap();
            let aac = from.whole().unwrap().unwrap();
            assert_eq!(aac.delay, -48 * late as i32);
            assert!(from.bitrate() > 0);
            let out = scratch("join-out.mp4");
            assert_eq!(join(&made, aac.clone(), &out).unwrap(), std::fs::metadata(&out).unwrap().len());
            let m = Movie::open(&out).unwrap();
            assert_eq!(m.audio.len(), 1);
            let mut to = m.sound(0).unwrap();
            assert_eq!(to.whole().unwrap().unwrap(), aac);
            assert!((to.time(0) - from.time(0)).abs() < 1e-6, "{} {}", to.time(0), from.time(0));
            assert_eq!(load(&out, None).1, load(&made, None).1, "the picture");
            if have_ffmpeg() {
                assert_eq!(decode_errors(&out), "");
            }
            for f in [&src, &out] {
                let _ = std::fs::remove_file(f);
            }
        }
        let _ = std::fs::remove_file(&made);
        // Another rate isn't ours to move.
        let other = Path::new(env!("CARGO_MANIFEST_DIR")).join("../pirouette-media/tests/sounds.mp4");
        assert!(Movie::open(&other).unwrap().sound(2).unwrap().whole().unwrap().is_none());
    }

    #[test]
    fn late_audio_track_keeps_its_offset() {
        // Track 3 starts 0.5 s late. Trimming from 0.0 must keep an empty edit
        // of 500 ms; trimming from 1.0 must instead skip into the audio.
        let src = scratch("pirouette-late.mp4");
        mux(&src, true, &make_tracks(500));
        let out = scratch("pirouette-late-out.mp4");
        trim(&src, &out, TrimRange { start: 0.0, end: 2.0 }).unwrap();
        let m = Movie::open(&out).unwrap();
        assert!((m.audio[1].delay - 0.5).abs() < 1e-9, "delay {}", m.audio[1].delay);
        assert!(m.audio[0].delay == 0.0);
        trim(&src, &out, TrimRange { start: 1.0, end: 2.0 }).unwrap();
        let m = Movie::open(&out).unwrap();
        // Window starts at 1.0; late track frames begin at 0.5 + n*1024/48000.
        // First kept frame is the one containing 1.0, so 0 <= skip < one frame.
        assert_eq!(m.audio[1].delay, 0.0);
        assert!((0..1024).contains(&m.audio[1].media_time), "media_time {}", m.audio[1].media_time);
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&src);
    }
}
