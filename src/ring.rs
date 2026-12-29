//! Replay buffer of *encoded* packets. Saving a clip never re-encodes, it just
//! copies packets from the last keyframe before the requested start. While a
//! recording is running, new packets are also queued up for it.
//!
//! The packets are in memory. With a long replay length the oldest video moves
//! to files instead (see spill.rs), so memory use has a limit.

use crate::prelude::*;

use alloc::collections::VecDeque;
use alloc::sync::Arc;

use crate::clock::SECOND;
use crate::mux::{Codec, ParamSets, find_param_sets};
use crate::rt::fs::TempFile;

pub struct Packet {
    /// Presentation time on the shared clock, 100ns units.
    pub pts: i64,
    pub key: bool,
    pub data: Vec<u8>,
}

/// A video frame, wherever it's kept.
#[derive(Clone)]
pub struct Frame {
    pub pts: i64,
    pub key: bool,
    pub data: Data,
}

#[derive(Clone)]
pub enum Data {
    /// As the encoder made it.
    Memory(Arc<Packet>),
    /// Already the way an MP4 has it, without parameter sets.
    Disk { file: Arc<TempFile>, at: u64, len: u32 },
}

impl From<Arc<Packet>> for Frame {
    fn from(p: Arc<Packet>) -> Self {
        Self { pts: p.pts, key: p.key, data: Data::Memory(p) }
    }
}

/// How much video goes into one file. Enough that long replays don't take
/// hundreds of them, and little enough to be written quickly.
pub const SPILL_BYTES: usize = 32_000_000;

/// The oldest video in memory, for writing to a file.
pub struct ToSpill {
    pub codec: Codec,
    pub packets: Vec<Arc<Packet>>,
    /// Which frame the first one is, counting from the start.
    first: u64,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct VideoFormat {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Annex B parameter sets from the encoder's output type, if it reported one.
    pub seq_header: Vec<u8>,
}

pub struct Clip {
    pub format: VideoFormat,
    pub video: Vec<Frame>,
    /// One list per audio track, in track order.
    pub audio: Vec<Vec<Arc<Packet>>>,
    pub audio_names: Vec<String>,
}

/// Packets an ongoing recording hasn't written yet.
#[derive(Default)]
pub struct Recorded {
    pub format: Option<VideoFormat>,
    pub video: Vec<Arc<Packet>>,
    /// (track, packet)
    pub audio: Vec<(usize, Arc<Packet>)>,
    /// The audio tracks that are in it. One whose app is closed waits until
    /// it's opened, and from then on goes on to the end.
    joined: Vec<bool>,
    /// Those that joined since the last time, and what they're called.
    pub names: Vec<(usize, String)>,
    /// The video format changed or the buffer was reset, so nothing more can
    /// go into the same file.
    pub ended: bool,
}

impl Recorded {
    /// Whether `track`, called `name`, is part of it, or becomes it now.
    fn takes(&mut self, track: usize, name: &str, open: bool) -> bool {
        if track >= self.joined.len() {
            self.joined.resize(track + 1, false);
        }
        if open && !self.joined[track] {
            self.joined[track] = true;
            self.names.push((track, name.to_string()));
        }
        self.joined[track]
    }
}

#[derive(Default)]
pub struct Ring {
    video: VecDeque<Frame>,
    audio: Vec<VecDeque<Arc<Packet>>>,
    audio_names: Vec<String>,
    /// For each audio track, the newest packet from while it had something to
    /// record. The track of an app that's closed since goes on with silence.
    last_open: Vec<Option<i64>>,
    format: Option<VideoFormat>,
    /// How much history to keep, 100ns units.
    keep: i64,
    /// How much of it to hold in memory. None: all of it.
    memory_limit: Option<usize>,
    /// In memory.
    bytes: usize,
    /// In files.
    disk_bytes: u64,
    /// How many frames at the front of `video` are in files.
    spilled: usize,
    /// How many frames have ever left the front of `video`.
    gone: u64,
    /// Every file in use. Also keeps them open once the last frame in them is
    /// gone: closing one deletes it, which can take longer than capture has.
    files: Vec<Arc<TempFile>>,
    /// Keyframes in `video`.
    keys: usize,
    /// Parameter sets from the encoder's header and from inside its keyframes.
    /// Packets with different ones can't share a file. Each is only compared
    /// with its own kind: a driver may write the two a little differently.
    header_params: Option<ParamSets>,
    stream_params: Option<ParamSets>,
    /// The next keyframe is the first since `set_format`, so check it.
    check_keyframe: bool,
    recording: Option<Recorded>,
}

impl Ring {
    /// Keeps `seconds` of footage and a little to `spare`, so that a clip can
    /// always start on a keyframe.
    pub fn new(seconds: u32, spare: u32) -> Self {
        Self { keep: (seconds + spare) as i64 * SECOND, ..Default::default() }
    }

    pub fn set_keep(&mut self, seconds: u32, spare: u32) {
        self.keep = (seconds + spare) as i64 * SECOND;
        self.trim(true);
    }

    pub fn set_memory_limit(&mut self, bytes: Option<usize>) {
        self.memory_limit = bytes;
    }

    /// Give all the memory back and forget the format, for when nothing is
    /// captured for a while. Not while recording.
    pub fn reset(&mut self) {
        *self = Self {
            keep: self.keep,
            memory_limit: self.memory_limit,
            // A file may still be on its way for these.
            gone: self.gone + self.video.len() as u64,
            ..Default::default()
        };
    }

    /// Called when a capture session (re)starts. Packets from an encoder with a
    /// different format can't share a file, so the buffer is dropped in that case.
    pub fn set_format(&mut self, mut format: VideoFormat) {
        let seq = core::mem::take(&mut format.seq_header);
        match self.format.as_mut() {
            // A new session often has no header yet: keep the one we know.
            Some(old)
                if (old.codec, old.width, old.height, old.fps)
                    == (format.codec, format.width, format.height, format.fps) =>
            {
                format.seq_header = core::mem::take(&mut old.seq_header);
            }
            old => {
                // Before the first format, a recording is only waiting for it.
                if old.is_some() {
                    self.clear();
                }
                self.header_params = None;
                self.stream_params = None;
            }
        }
        self.format = Some(format);
        self.check_keyframe = true;
        self.update_seq_header(seq);
    }

    /// Name each audio track. Called when the pipeline starts.
    pub fn set_audio_tracks(&mut self, names: Vec<String>) {
        if names != self.audio_names {
            self.clear();
            self.audio = names.iter().map(|_| VecDeque::new()).collect();
            self.last_open = vec![None; names.len()];
            self.audio_names = names;
        }
    }

    /// The track of an app that was only just found. Not while it still has
    /// another app's sound, see `needs_silence`.
    pub fn name_audio_track(&mut self, track: usize, name: String) {
        if let Some(old) = self.audio_names.get_mut(track) {
            *old = name;
        }
    }

    pub fn audio_names(&self) -> Vec<String> {
        self.audio_names.clone()
    }

    fn codec(&self) -> Codec {
        self.format.as_ref().map_or(Codec::default(), |f| f.codec)
    }

    pub fn update_seq_header(&mut self, seq: Vec<u8>) {
        if seq.is_empty() {
            return;
        }
        if let Some(params) = find_param_sets(self.codec(), [seq.as_slice()]) {
            if self.header_params.as_ref().is_some_and(|old| *old != params) {
                self.clear();
                self.stream_params = None;
            }
            self.header_params = Some(params);
        }
        if let Some(f) = self.format.as_mut() {
            f.seq_header = seq;
        }
    }

    pub fn push_video(&mut self, p: Packet) {
        if p.key && self.check_keyframe {
            self.check_keyframe = false;
            if let Some(params) = find_param_sets(self.codec(), [p.data.as_slice()]) {
                if self.stream_params.as_ref().is_some_and(|old| *old != params) {
                    self.clear();
                }
                self.stream_params = Some(params);
            }
        }
        let key = p.key;
        self.keys += key as usize;
        self.bytes += p.data.len();
        let p = Arc::new(p);
        if let Some(r) = self.recording.as_mut().filter(|r| !r.ended) {
            r.video.push(p.clone());
        }
        self.video.push_back(p.into());
        self.trim(key);
    }

    /// `open`: whether there's something to record. False for the silence that
    /// follows on an app that was closed or went quiet, see `needs_silence`.
    pub fn push_audio(&mut self, track: usize, p: Packet, open: bool) {
        let Some(queue) = self.audio.get_mut(track) else { return };
        self.bytes += p.data.len();
        if open {
            self.last_open[track] = Some(p.pts);
        }
        let p = Arc::new(p);
        if let Some(r) = self.recording.as_mut().filter(|r| !r.ended)
            && r.takes(track, &self.audio_names[track], open)
        {
            r.audio.push((track, p.clone()));
        }
        queue.push_back(p);
        self.trim(false);
    }

    /// Whether the track of an app that's closed has to go on with silence:
    /// there can't be a hole in it, in case the app is opened again. That's so
    /// while its sound is in the buffer, or for as long as it's in a recording.
    /// If not, the track is emptied and can start anew any time.
    pub fn needs_silence(&mut self, track: usize) -> bool {
        let Some(queue) = self.audio.get_mut(track) else { return false };
        if self.recording.as_ref().is_some_and(|r| !r.ended && r.joined.get(track) == Some(&true)) {
            return true;
        }
        if queue.front().is_some_and(|first| self.last_open[track] >= Some(first.pts)) {
            return true;
        }
        self.bytes -= queue.drain(..).map(|p| p.data.len()).sum::<usize>();
        self.last_open[track] = None;
        false
    }

    /// Whether every audio track with sound in it reaches `t`.
    pub fn heard_until(&self, t: i64) -> bool {
        const PACKET: i64 = 1024 * SECOND / 48_000;
        self.audio.iter().filter_map(|a| a.back()).all(|p| p.pts + PACKET >= t)
    }

    /// What the buffer takes in memory.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// What it takes on disk.
    pub fn disk_bytes(&self) -> u64 {
        self.disk_bytes
    }

    /// How many seconds of video are buffered right now.
    pub fn seconds(&self) -> u32 {
        match (self.video.front(), self.video.back()) {
            (Some(first), Some(last)) => ((last.pts - first.pts) / SECOND) as u32,
            _ => 0,
        }
    }

    pub fn clear(&mut self) {
        self.drop_buffered();
        if let Some(r) = self.recording.as_mut() {
            r.ended = true;
        }
    }

    /// Empty the buffer without touching a running recording.
    fn drop_buffered(&mut self) {
        self.pop_video(self.video.len());
        for a in &mut self.audio {
            a.clear();
        }
        self.last_open.fill(None);
        self.bytes = 0;
    }

    /// Runs for every packet, so it only walks a GOP when `look_for_gop`: a
    /// keyframe just arrived or the replay length changed.
    fn trim(&mut self, look_for_gop: bool) {
        let newest = self
            .video
            .back()
            .map(|p| p.pts)
            .into_iter()
            .chain(self.audio.iter().filter_map(|a| a.back().map(|p| p.pts)))
            .max()
            .unwrap_or(0);
        let cutoff = newest - self.keep;
        // The buffer must always start on a keyframe.
        while self.video.front().is_some_and(|p| !p.key) {
            self.pop_video(1);
        }
        // Drop whole GOPs while the next keyframe is still older than the cutoff.
        while look_for_gop && self.keys > 1 && self.video.front().is_some_and(|p| p.pts < cutoff) {
            let Some(next_key) = self.video.iter().skip(1).position(|p| p.key).map(|i| i + 1) else { break };
            if self.video[next_key].pts > cutoff {
                break;
            }
            self.pop_video(next_key);
        }
        // Last resort for an encoder that stops sending keyframes: a single GOP
        // this long can't be trimmed, so let it go before memory runs out.
        let span = self.video.back().zip(self.video.front()).map_or(0, |(last, first)| last.pts - first.pts);
        if self.keys <= 1 && span > 2 * self.keep {
            self.drop_buffered();
        }
        let audio_cutoff = self.video.front().map_or(cutoff, |p| p.pts);
        for queue in &mut self.audio {
            while queue.front().is_some_and(|p| p.pts < audio_cutoff) {
                let p = queue.pop_front().unwrap();
                self.bytes -= p.data.len();
            }
        }
    }

    fn pop_video(&mut self, n: usize) {
        for f in self.video.drain(..n) {
            match f.data {
                Data::Memory(p) => self.bytes -= p.data.len(),
                Data::Disk { len, .. } => self.disk_bytes -= len as u64,
            }
            self.keys -= f.key as usize;
        }
        self.spilled = self.spilled.saturating_sub(n);
        self.gone += n as u64;
    }

    /// Whether there's more in memory than there should be.
    pub fn over_limit(&self) -> bool {
        self.memory_limit.is_some_and(|limit| self.bytes > limit)
    }

    /// The oldest video in memory, one file's worth, if there's too much.
    pub fn to_spill(&self) -> Option<ToSpill> {
        if !self.over_limit() {
            return None;
        }
        // What's newest stays: a recording may start with it.
        let last_key = self.video.iter().rposition(|f| f.key)?;
        let mut packets = Vec::new();
        let mut bytes = 0;
        for f in self.video.range(self.spilled..last_key.max(self.spilled)) {
            if bytes >= SPILL_BYTES {
                break;
            }
            let Data::Memory(p) = &f.data else { break };
            bytes += p.data.len();
            packets.push(p.clone());
        }
        (bytes >= SPILL_BYTES)
            .then(|| ToSpill { codec: self.codec(), packets, first: self.gone + self.spilled as u64 })
    }

    /// `file` now has the packets of `batch`, one after the other with these
    /// sizes. Frames that left the buffer in the meantime are skipped.
    /// Dropping `batch` afterwards is what frees the memory.
    pub fn spilled(&mut self, batch: &ToSpill, file: Arc<TempFile>, sizes: &[u32]) {
        let mut at = 0;
        for (n, &len) in sizes.iter().enumerate() {
            let index = (batch.first + n as u64).checked_sub(self.gone);
            if let Some(f) = index.and_then(|i| self.video.get_mut(i as usize)) {
                if let Data::Memory(p) = &f.data {
                    self.bytes -= p.data.len();
                    self.disk_bytes += len as u64;
                    self.spilled += 1;
                }
                f.data = Data::Disk { file: file.clone(), at, len };
            }
            at += len as u64;
        }
        self.files.push(file);
    }

    /// Files that nothing is read from any more, to be closed by whoever has
    /// the time.
    pub fn take_old_files(&mut self) -> Vec<Arc<TempFile>> {
        self.files.extract_if(.., |f| Arc::strong_count(f) == 1).collect()
    }

    pub fn has_old_files(&self) -> bool {
        self.files.iter().any(|f| Arc::strong_count(f) == 1)
    }

    /// Whether there's anything a clip could start from.
    pub fn has_video(&self) -> bool {
        self.keys > 0
    }

    /// Grab the `seconds` of footage up to `end`, starting at the closest
    /// keyframe at or before the requested start. The track of an app that
    /// wasn't open in that time stays empty.
    pub fn snapshot(&self, seconds: u32, end: i64) -> Option<Clip> {
        let format = self.format.clone()?;
        let last = self.video.iter().rposition(|p| p.pts <= end)?;
        let start = self.video[last].pts - seconds as i64 * SECOND;
        let wanted = || self.video.iter().take(last + 1);
        let first = wanted().rposition(|p| p.key && p.pts <= start).or_else(|| wanted().position(|p| p.key))?;
        let video: Vec<_> = wanted().skip(first).cloned().collect();
        let t0 = video[0].pts;
        let audio = self
            .audio
            .iter()
            .zip(&self.last_open)
            // Sound runs right up to `end`, even if the picture last changed
            // a little before it.
            .map(|(a, &open)| a.iter().filter(|p| open >= Some(t0) && p.pts >= t0 && p.pts <= end).cloned().collect())
            .collect();
        Some(Clip { format, video, audio, audio_names: self.audio_names.clone() })
    }

    /// Start queueing packets for a recording, beginning at the newest
    /// keyframe so the file can start right away.
    pub fn start_recording(&mut self) {
        let mut r = Recorded::default();
        if let Some(first) = self.video.iter().rposition(|p| p.key) {
            let t0 = self.video[first].pts;
            let in_memory = |f: &Frame| match &f.data {
                Data::Memory(p) => Some(p.clone()),
                Data::Disk { .. } => None, // never the newest
            };
            r.video = self.video.range(first..).filter_map(in_memory).collect();
            for (track, queue) in self.audio.iter().enumerate() {
                if !r.takes(track, &self.audio_names[track], self.last_open[track] >= Some(t0)) {
                    continue;
                }
                r.audio.extend(queue.iter().filter(|p| p.pts >= t0).map(|p| (track, p.clone())));
            }
        }
        self.recording = Some(r);
    }

    /// Hand over the packets queued since the last call.
    pub fn take_recorded(&mut self) -> Recorded {
        let format = self.format.clone();
        match self.recording.as_mut() {
            Some(r) => Recorded {
                format,
                video: core::mem::take(&mut r.video),
                audio: core::mem::take(&mut r.audio),
                names: core::mem::take(&mut r.names),
                ended: r.ended,
                ..Default::default()
            },
            None => Recorded { ended: true, ..Default::default() },
        }
    }

    pub fn stop_recording(&mut self) {
        self.recording = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Push `secs` seconds of 10 fps video with a keyframe every second.
    fn fill(ring: &mut Ring, from: i64, secs: i64) {
        for i in from * 10..(from + secs) * 10 {
            ring.push_video(Packet { pts: i * SECOND / 10, key: i % 10 == 0, data: vec![0; 100] });
            ring.push_audio(0, Packet { pts: i * SECOND / 10, key: true, data: vec![0; 10] }, true);
        }
    }

    fn ring(seconds: u32) -> Ring {
        let mut ring = Ring::new(seconds, 3);
        ring.set_audio_tracks(vec!["Audio".into()]);
        ring
    }

    #[test]
    fn counts_buffered_seconds() {
        let mut ring = ring(60);
        assert_eq!(ring.seconds(), 0);
        fill(&mut ring, 0, 12);
        assert_eq!(ring.seconds(), 11); // first to last frame
    }

    #[test]
    fn stops_growing_once_full() {
        let mut ring = ring(10);
        fill(&mut ring, 0, 40);
        // Keeps the replay length plus a little slack for keyframes, no more.
        let secs = ring.seconds();
        assert!((10..=14).contains(&secs), "buffered {secs}s");
    }

    #[test]
    fn recording_starts_at_a_keyframe_and_outlives_the_buffer() {
        let mut ring = ring(5);
        fill(&mut ring, 0, 3);
        // Halfway into a GOP: the recording starts back at its keyframe.
        ring.push_video(Packet { pts: 3 * SECOND, key: true, data: vec![0; 100] });
        ring.push_video(Packet { pts: 3 * SECOND + SECOND / 10, key: false, data: vec![0; 100] });
        ring.start_recording();
        let first = ring.take_recorded();
        assert_eq!(first.video.len(), 2);
        assert!(first.video[0].key && first.video[0].pts == 3 * SECOND);
        assert!(!first.ended);

        // Much longer than the replay length: nothing is lost to trimming.
        fill(&mut ring, 4, 30);
        let rest = ring.take_recorded();
        assert_eq!(rest.video.len(), 300);
        assert_eq!(rest.audio.len(), 300);
        assert!(ring.take_recorded().video.is_empty());

        ring.clear();
        assert!(ring.take_recorded().ended);
    }

    /// An Annex B SPS + PPS; `level` tells two of them apart.
    fn header(level: u8) -> Vec<u8> {
        vec![0, 0, 0, 1, 0x67, 0x64, 0x00, level, 0xac, 0, 0, 0, 1, 0x68, 0xeb, 0xe3]
    }

    fn format(width: u32, seq_header: Vec<u8>) -> VideoFormat {
        VideoFormat { codec: Codec::H264, width, height: 1080, fps: 10, seq_header }
    }

    /// Like `fill`, with `params` inside each keyframe.
    fn fill_stream(ring: &mut Ring, from: i64, secs: i64, params: &[u8]) {
        for i in from * 10..(from + secs) * 10 {
            let key = i % 10 == 0;
            let data = if key { params.to_vec() } else { vec![0; 100] };
            ring.push_video(Packet { pts: i * SECOND / 10, key, data });
        }
    }

    #[test]
    fn a_late_header_and_a_restart_keep_the_buffer() {
        let mut ring = ring(60);
        ring.set_format(format(1920, Vec::new()));
        ring.update_seq_header(header(40));
        fill_stream(&mut ring, 0, 9, &header(40));
        // The next session starts without a header again.
        ring.set_format(format(1920, Vec::new()));
        assert_eq!(ring.seconds(), 8);
        assert_eq!(ring.snapshot(60, i64::MAX).unwrap().format.seq_header, header(40));
        ring.update_seq_header(Vec::new());
        ring.update_seq_header(header(40));
        fill_stream(&mut ring, 9, 3, &header(40));
        assert_eq!(ring.seconds(), 11);
    }

    #[test]
    fn a_different_header_clears_the_buffer() {
        let mut ring = ring(60);
        ring.set_format(format(1920, header(40)));
        fill_stream(&mut ring, 0, 5, &[0; 100]);
        ring.start_recording();
        ring.set_format(format(1920, header(41)));
        assert_eq!(ring.seconds(), 0);
        assert!(ring.take_recorded().ended);
    }

    #[test]
    fn a_header_that_differs_from_the_keyframes_does_not_clear_on_restart() {
        let mut ring = ring(60);
        ring.set_format(format(1920, header(40)));
        fill_stream(&mut ring, 0, 5, &header(41));
        ring.set_format(format(1920, header(40)));
        fill_stream(&mut ring, 5, 1, &header(41));
        assert_eq!(ring.seconds(), 5);
    }

    #[test]
    fn a_different_sps_after_a_restart_clears_and_ends_the_recording() {
        let mut ring = ring(60);
        ring.set_format(format(1920, Vec::new()));
        fill_stream(&mut ring, 0, 5, &header(40));
        ring.start_recording();
        ring.take_recorded();
        ring.set_format(format(1920, Vec::new()));
        fill_stream(&mut ring, 5, 3, &header(41));
        // Only the new session is left, and none of it went into the old file.
        assert_eq!(ring.seconds(), 2);
        let rest = ring.take_recorded();
        assert!(rest.ended && rest.video.is_empty());
    }

    #[test]
    fn the_same_sps_keeps_a_recording_going() {
        let mut ring = ring(60);
        ring.set_format(format(1920, Vec::new()));
        fill_stream(&mut ring, 0, 5, &header(40));
        ring.start_recording();
        ring.take_recorded();
        ring.set_format(format(1920, Vec::new()));
        fill_stream(&mut ring, 5, 3, &header(40));
        let rest = ring.take_recorded();
        assert!(!rest.ended);
        assert_eq!(rest.video.len(), 30);
        assert_eq!(ring.seconds(), 7);
    }

    #[test]
    fn a_different_size_clears_the_buffer() {
        let mut ring = ring(60);
        ring.set_format(format(1920, Vec::new()));
        fill_stream(&mut ring, 0, 5, &header(40));
        ring.start_recording();
        ring.set_format(format(1280, Vec::new()));
        assert_eq!((ring.seconds(), ring.bytes()), (0, 0));
        assert!(ring.take_recorded().ended);
    }

    #[test]
    fn another_codec_clears_the_buffer() {
        let mut ring = ring(60);
        ring.set_format(format(1920, header(40)));
        fill_stream(&mut ring, 0, 5, &header(40));
        ring.start_recording();
        ring.set_format(VideoFormat { codec: Codec::Hevc, ..format(1920, Vec::new()) });
        assert_eq!((ring.seconds(), ring.bytes()), (0, 0));
        assert!(ring.take_recorded().ended);
    }

    #[test]
    fn an_endless_gop_is_dropped_without_ending_a_recording() {
        let mut ring = ring(10);
        ring.start_recording();
        // One keyframe, then nothing but the frames that depend on it.
        let mut most = 0;
        for i in 0..6000 {
            ring.push_video(Packet { pts: i * SECOND / 10, key: i == 0, data: vec![0; 100] });
            ring.push_audio(0, Packet { pts: i * SECOND / 10, key: true, data: vec![0; 10] }, true);
            most = most.max(ring.seconds());
        }
        assert!(most <= 26, "held {most}s");
        assert!(ring.bytes() < 140 * 110);
        let recorded = ring.take_recorded();
        assert!(!recorded.ended);
        assert_eq!((recorded.video.len(), recorded.audio.len()), (6000, 6000));
        // And it recovers once keyframes come back.
        fill(&mut ring, 600, 3);
        assert_eq!(ring.seconds(), 2);
    }

    #[test]
    fn a_snapshot_ends_where_it_was_asked_to() {
        let mut ring = ring(60);
        ring.set_format(format(1920, Vec::new()));
        assert!(!ring.has_video());
        fill(&mut ring, 0, 20);
        assert!(ring.has_video());
        // Pressed just after the frame at 12.5 s.
        let end = 125 * SECOND / 10 + 1;
        let clip = ring.snapshot(5, end).unwrap();
        assert_eq!(clip.video.first().unwrap().pts, 7 * SECOND);
        assert_eq!(clip.video.last().unwrap().pts, 125 * SECOND / 10);
        assert_eq!(clip.audio[0].first().unwrap().pts, 7 * SECOND);
        assert_eq!(clip.audio[0].last().unwrap().pts, 125 * SECOND / 10);
        // Sound goes on to the end even when the last picture is older.
        ring.push_audio(0, Packet { pts: 199 * SECOND / 10 + SECOND / 20, key: true, data: vec![0; 10] }, true);
        let clip = ring.snapshot(5, 20 * SECOND).unwrap();
        assert_eq!(clip.video.last().unwrap().pts, 199 * SECOND / 10);
        assert_eq!(clip.audio[0].last().unwrap().pts, 199 * SECOND / 10 + SECOND / 20);
        // The last packet goes on for another 21 ms.
        assert!(ring.heard_until(199 * SECOND / 10 + SECOND / 20 + SECOND / 50));
        assert!(!ring.heard_until(20 * SECOND));
        // Nothing from before the buffer, say after it was cleared.
        ring.clear();
        assert!(ring.heard_until(20 * SECOND));
        fill(&mut ring, 30, 2);
        assert!(ring.snapshot(5, 25 * SECOND).is_none());
    }

    #[test]
    fn a_shorter_replay_trims_at_once() {
        let mut ring = ring(60);
        fill(&mut ring, 0, 40);
        ring.set_keep(5, 3);
        assert!(ring.seconds() <= 9, "buffered {}s", ring.seconds());
    }
    #[test]
    fn less_spare_footage_still_fills_a_clip() {
        let mut ring = Ring::new(10, 1);
        ring.set_audio_tracks(vec!["Audio".into()]);
        ring.set_format(format(1920, Vec::new()));
        fill(&mut ring, 0, 40);
        assert!((10..=12).contains(&ring.seconds()), "buffered {}s", ring.seconds());
        // Saved a quarter of a second after the key press, wherever that falls
        // between two keyframes.
        for end in 390..397 {
            let clip = ring.snapshot(10, end * SECOND / 10).unwrap();
            let length = clip.video.last().unwrap().pts - clip.video[0].pts;
            assert!(clip.video[0].key && length >= 10 * SECOND, "{} at {end}", length as f64 / SECOND as f64);
        }
    }

    #[test]
    fn a_recording_can_start_before_capture_does() {
        let mut ring = ring(10);
        ring.start_recording();
        ring.set_format(format(1920, Vec::new()));
        fill(&mut ring, 0, 2);
        let got = ring.take_recorded();
        assert!(!got.ended && got.format.is_some());
        assert_eq!(got.video.len(), 20);
    }

    #[test]
    fn a_reset_gives_everything_back() {
        let mut ring = ring(10);
        ring.set_format(format(1920, header(40)));
        fill(&mut ring, 0, 5);
        ring.reset();
        assert_eq!((ring.bytes(), ring.has_video(), ring.audio_names().len()), (0, false, 0));
        assert!(ring.snapshot(10, SECOND).is_none());
        // And it works again, with the same length.
        ring.set_audio_tracks(vec!["Audio".into()]);
        ring.set_format(format(1280, header(41)));
        fill(&mut ring, 0, 40);
        assert!((10..=14).contains(&ring.seconds()));
    }

    /// A replay of 10 s with system audio and an app, which is `open` or not
    /// for the next `secs`. Silence goes in the way audio.rs does it.
    fn fill_with_app(ring: &mut Ring, from: i64, secs: i64, open: bool) {
        for i in from * 10..(from + secs) * 10 {
            let packet = |size| Packet { pts: i * SECOND / 10, key: i % 10 == 0, data: vec![0; size] };
            ring.push_video(packet(100));
            ring.push_audio(0, packet(10), true);
            if open || ring.needs_silence(1) {
                ring.push_audio(1, packet(10), open);
            }
        }
    }

    fn ring_with_app() -> Ring {
        let mut ring = Ring::new(10, 3);
        ring.set_audio_tracks(vec!["System audio".into(), "Discord".into()]);
        ring.set_format(format(1920, Vec::new()));
        ring
    }

    #[test]
    fn a_clip_has_an_app_only_if_it_was_open_then() {
        let mut ring = ring_with_app();
        let tracks = |ring: &Ring, end: i64| ring.snapshot(10, end * SECOND).unwrap().audio.iter().map(Vec::len).collect::<Vec<_>>();
        // Never opened.
        fill_with_app(&mut ring, 0, 30, false);
        assert_eq!(tracks(&ring, 30)[1], 0);
        // Open for the last 4 s: only those.
        fill_with_app(&mut ring, 30, 4, true);
        assert_eq!(tracks(&ring, 34)[1], 40);
        // Closed since, but still heard in the first part of the clip. It goes
        // on with silence to the end, like the others.
        fill_with_app(&mut ring, 34, 6, false);
        let clip = ring.snapshot(10, 40 * SECOND).unwrap();
        assert_eq!(clip.audio[1][0].pts, 30 * SECOND);
        assert_eq!(clip.audio[1].last().unwrap().pts, clip.audio[0].last().unwrap().pts);
        // Now the clip starts after it was closed.
        fill_with_app(&mut ring, 40, 5, false);
        assert_eq!(tracks(&ring, 45)[1], 0);
        // And once it's gone from the buffer nothing is kept for it.
        fill_with_app(&mut ring, 45, 5, false);
        assert!(ring.audio[1].is_empty());
        assert_eq!(ring.bytes(), ring.video.len() * 100 + ring.audio[0].len() * 10);
        assert!(ring.heard_until(50 * SECOND - SECOND / 10));
        // Opened again, it starts anew without a hole.
        fill_with_app(&mut ring, 50, 3, true);
        let clip = ring.snapshot(10, 53 * SECOND).unwrap();
        assert_eq!((clip.audio[1].len(), clip.audio[1][0].pts), (30, 50 * SECOND));
    }

    #[test]
    fn a_track_goes_to_another_app_once_it_is_empty() {
        let mut ring = ring_with_app();
        ring.name_audio_track(1, "Roblox".into());
        fill_with_app(&mut ring, 0, 5, true);
        fill_with_app(&mut ring, 5, 5, false);
        assert!(ring.needs_silence(1));
        ring.start_recording();
        assert!(ring.take_recorded().names.iter().all(|(t, _)| *t == 0));
        fill_with_app(&mut ring, 10, 20, false);
        assert!(!ring.needs_silence(1));
        ring.name_audio_track(1, "CS2".into());
        fill_with_app(&mut ring, 30, 5, true);
        assert_eq!(ring.snapshot(10, 35 * SECOND).unwrap().audio_names[1], "CS2");
        // A recording is told the name when the app joins, and only then.
        assert_eq!(ring.take_recorded().names, [(1, "CS2".to_string())]);
        fill_with_app(&mut ring, 35, 60, false);
        assert!(ring.needs_silence(1), "the recording has it");
        assert!(ring.take_recorded().names.is_empty());
    }

    #[test]
    fn a_track_that_goes_on_has_no_hole() {
        let mut ring = ring_with_app();
        for (n, open) in [true, false, true, false, true].into_iter().enumerate() {
            fill_with_app(&mut ring, n as i64 * 3, 3, open);
        }
        let times: Vec<i64> = ring.audio[1].iter().map(|p| p.pts).collect();
        assert_eq!(times.len(), ring.audio[0].len());
        assert!(times.windows(2).all(|t| t[1] - t[0] == SECOND / 10));
    }

    #[test]
    fn a_recording_has_an_app_from_when_it_was_opened() {
        let mut ring = ring_with_app();
        // Closed a moment before the recording starts.
        fill_with_app(&mut ring, 0, 5, true);
        fill_with_app(&mut ring, 5, 2, false);
        ring.start_recording();
        fill_with_app(&mut ring, 7, 30, false);
        let of_app = |r: Recorded| r.audio.iter().filter(|(t, _)| *t == 1).map(|(_, p)| p.pts).collect::<Vec<_>>();
        assert!(of_app(ring.take_recorded()).is_empty());
        // Opened and closed: from then on it stays, however long that is.
        fill_with_app(&mut ring, 37, 5, true);
        fill_with_app(&mut ring, 42, 60, false);
        let times = of_app(ring.take_recorded());
        assert_eq!((times.len(), times[0]), (650, 37 * SECOND));
        assert!(times.windows(2).all(|t| t[1] - t[0] == SECOND / 10));
        // Over: nothing is kept for it any more.
        ring.stop_recording();
        fill_with_app(&mut ring, 102, 1, false);
        assert!(ring.audio[1].is_empty());
        // One that's open when it starts is in it from the start.
        fill_with_app(&mut ring, 103, 3, true);
        ring.start_recording();
        assert_eq!(of_app(ring.take_recorded())[0], 105 * SECOND);
    }
}
