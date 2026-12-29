//! Minimal MP4 writer for H.264 or HEVC + AAC-LC. Clips are written with the moov box
//! before mdat ("faststart") so they start playing immediately when uploaded
//! somewhere. Recordings are streamed to disk as they happen, so their moov box
//! goes at the end once the sample tables are known.
//!
//! With several audio tracks, the first is the full mix and the only one marked
//! enabled; the rest share its alternate group, so players pick one (the mix)
//! while video editors import them all.

use crate::prelude::*;

use alloc::sync::Arc;

use crate::rt::fs::{BufWriter, File};
use crate::rt::{self, error};

use crate::clock::SECOND;
use crate::ring::{Clip, Data, Packet, VideoFormat};

pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u16 = 2;
pub const AUDIO_BITRATE: u32 = 192_000;
const AAC_FRAME: u32 = 1024;

const MOVIE_TIMESCALE: u32 = 1000;
const VIDEO_TIMESCALE: u32 = 90_000;
const VIDEO_TRACK: u32 = 1;

// ---------------------------------------------------------------------------
// Annex B helpers

/// Iterate NAL units in an Annex B byte stream (start codes stripped).
fn nal_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    // Look at the third byte first: unless it's 0 or 1, no start code begins at
    // any of these three positions, so most of the data is skipped.
    while i + 3 <= data.len() {
        if data[i + 2] > 1 {
            i += 3;
        } else if data[i + 2] == 1 {
            if data[i] == 0 && data[i + 1] == 0 {
                starts.push(i + 3);
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends: Vec<usize> = starts.iter().skip(1).map(|&s| s - 3).chain([data.len()]).collect();
    starts.into_iter().zip(ends).map(move |(s, e)| {
        // A 4-byte start code leaves a zero at the end of the previous NAL.
        let mut e = e;
        while e > s && data[e - 1] == 0 {
            e -= 1;
        }
        &data[s..e]
    })
}

/// How the video is encoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Codec {
    #[default]
    H264,
    Hevc,
}

/// SPS and PPS, or for HEVC VPS, SPS and PPS.
pub type ParamSets = Vec<Vec<u8>>;

impl Codec {
    pub const ALL: [Codec; 2] = [Codec::H264, Codec::Hevc];

    /// What config.toml calls it.
    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "HEVC",
        }
    }

    fn nal_type(self, nal: &[u8]) -> u8 {
        let first = nal.first().copied().unwrap_or(0);
        match self {
            Codec::H264 => first & 0x1f,
            Codec::Hevc => first >> 1 & 0x3f,
        }
    }

    /// The NAL types that make up its parameter sets, in order.
    fn param_types(self) -> &'static [u8] {
        match self {
            Codec::H264 => &[7, 8],
            Codec::Hevc => &[32, 33, 34],
        }
    }

    /// NALs that belong in the sample data. Parameter sets live in the sample
    /// entry, and access unit delimiters and filler are pointless in MP4.
    fn keeps(self, nal: &[u8]) -> bool {
        let kind = self.nal_type(nal);
        let pointless = match self {
            Codec::H264 => [9, 12],
            Codec::Hevc => [35, 38],
        };
        !nal.is_empty() && !pointless.contains(&kind) && !self.param_types().contains(&kind)
    }

    /// How large a packet gets in an MP4.
    fn sample_size(self, annexb: &[u8]) -> u32 {
        nal_units(annexb).filter(|n| self.keeps(n)).map(|n| 4 + n.len() as u32).sum()
    }

    /// Hand over a packet the way an MP4 has it: each NAL after its length.
    pub fn sample(self, annexb: &[u8], mut out: impl FnMut(&[u8]) -> rt::Result<()>) -> rt::Result<()> {
        for nal in nal_units(annexb).filter(|n| self.keeps(n)) {
            out(&(nal.len() as u32).to_be_bytes())?;
            out(nal)?;
        }
        Ok(())
    }
}

/// The parameter sets from the first of `sources` that has them all.
pub(crate) fn find_param_sets<'a>(codec: Codec, sources: impl IntoIterator<Item = &'a [u8]>) -> Option<ParamSets> {
    sources.into_iter().find_map(|data| {
        let sets: ParamSets = codec
            .param_types()
            .iter()
            .map(|&kind| nal_units(data).find(|n| codec.nal_type(n) == kind).map(|n| n.to_vec()))
            .collect::<Option<_>>()?;
        let usable = match codec {
            Codec::H264 => sets[0].len() >= 4,
            Codec::Hevc => hevc_profile(&sets[1]).is_some(),
        };
        usable.then_some(sets)
    })
}

/// The start of an HEVC SPS without the bytes that keep start codes out of it:
/// the NAL header, a byte about layers, and 12 with profile, tier and level.
fn hevc_profile(sps: &[u8]) -> Option<[u8; 15]> {
    let mut out = [0; 15];
    let (mut n, mut zeros) = (0, 0);
    for &b in sps {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out[n] = b;
        n += 1;
        if n == out.len() {
            return Some(out);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Box building

struct Mp4 {
    buf: Vec<u8>,
    stack: Vec<usize>,
}

impl Mp4 {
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
        let start = self.stack.pop().unwrap();
        let size = (self.buf.len() - start) as u32;
        self.buf[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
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
    fn matrix(&mut self) {
        for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
            self.u32(v);
        }
    }
}

/// The same length for every codec: a recording fills it in at the end.
fn ftyp(codec: Codec) -> Vec<u8> {
    let mut m = Mp4::new();
    m.begin(b"ftyp");
    m.bytes(b"isom");
    m.u32(0x200);
    m.bytes(match codec {
        Codec::H264 => b"isomiso2avc1mp41",
        Codec::Hevc => b"isomiso2hvc1mp41",
    });
    m.end();
    m.buf
}

struct Track {
    id: u32,
    timescale: u32,
    sizes: Vec<u32>,
    offsets: Vec<u64>,
    /// Run-length encoded (count, delta) sample durations.
    stts: Vec<(u32, u32)>,
    /// Run-length encoded (count, offset) composition offsets; empty when
    /// frames are never reordered.
    ctts: Vec<(u32, i32)>,
    /// 1-based sample numbers of sync samples (video only).
    sync: Vec<u32>,
    duration: u64,
    /// Delay before the first sample, in movie timescale.
    start_offset: u64,
}

impl Track {
    fn new(id: u32, timescale: u32) -> Self {
        Self {
            id,
            timescale,
            sizes: Vec::new(),
            offsets: Vec::new(),
            stts: Vec::new(),
            ctts: Vec::new(),
            sync: Vec::new(),
            duration: 0,
            start_offset: 0,
        }
    }

    /// Video sample table from presentation times (shared clock), in decode
    /// order. Decode times are the sorted presentation times, which also covers
    /// encoders that emit B-frames (their reordering goes into ctts). Durations
    /// come from timestamp deltas so dropped frames keep the clip in sync with
    /// audio.
    fn video(pts: &[i64], t0: i64, keys: &[bool], sizes: Vec<u32>, fps: u32) -> Self {
        let mut t = Self::new(VIDEO_TRACK, VIDEO_TIMESCALE);
        let pts: Vec<i64> = pts.iter().map(|&p| to_scale(p - t0, VIDEO_TIMESCALE) as i64).collect();
        let mut dts = pts.clone();
        dts.sort_unstable();
        let nominal = VIDEO_TIMESCALE / fps.max(1);
        for (i, &key) in keys.iter().enumerate() {
            if key {
                t.sync.push(i as u32 + 1);
            }
            let d = dts.get(i + 1).map_or(nominal, |next| (next - dts[i]) as u32);
            t.push_duration(d.max(1));
        }
        if pts != dts {
            for (p, d) in pts.iter().zip(&dts) {
                let offset = (p - d) as i32;
                match t.ctts.last_mut() {
                    Some((count, o)) if *o == offset => *count += 1,
                    _ => t.ctts.push((1, offset)),
                }
            }
        }
        t.sizes = sizes;
        t
    }

    /// Audio sample table: back-to-back AAC frames starting at `first_pts`.
    fn audio(id: u32, first_pts: i64, t0: i64, sizes: Vec<u32>) -> Self {
        let mut t = Self::new(id, AUDIO_RATE);
        t.start_offset = to_scale(first_pts - t0, MOVIE_TIMESCALE);
        for _ in 0..sizes.len() {
            t.push_duration(AAC_FRAME);
        }
        t.sizes = sizes;
        t
    }

    fn push_duration(&mut self, d: u32) {
        match self.stts.last_mut() {
            Some((count, delta)) if *delta == d => *count += 1,
            _ => self.stts.push((1, d)),
        }
        self.duration += d as u64;
    }

    fn movie_duration(&self) -> u32 {
        (self.duration * MOVIE_TIMESCALE as u64 / self.timescale as u64) as u32
    }

    fn write_stbl_tables(&self, m: &mut Mp4) {
        m.begin_full(b"stts", 0, 0);
        m.u32(self.stts.len() as u32);
        for &(count, delta) in &self.stts {
            m.u32(count);
            m.u32(delta);
        }
        m.end();

        if !self.ctts.is_empty() {
            m.begin_full(b"ctts", 1, 0); // version 1: signed offsets
            m.u32(self.ctts.len() as u32);
            for &(count, offset) in &self.ctts {
                m.u32(count);
                m.u32(offset as u32);
            }
            m.end();
        }

        if self.id == VIDEO_TRACK {
            m.begin_full(b"stss", 0, 0);
            m.u32(self.sync.len() as u32);
            for &s in &self.sync {
                m.u32(s);
            }
            m.end();
        }

        // One sample per chunk keeps the bookkeeping trivial.
        m.begin_full(b"stsc", 0, 0);
        m.u32(1);
        m.u32(1);
        m.u32(1);
        m.u32(1);
        m.end();

        m.begin_full(b"stsz", 0, 0);
        m.u32(0);
        m.u32(self.sizes.len() as u32);
        for &s in &self.sizes {
            m.u32(s);
        }
        m.end();

        m.begin_full(b"co64", 0, 0);
        m.u32(self.offsets.len() as u32);
        for &o in &self.offsets {
            m.u64(o);
        }
        m.end();
    }

    fn write_header(&self, m: &mut Mp4, width: u32, height: u32) {
        let audio = self.id != VIDEO_TRACK;
        // Only the first audio track is enabled; the others are alternatives.
        let enabled = self.id <= VIDEO_TRACK + 1;
        m.begin_full(b"tkhd", 0, if enabled { 3 } else { 2 }); // enabled | in movie
        m.u32(0);
        m.u32(0);
        m.u32(self.id);
        m.u32(0);
        m.u32(self.movie_duration() + self.start_offset as u32);
        m.zeros(8);
        m.u16(0); // layer
        m.u16(if audio { 1 } else { 0 }); // alternate group
        m.u16(if audio { 0x0100 } else { 0 }); // volume
        m.u16(0);
        m.matrix();
        m.u32(width << 16);
        m.u32(height << 16);
        m.end();

        if self.start_offset > 0 {
            m.begin(b"edts");
            m.begin_full(b"elst", 0, 0);
            m.u32(2);
            m.u32(self.start_offset as u32); // empty edit
            m.u32(u32::MAX); // media_time = -1
            m.u32(0x0001_0000);
            m.u32(self.movie_duration());
            m.u32(0);
            m.u32(0x0001_0000);
            m.end();
            m.end();
        }
    }

    fn write_mdhd(&self, m: &mut Mp4, handler: &[u8; 4], name: &str) {
        m.begin_full(b"mdhd", 0, 0);
        m.u32(0);
        m.u32(0);
        m.u32(self.timescale);
        m.u32(self.duration as u32);
        m.u16(0x55c4); // "und"
        m.u16(0);
        m.end();

        m.begin_full(b"hdlr", 0, 0);
        m.u32(0);
        m.bytes(handler);
        m.zeros(12);
        m.bytes(name.as_bytes());
        m.u8(0);
        m.end();
    }
}

fn write_dinf(m: &mut Mp4) {
    m.begin(b"dinf");
    m.begin_full(b"dref", 0, 0);
    m.u32(1);
    m.begin_full(b"url ", 0, 1);
    m.end();
    m.end();
    m.end();
}

/// The box that tells a decoder what's coming.
fn write_codec_config(m: &mut Mp4, codec: Codec, params: &[Vec<u8>]) {
    match codec {
        Codec::H264 => {
            let (sps, pps) = (&params[0], &params[1]);
            m.begin(b"avcC");
            m.u8(1);
            m.u8(sps[1]);
            m.u8(sps[2]);
            m.u8(sps[3]);
            m.u8(0xff); // 4-byte NAL lengths
            m.u8(0xe1); // 1 SPS
            m.u16(sps.len() as u16);
            m.bytes(sps);
            m.u8(1);
            m.u16(pps.len() as u16);
            m.bytes(pps);
        }
        Codec::Hevc => {
            let about = hevc_profile(&params[1]).unwrap_or_default();
            let (layers, nested) = ((about[2] >> 1 & 7) + 1, about[2] & 1);
            m.begin(b"hvcC");
            m.u8(1);
            m.bytes(&about[3..]); // profile, compatibility, constraints, level
            m.u16(0xf000); // no word on slices...
            m.u8(0xfc); // ...or parallel decoding
            m.u8(0xfc | 1); // 4:2:0
            m.u8(0xf8); // 8 bits of luma
            m.u8(0xf8); // and chroma
            m.u16(0); // average frame rate: not said
            m.u8(layers << 3 | nested << 2 | 3); // 4-byte NAL lengths
            m.u8(params.len() as u8);
            for (kind, set) in codec.param_types().iter().zip(params) {
                m.u8(0x80 | kind); // all of them are here
                m.u16(1);
                m.u16(set.len() as u16);
                m.bytes(set);
            }
        }
    }
    m.end();
}

fn write_moov(f: &VideoFormat, params: &[Vec<u8>], video: &Track, audio: &[(&Track, &str)]) -> Vec<u8> {
    let mut m = Mp4::new();
    m.begin(b"moov");

    let movie_duration = audio
        .iter()
        .map(|(a, _)| a.movie_duration() + a.start_offset as u32)
        .chain([video.movie_duration()])
        .max()
        .unwrap_or(0);
    m.begin_full(b"mvhd", 0, 0);
    m.u32(0);
    m.u32(0);
    m.u32(MOVIE_TIMESCALE);
    m.u32(movie_duration);
    m.u32(0x0001_0000); // rate
    m.u16(0x0100); // volume
    m.zeros(10);
    m.matrix();
    m.zeros(24);
    m.u32(VIDEO_TRACK + 1 + audio.len() as u32); // next track id
    m.end();

    // --- video track
    m.begin(b"trak");
    video.write_header(&mut m, f.width, f.height);
    m.begin(b"mdia");
    video.write_mdhd(&mut m, b"vide", "VideoHandler");
    m.begin(b"minf");
    m.begin_full(b"vmhd", 0, 1);
    m.zeros(8);
    m.end();
    write_dinf(&mut m);
    m.begin(b"stbl");
    m.begin_full(b"stsd", 0, 0);
    m.u32(1);
    m.begin(match f.codec {
        Codec::H264 => b"avc1",
        Codec::Hevc => b"hvc1",
    });
    m.zeros(6);
    m.u16(1); // data reference index
    m.zeros(16);
    m.u16(f.width as u16);
    m.u16(f.height as u16);
    m.u32(0x0048_0000);
    m.u32(0x0048_0000);
    m.u32(0);
    m.u16(1); // frame count
    let mut compressor = [0u8; 32];
    // Length from the name itself: a mismatch here panics on every save.
    let name = b"pirouette";
    compressor[0] = name.len() as u8;
    compressor[1..=name.len()].copy_from_slice(name);
    m.bytes(&compressor);
    m.u16(0x0018);
    m.u16(0xffff);
    write_codec_config(&mut m, f.codec, params);
    // BT.709 limited range, matching what the video processor outputs.
    m.begin(b"colr");
    m.bytes(b"nclx");
    m.u16(1);
    m.u16(1);
    m.u16(1);
    m.u8(0);
    m.end();
    m.end(); // avc1 or hvc1
    m.end(); // stsd
    video.write_stbl_tables(&mut m);
    m.end(); // stbl
    m.end(); // minf
    m.end(); // mdia
    m.end(); // trak

    // --- audio tracks
    for (audio, name) in audio {
        m.begin(b"trak");
        audio.write_header(&mut m, 0, 0);
        m.begin(b"mdia");
        audio.write_mdhd(&mut m, b"soun", name);
        m.begin(b"minf");
        m.begin_full(b"smhd", 0, 0);
        m.u32(0);
        m.end();
        write_dinf(&mut m);
        m.begin(b"stbl");
        m.begin_full(b"stsd", 0, 0);
        m.u32(1);
        m.begin(b"mp4a");
        m.zeros(6);
        m.u16(1);
        m.zeros(8);
        m.u16(AUDIO_CHANNELS);
        m.u16(16);
        m.u32(0);
        m.u32(AUDIO_RATE << 16);
        m.begin_full(b"esds", 0, 0);
        // ES_Descriptor
        m.u8(0x03);
        m.u8(25);
        m.u16(audio.id as u16); // ES_ID
        m.u8(0);
        // DecoderConfigDescriptor
        m.u8(0x04);
        m.u8(17);
        m.u8(0x40); // MPEG-4 audio
        m.u8(0x15); // audio stream
        m.u8(0);
        m.u16(0); // buffer size
        m.u32(AUDIO_BITRATE);
        m.u32(AUDIO_BITRATE);
        // DecoderSpecificInfo: AudioSpecificConfig for AAC-LC
        m.u8(0x05);
        m.u8(2);
        let freq_index: u16 = match AUDIO_RATE {
            44_100 => 4,
            _ => 3, // 48 kHz
        };
        m.u16(2 << 11 | freq_index << 7 | (AUDIO_CHANNELS << 3));
        // SLConfigDescriptor
        m.u8(0x06);
        m.u8(1);
        m.u8(0x02);
        m.end(); // esds
        m.end(); // mp4a
        m.end(); // stsd
        audio.write_stbl_tables(&mut m);
        m.end();
        m.end();
        m.end();
        m.end();
    }

    m.end(); // moov
    m.buf
}

/// Convert a timestamp relative to the clip start into track timescale units.
fn to_scale(t: i64, scale: u32) -> u64 {
    (t.max(0) as i128 * scale as i128 / SECOND as i128) as u64
}

// ---------------------------------------------------------------------------
// Clips: everything is there already, so the moov box goes first.

const NO_PARAMS: &str = "the encoder never described its video";

pub fn write_mp4<'a>(path: &str, clip: &'a Clip) -> rt::Result<u64> {
    let codec = clip.format.codec;
    let in_memory = |data: &'a Data| match data {
        Data::Memory(p) => Some(p.data.as_slice()),
        Data::Disk { .. } => None,
    };
    let param_sources = clip
        .video
        .iter()
        // The newest first: the others may be on disk.
        .rev()
        .filter(|f| f.key)
        .filter_map(|f| in_memory(&f.data))
        .chain([clip.format.seq_header.as_slice()]);
    let params = find_param_sets(codec, param_sources).ok_or_else(|| error(NO_PARAMS))?;
    let t0 = clip.video.iter().map(|p| p.pts).min().ok_or_else(|| error("empty clip"))?;

    let pts: Vec<i64> = clip.video.iter().map(|p| p.pts).collect();
    let keys: Vec<bool> = clip.video.iter().map(|p| p.key).collect();
    let size = |data: &Data| match data {
        Data::Memory(p) => codec.sample_size(&p.data),
        Data::Disk { len, .. } => *len,
    };
    let sizes = clip.video.iter().map(|f| size(&f.data)).collect();
    let mut video = Track::video(&pts, t0, &keys, sizes, clip.format.fps);

    // Tracks without packets are left out, but the rest keep their order.
    let mut audio: Vec<(Track, &str, &[Arc<Packet>])> = Vec::new();
    for (packets, name) in clip.audio.iter().zip(&clip.audio_names) {
        if let Some(first) = packets.first() {
            let id = VIDEO_TRACK + 1 + audio.len() as u32;
            let sizes = packets.iter().map(|p| p.data.len() as u32).collect();
            audio.push((Track::audio(id, first.pts, t0, sizes), name, packets));
        }
    }

    // Interleave samples by timestamp: (track index, sample index), where
    // track 0 is video and n is audio track n - 1.
    let mut order: Vec<(usize, usize, i64)> = Vec::new();
    order.extend(clip.video.iter().enumerate().map(|(i, p)| (0, i, p.pts)));
    for (t, (_, _, packets)) in audio.iter().enumerate() {
        order.extend(packets.iter().enumerate().map(|(i, p)| (t + 1, i, p.pts)));
    }
    order.sort_by_key(|&(_, _, pts)| pts);

    let assign_offsets = |base: u64, video: &mut Track, audio: &mut [(Track, &str, &[Arc<Packet>])]| {
        video.offsets.clear();
        for a in audio.iter_mut() {
            a.0.offsets.clear();
        }
        let mut off = base;
        for &(t, i, _) in &order {
            let track = if t == 0 { &mut *video } else { &mut audio[t - 1].0 };
            track.offsets.push(off);
            off += track.sizes[i] as u64;
        }
        off - base
    };

    let ftyp = ftyp(codec);
    let moov = |video: &Track, audio: &[(Track, &str, &[Arc<Packet>])]| {
        let tracks: Vec<(&Track, &str)> = audio.iter().map(|(t, name, _)| (t, *name)).collect();
        write_moov(&clip.format, &params, video, &tracks)
    };

    // co64 entries are fixed size, so the moov size doesn't depend on the
    // offsets: build once to measure, then again with real offsets.
    let mdat_payload = assign_offsets(0, &mut video, &mut audio);
    let moov_len = moov(&video, &audio).len() as u64;
    let mdat_header = 16u64;
    let base = ftyp.len() as u64 + moov_len + mdat_header;
    assign_offsets(base, &mut video, &mut audio);
    let moov = moov(&video, &audio);
    debug_assert_eq!(moov.len() as u64, moov_len);

    let mut w = BufWriter::new(File::create(path)?, 1 << 20);
    w.write_all(&ftyp)?;
    w.write_all(&moov)?;
    w.write_all(&1u32.to_be_bytes())?;
    w.write_all(b"mdat")?;
    w.write_all(&(mdat_header + mdat_payload).to_be_bytes())?;
    let mut from_disk = Vec::new();
    for &(t, i, _) in &order {
        if t == 0 {
            match &clip.video[i].data {
                Data::Memory(p) => codec.sample(&p.data, |bytes| w.write_all(bytes))?,
                Data::Disk { file, at, len } => {
                    from_disk.resize(*len as usize, 0);
                    file.read_at(*at, &mut from_disk)?;
                    w.write_all(&from_disk)?;
                }
            }
        } else {
            w.write_all(&audio[t - 1].2[i].data)?;
        }
    }
    w.flush()?;
    Ok(base + mdat_payload)
}

// ---------------------------------------------------------------------------
// Recordings: samples go to disk as they arrive, and the moov box is appended
// when the recording stops.

#[derive(Default)]
struct AudioSamples {
    first_pts: Option<i64>,
    sizes: Vec<u32>,
    offsets: Vec<u64>,
}

pub struct Mp4Writer {
    w: BufWriter,
    /// Where the next byte goes.
    pos: u64,
    /// Offset of the mdat box header.
    mdat: u64,
    /// Presentation time of the first video frame (a keyframe).
    t0: Option<i64>,
    params: Option<ParamSets>,
    format: Option<VideoFormat>,
    video_pts: Vec<i64>,
    video_keys: Vec<bool>,
    video_sizes: Vec<u32>,
    video_offsets: Vec<u64>,
    audio: Vec<AudioSamples>,
    audio_names: Vec<String>,
}

impl Mp4Writer {
    pub fn create(path: &str, audio_names: Vec<String>) -> rt::Result<Self> {
        let mut w = BufWriter::new(File::create(path)?, 1 << 20);
        let ftyp = ftyp(Codec::default());
        w.write_all(&ftyp)?;
        // 64-bit size, filled in by finish().
        w.write_all(&1u32.to_be_bytes())?;
        w.write_all(b"mdat")?;
        w.write_all(&0u64.to_be_bytes())?;
        Ok(Self {
            w,
            pos: ftyp.len() as u64 + 16,
            mdat: ftyp.len() as u64,
            t0: None,
            params: None,
            format: None,
            video_pts: Vec::new(),
            video_keys: Vec::new(),
            video_sizes: Vec::new(),
            video_offsets: Vec::new(),
            audio: audio_names.iter().map(|_| AudioSamples::default()).collect(),
            audio_names,
        })
    }

    /// For a track whose app wasn't known at the start.
    pub fn name_audio_track(&mut self, track: usize, name: String) {
        if let Some(old) = self.audio_names.get_mut(track) {
            *old = name;
        }
    }

    pub fn set_format(&mut self, format: VideoFormat) {
        self.format = Some(format);
    }

    fn codec(&self) -> Codec {
        self.format.as_ref().map_or(Codec::default(), |f| f.codec)
    }

    /// The recording starts at the first keyframe; anything before is dropped.
    pub fn video(&mut self, p: &Packet) -> rt::Result<()> {
        let codec = self.codec();
        if self.t0.is_none() {
            if !p.key {
                return Ok(());
            }
            self.t0 = Some(p.pts);
        }
        if self.params.is_none() && p.key {
            self.params = find_param_sets(codec, [p.data.as_slice()]);
        }
        let size = codec.sample_size(&p.data);
        self.video_pts.push(p.pts);
        self.video_keys.push(p.key);
        self.video_sizes.push(size);
        self.video_offsets.push(self.pos);
        codec.sample(&p.data, |bytes| self.w.write_all(bytes))?;
        self.pos += size as u64;
        Ok(())
    }

    pub fn audio(&mut self, track: usize, p: &Packet) -> rt::Result<()> {
        let Some(t0) = self.t0 else { return Ok(()) };
        let Some(a) = self.audio.get_mut(track) else { return Ok(()) };
        if p.pts < t0 {
            return Ok(());
        }
        a.first_pts.get_or_insert(p.pts);
        a.sizes.push(p.data.len() as u32);
        a.offsets.push(self.pos);
        self.w.write_all(&p.data)?;
        self.pos += p.data.len() as u64;
        Ok(())
    }

    /// Seconds of video written so far.
    pub fn seconds(&self) -> u32 {
        match (self.video_pts.first(), self.video_pts.last()) {
            (Some(first), Some(last)) => ((last - first) / SECOND) as u32,
            _ => 0,
        }
    }

    /// Write the moov box and fix up the mdat size. Returns the file size.
    pub fn finish(mut self) -> rt::Result<u64> {
        let t0 = self.t0.ok_or_else(|| error("nothing was recorded"))?;
        let mut format = self.format.clone().ok_or_else(|| error("no video format"))?;
        let params = match self.params.take() {
            Some(p) => p,
            None => find_param_sets(format.codec, [format.seq_header.as_slice()]).ok_or_else(|| error(NO_PARAMS))?,
        };
        format.seq_header.clear();

        let mut video = Track::video(
            &self.video_pts,
            t0,
            &self.video_keys,
            core::mem::take(&mut self.video_sizes),
            format.fps,
        );
        video.offsets = core::mem::take(&mut self.video_offsets);
        let mut audio = Vec::new();
        for (a, name) in self.audio.iter_mut().zip(&self.audio_names) {
            if let Some(first) = a.first_pts {
                let id = VIDEO_TRACK + 1 + audio.len() as u32;
                let mut t = Track::audio(id, first, t0, core::mem::take(&mut a.sizes));
                t.offsets = core::mem::take(&mut a.offsets);
                audio.push((t, name.as_str()));
            }
        }
        let audio: Vec<(&Track, &str)> = audio.iter().map(|(t, name)| (t, *name)).collect();
        let moov = write_moov(&format, &params, &video, &audio);
        let mdat_size = self.pos - self.mdat;
        self.w.write_all(&moov)?;
        self.w.seek(self.mdat + 8)?;
        self.w.write_all(&mdat_size.to_be_bytes())?;
        if format.codec != Codec::default() {
            self.w.seek(0)?;
            self.w.write_all(&ftyp(format.codec))?;
        }
        self.w.flush()?;
        Ok(self.pos + moov.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::Frame;

    #[test]
    fn splits_annexb() {
        let data = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5];
        let nals: Vec<&[u8]> = nal_units(&data).collect();
        assert_eq!(nals, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4, 5][..]]);
        assert_eq!(Codec::H264.sample_size(&data), 4 + 3);
    }

    /// The straightforward byte-by-byte split, to check the skipping one.
    fn naive_nals(data: &[u8]) -> Vec<&[u8]> {
        let starts: Vec<usize> =
            (0..data.len().saturating_sub(2)).filter(|&i| data[i..i + 3] == [0, 0, 1]).map(|i| i + 3).collect();
        starts
            .iter()
            .enumerate()
            .map(|(n, &s)| {
                let mut e = starts.get(n + 1).map_or(data.len(), |&next| next - 3);
                while e > s && data[e - 1] == 0 {
                    e -= 1;
                }
                &data[s..e]
            })
            .collect()
    }

    #[test]
    fn skipping_scan_matches_the_naive_one() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut random = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        const PIECES: [&[u8]; 8] =
            [&[0, 0, 1], &[0, 0, 0, 1], &[0], &[0, 0], &[1], &[2], &[0x65, 0x88], &[0xff, 0x00, 0xff]];
        for round in 0..20_000 {
            let mut data: Vec<u8> = Vec::new();
            // Start codes right at the start and end in some rounds.
            if round % 3 == 0 {
                data.extend_from_slice(PIECES[round % 2]);
            }
            for _ in 0..random(40) {
                data.extend_from_slice(PIECES[random(8) as usize]);
            }
            if round % 5 == 0 {
                data.extend_from_slice(PIECES[round % 2]);
            }
            assert_eq!(nal_units(&data).collect::<Vec<_>>(), naive_nals(&data), "{data:?}");
        }
    }

    // Writing real files, read back with the window's own MP4 reader.

    const SPS: &[u8] = &[0x67, 0x64, 0x00, 0x28, 0xac, 0xd9, 0x40, 0x50, 0x05, 0xbb];
    const PPS: &[u8] = &[0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0];

    fn frame(pts: i64, key: bool) -> Arc<Packet> {
        let mut data = Vec::new();
        if key {
            for nal in [SPS, PPS] {
                data.extend_from_slice(&[0, 0, 0, 1]);
                data.extend_from_slice(nal);
            }
        }
        data.extend_from_slice(&[0, 0, 0, 1, if key { 0x65 } else { 0x41 }]);
        data.resize(data.len() + 200, 0x5a);
        Arc::new(Packet { pts, key, data })
    }

    /// 60 fps video at these times with a keyframe every 60 frames.
    fn video(times: impl IntoIterator<Item = i64>) -> Vec<Arc<Packet>> {
        times.into_iter().enumerate().map(|(i, t)| frame(t, i % 60 == 0)).collect()
    }

    fn steady(seconds: i64) -> Vec<Arc<Packet>> {
        video((0..seconds * 60).map(|i| i * SECOND / 60))
    }

    fn audio(seconds: i64) -> Vec<Arc<Packet>> {
        (0..seconds * AUDIO_RATE as i64 / AAC_FRAME as i64)
            .map(|i| {
                let pts = i * AAC_FRAME as i64 * SECOND / AUDIO_RATE as i64;
                Arc::new(Packet { pts, key: true, data: vec![0x21; 64] })
            })
            .collect()
    }

    fn format() -> VideoFormat {
        VideoFormat { codec: Codec::H264, width: 1280, height: 720, fps: 60, seq_header: Vec::new() }
    }

    fn clip(video: Vec<Arc<Packet>>, audio: Vec<Vec<Arc<Packet>>>) -> Clip {
        let audio_names = (0..audio.len()).map(|i| format!("Track {i}")).collect();
        Clip { format: format(), video: video.into_iter().map(Frame::from).collect(), audio, audio_names }
    }

    fn temp(name: &str) -> String {
        let file = format!("pirouette-mux-{}-{name}.mp4", std::process::id());
        std::env::temp_dir().join(file).to_str().unwrap().into()
    }

    /// Probe the file, check what every test expects of it, and delete it.
    fn check(path: &str, size: u64, seconds: f64, keyframes: &[f64], audio_tracks: usize) {
        let probe = pirouette_core::mp4::probe(std::path::Path::new(path));
        let on_disk = std::fs::metadata(path).unwrap().len();
        let _ = std::fs::remove_file(path);
        let probe = probe.unwrap();
        assert_eq!((size, probe.file_size), (on_disk, on_disk));
        assert_eq!((probe.width, probe.height), (1280, 720));
        assert!((probe.duration_secs - seconds).abs() < 0.005, "duration {}", probe.duration_secs);
        assert_eq!(probe.keyframes.len(), keyframes.len(), "keyframes {:?}", probe.keyframes);
        for (got, want) in probe.keyframes.iter().zip(keyframes) {
            assert!((got - want).abs() < 0.005, "keyframes {:?}", probe.keyframes);
        }
        assert_eq!(probe.audio_tracks, audio_tracks);
    }

    #[test]
    fn writes_a_clip() {
        let path = temp("clip");
        let size = write_mp4(&path, &clip(steady(3), vec![audio(3)])).unwrap();
        check(&path, size, 3.0, &[0.0, 1.0, 2.0], 1);
    }

    #[test]
    fn writes_a_recording() {
        let path = temp("recording");
        let mut w = Mp4Writer::create(&path, vec!["Audio".into()]).unwrap();
        w.set_format(format());
        for p in steady(3) {
            w.video(&p).unwrap();
        }
        for p in audio(3) {
            w.audio(0, &p).unwrap();
        }
        let size = w.finish().unwrap();
        check(&path, size, 3.0, &[0.0, 1.0, 2.0], 1);
    }

    #[test]
    fn leaves_out_an_empty_audio_track() {
        let path = temp("empty-track");
        let size = write_mp4(&path, &clip(steady(3), vec![Vec::new(), audio(3)])).unwrap();
        check(&path, size, 3.0, &[0.0, 1.0, 2.0], 1);
    }

    #[test]
    fn keeps_the_length_with_uneven_frame_times() {
        // One second at 60 fps, one at 10 fps, one at 60 again.
        let times = (0..60)
            .map(|i| i * SECOND / 60)
            .chain((0..10).map(|i| SECOND + i * SECOND / 10))
            .chain((0..60).map(|i| 2 * SECOND + i * SECOND / 60));
        let path = temp("uneven");
        let size = write_mp4(&path, &clip(video(times), vec![audio(3)])).unwrap();
        // Keyframes are every 60th frame: the third comes 50 frames into the last second.
        check(&path, size, 3.0, &[0.0, 1.0, 2.0 + 50.0 / 60.0], 1);
    }

    /// 3 s of 320x180 at 30 fps with a keyframe every second, from x265. Its
    /// parameter sets have the bytes that need taking out for `hevc_profile`.
    const HEVC: &[u8] = include_bytes!("../crates/pirouette-core/tests/fixtures/hevc.h265");

    fn hevc_format() -> VideoFormat {
        VideoFormat { codec: Codec::Hevc, width: 320, height: 180, fps: 30, seq_header: Vec::new() }
    }

    /// `HEVC` a frame at a time. Each starts with an access unit delimiter.
    fn hevc_video() -> Vec<Arc<Packet>> {
        let delimiter = [0, 0, 0, 1, 35 << 1, 1];
        let starts: Vec<usize> =
            (0..HEVC.len() - delimiter.len()).filter(|&i| HEVC[i..].starts_with(&delimiter)).collect();
        let ends = starts.iter().skip(1).copied().chain([HEVC.len()]);
        starts
            .iter()
            .zip(ends)
            .enumerate()
            .map(|(i, (&s, e))| {
                Arc::new(Packet { pts: i as i64 * SECOND / 30, key: i % 30 == 0, data: HEVC[s..e].to_vec() })
            })
            .collect()
    }

    /// Set PIROUETTE_TEST_OUT to a folder to keep the files, for looking at
    /// with other tools.
    fn check_hevc(path: &str, size: u64) {
        let file = std::fs::read(path).unwrap();
        let path = std::path::Path::new(path);
        match std::env::var_os("PIROUETTE_TEST_OUT") {
            Some(dir) => std::fs::rename(path, std::path::PathBuf::from(dir).join(path.file_name().unwrap())).unwrap(),
            None => std::fs::remove_file(path).unwrap(),
        }
        assert_eq!(size, file.len() as u64);
        assert_eq!(&file[..32], b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2hvc1mp41");
        let at = file.windows(4).position(|w| w == b"hvcC").unwrap() + 4;
        // What ffmpeg writes for the same video.
        let start = [1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 0x3c, 0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3];
        assert_eq!(file[at..at + start.len()], start);
        assert!(file.windows(4).any(|w| w == b"hvc1") && !file.windows(4).any(|w| w == b"avcC"));
    }

    #[test]
    fn writes_hevc() {
        let video = hevc_video();
        assert_eq!(video.len(), 90);
        let path = temp("hevc-clip");
        let mut clip = clip(video.clone(), vec![audio(3)]);
        clip.format = hevc_format();
        let size = write_mp4(&path, &clip).unwrap();
        let probe = pirouette_core::mp4::probe(std::path::Path::new(&path)).unwrap();
        assert_eq!((probe.width, probe.height, probe.keyframes.len()), (320, 180, 3));
        check_hevc(&path, size);

        let path = temp("hevc-recording");
        let mut w = Mp4Writer::create(&path, vec!["Audio".into()]).unwrap();
        w.set_format(hevc_format());
        for p in &video {
            w.video(p).unwrap();
        }
        for p in audio(3) {
            w.audio(0, &p).unwrap();
        }
        let size = w.finish().unwrap();
        let probe = pirouette_core::mp4::probe(std::path::Path::new(&path)).unwrap();
        assert_eq!((probe.width, probe.height, probe.keyframes.len()), (320, 180, 3));
        check_hevc(&path, size);
    }

    #[test]
    fn each_codec_only_finds_its_own_parameter_sets() {
        let hevc = hevc_video()[0].data.clone();
        let sets = find_param_sets(Codec::Hevc, [hevc.as_slice()]).unwrap();
        assert_eq!(sets.iter().map(|s| s[0]).collect::<Vec<_>>(), [0x40, 0x42, 0x44]);
        assert!(find_param_sets(Codec::Hevc, [frame(0, true).data.as_slice()]).is_none());
        assert!(find_param_sets(Codec::H264, [hevc.as_slice()]).is_none());
        assert_eq!(find_param_sets(Codec::H264, [frame(0, true).data.as_slice()]).unwrap(), [SPS, PPS]);
    }
}
