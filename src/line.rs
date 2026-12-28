//! One sound source on the shared timeline: puts each packet where its time
//! says it belongs and hands the mixer blocks without gaps.
//!
//! A device's packets arrive promptly, with exact times. The sound of a single
//! app comes from a virtual device in Windows that does neither as well: its
//! times wobble and its packets can come long after their time. Followed to the
//! letter, the wobble turns into tiny holes, and late packets have missed their
//! block again and again, both of which sound like skipping. So such a source
//! gets more slack, and if it's always late it's moved back, once, to where its
//! packets make it.

use crate::prelude::*;

use alloc::collections::VecDeque;

use crate::follow::QUIET;

/// Interleaved stereo.
const CH: usize = 2;
const RATE: i64 = 48_000;

/// Frames. How strictly a source's times are followed.
#[derive(Clone, Copy)]
pub struct Rules {
    /// Less than this between a packet's time and the end of the one before is
    /// only wobble.
    pub slack: i64,
    /// How far the source may be moved back in all, if its packets are late.
    pub room: i64,
}

pub const DEVICE: Rules = Rules { slack: RATE / 100, room: 0 };
pub const APP: Rules = Rules { slack: RATE * 7 / 100, room: RATE / 5 };

/// Times that are off by less than this are only rounded.
const EXACT: i64 = RATE / 500;

/// Moved back by this much more than it was late, so that the next packet
/// isn't late as well.
const MARGIN: i64 = RATE / 50;

/// Silence this short in the middle of a sound doesn't come from the app:
/// Windows ran out of it (it's known to, for single apps).
const HOLE: core::ops::RangeInclusive<u32> = 240..=2880;

/// A packet as it came in.
#[derive(Clone, Copy)]
pub struct Packet {
    /// When its first frame was heard, in 100 ns, if Windows knows.
    pub time: Option<i64>,
    /// When it was read.
    pub now: i64,
    pub frames: usize,
    /// Windows says that it lost some sound right before this.
    pub gap: bool,
}

/// Packets on their way from a stream to the mixer.
#[derive(Default)]
pub struct Inbox {
    /// With how many of the samples are each one's: none for a silent one.
    packets: Vec<(Packet, usize)>,
    samples: Vec<f32>,
}

impl Inbox {
    pub fn push(&mut self, packet: Packet, samples: &[f32]) {
        self.packets.push((packet, samples.len()));
        self.samples.extend_from_slice(samples);
    }

    pub fn iter(&self) -> impl Iterator<Item = (Packet, &[f32])> {
        let mut rest = self.samples.as_slice();
        self.packets.iter().map(move |&(packet, n)| {
            let (samples, after) = rest.split_at(n);
            rest = after;
            (packet, samples)
        })
    }

    /// Keeps its memory, for the next ones.
    pub fn clear(&mut self) {
        self.packets.clear();
        self.samples.clear();
    }
}

/// What went wrong, for the log. In frames, except for `holes` and `jumps`.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Faults {
    /// Silence put in where no sound came.
    pub filled: i64,
    /// Sound that was there already.
    pub doubled: i64,
    /// Sound that came too late to be mixed.
    pub missed: i64,
    /// How far the source has been moved back.
    pub moved: i64,
    /// How many holes there were in the sound as Windows gave it.
    pub holes: u32,
    /// How often a packet's time was later than the end of the one before,
    /// and by how much in all: a pause, or sound we never got.
    pub jumps: u32,
    pub jumped: i64,
}

impl Faults {
    /// ", ..." or nothing.
    pub fn text(&self) -> String {
        let ms = |frames: i64| frames * 1000 / RATE;
        let mut out = String::new();
        for (frames, what) in [
            (self.filled, "of pauses filled"),
            (self.doubled, "came twice"),
            (self.missed, "came too late"),
            (self.moved, "moved back"),
        ] {
            if frames > 0 {
                out += &format!(", {} ms {what}", ms(frames));
            }
        }
        if self.holes > 0 {
            out += &format!(", {} short holes from Windows", self.holes);
        }
        if self.jumps > 0 {
            out += &format!(", {} jumps in time of {} ms in all", self.jumps, ms(self.jumped));
        }
        out
    }
}

pub struct Line {
    rules: Rules,
    /// Interleaved samples; `fifo[0]` belongs to frame number `start`.
    fifo: VecDeque<f32>,
    start: i64,
    pub faults: Faults,
    /// Frames of pure silence so far, and the level right before them.
    zeros: u32,
    before: f32,
    /// When the last packet ended, by its own time.
    ended: Option<i64>,
}

impl Line {
    pub fn new(rules: Rules) -> Self {
        Self { rules, fifo: VecDeque::new(), start: 0, faults: Faults::default(), zeros: 0, before: 0.0, ended: None }
    }

    fn end(&self) -> i64 {
        self.start + (self.fifo.len() / CH) as i64
    }

    /// Make room for a packet of `frames` that begins at frame `at` (None: it
    /// has no usable time) and is read at `now`. Returns how many frames at its
    /// front to leave out; the rest is to be `push`ed.
    pub fn place(&mut self, at: Option<i64>, now: i64, frames: usize) -> usize {
        if let (Some(at), Some(ended)) = (at, self.ended)
            && at - ended > EXACT
        {
            self.faults.jumps += 1;
            self.faults.jumped += at - ended;
        }
        self.ended = at.map(|a| a + frames as i64);
        let at = at.map(|a| a + self.faults.moved);
        if self.fifo.is_empty() {
            self.start = at.unwrap_or(now - frames as i64);
            return 0;
        }
        // Without a time, carry on where we are.
        let gap = at.map_or(0, |a| a - self.end());
        if gap > self.rules.slack {
            self.fifo.extend(core::iter::repeat_n(0.0, gap as usize * CH));
            self.faults.filled += gap;
        } else if gap < -self.rules.slack {
            let skip = (-gap).min(frames as i64);
            self.faults.doubled += skip;
            return skip as usize;
        }
        0
    }

    pub fn push(&mut self, frame: [f32; CH]) {
        self.fifo.extend(frame);
    }

    /// Look for holes in the sound as it comes in.
    pub fn listen(&mut self, frame: [f32; CH]) {
        let level = frame[0].abs().max(frame[1].abs());
        if level == 0.0 {
            self.zeros = self.zeros.saturating_add(1);
            return;
        }
        // A sound that ends by itself fades out. This one was cut.
        if HOLE.contains(&self.zeros) && self.before > QUIET && level > QUIET {
            self.faults.holes += 1;
        }
        self.zeros = 0;
        self.before = level;
    }

    /// Move the frames from `pos` on into `block`, silence where there are none.
    pub fn take(&mut self, pos: i64, block: &mut [f32]) {
        block.fill(0.0);
        let n = (block.len() / CH) as i64;
        if self.start < pos && !self.fifo.is_empty() {
            let late = pos - self.start;
            let left = self.rules.room - self.faults.moved;
            if late <= left {
                let by = (late + MARGIN).min(left);
                self.faults.moved += by;
                self.start += by;
            } else {
                let lost = late.min((self.fifo.len() / CH) as i64);
                self.faults.missed += lost;
                self.fifo.drain(..lost as usize * CH);
                self.start += late;
            }
        }
        let offset = self.start - pos;
        if self.fifo.is_empty() || offset >= n {
            return;
        }
        let take = ((n - offset) as usize * CH).min(self.fifo.len());
        for (to, s) in block[offset as usize * CH..].iter_mut().zip(self.fifo.drain(..take)) {
            *to = s;
        }
        self.start += (take / CH) as i64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: i64 = 480;
    const BLOCK: i64 = 1024;

    /// Ten seconds of a tone (a rising count, so it's clear what's missing) as
    /// `audio.rs` would record it, reading every 40 ms and mixing `delay`
    /// frames behind. Packets come `late` frames after their end, with times
    /// that are off by `wobble(i)`; None for a packet without a time.
    /// Returns the frames that were mixed, 0 for silence, and the faults.
    fn record(rules: Rules, delay: i64, late: i64, wobble: impl Fn(i64) -> Option<i64>) -> (Vec<i64>, Faults) {
        let mut line = Line::new(rules);
        let (mut next, mut pos, mut out) = (0, 0, Vec::new());
        let mut block = vec![0.0; BLOCK as usize * CH];
        for now in (0..RATE * 10).step_by(RATE as usize / 25) {
            while (next + 1) * PACKET + late <= now {
                let begins = next * PACKET;
                let skip = line.place(wobble(next).map(|w| begins + w), now, PACKET as usize);
                for f in skip as i64..PACKET {
                    line.push([(begins + f + 1) as f32; CH]);
                }
                next += 1;
            }
            while pos + BLOCK <= now - delay {
                line.take(pos, &mut block);
                out.extend(block.chunks(CH).map(|f| f[0] as i64));
                pos += BLOCK;
            }
        }
        (out, line.faults)
    }

    /// How often the recorded sound doesn't simply go on, from 1 s in.
    fn skips(out: &[i64]) -> usize {
        out[RATE as usize..].windows(2).filter(|w| w[1] != w[0] + 1).count()
    }

    const APP_DELAY: i64 = RATE * 3 / 10;
    const DEVICE_DELAY: i64 = RATE / 10;

    #[test]
    fn prompt_packets_are_recorded_as_they_are() {
        for (rules, delay) in [(DEVICE, DEVICE_DELAY), (APP, APP_DELAY)] {
            let (out, faults) = record(rules, delay, 0, |_| Some(0));
            assert_eq!(out[5], 6);
            assert_eq!((skips(&out), faults), (0, Faults::default()));
        }
    }

    /// This is what an app's track sounded like before.
    #[test]
    fn late_or_uneven_packets_used_to_skip() {
        assert!(skips(&record(DEVICE, DEVICE_DELAY, RATE * 12 / 100, |_| Some(0)).0) > 100);
        assert!(skips(&record(DEVICE, DEVICE_DELAY, 0, |i| Some(i % 7 * 200)).0) > 100);
    }

    #[test]
    fn an_app_may_be_late_and_uneven() {
        // Within the mixer's delay it stays exactly in time.
        for late in [0, RATE / 20, RATE * 12 / 100, RATE / 4] {
            for wobble in [0, 200, 400] {
                let (out, faults) = record(APP, APP_DELAY, late, |i| Some(i % 7 * wobble));
                assert_eq!(skips(&out), 0, "{late} late, {wobble} off");
                assert_eq!(faults.jumps > 0, wobble > 0);
                assert_eq!(Faults { jumps: 0, jumped: 0, ..faults }, Faults::default());
            }
        }
    }

    #[test]
    fn an_app_that_is_later_still_is_moved_back_once() {
        for late in [RATE * 35 / 100, RATE * 45 / 100] {
            let (out, faults) = record(APP, APP_DELAY, late, |_| Some(0));
            assert_eq!(skips(&out), 0, "{late} late, {faults:?}");
            assert!(faults.moved > 0 && faults.moved <= APP.room && faults.missed == 0, "{faults:?}");
        }
        // There's a limit to how far the sound may be behind the picture.
        let (_, faults) = record(APP, APP_DELAY, RATE, |_| Some(0));
        assert!(faults.moved <= APP.room && faults.missed > 0, "{faults:?}");
    }

    #[test]
    fn packets_without_a_time_follow_each_other() {
        for (rules, delay) in [(DEVICE, DEVICE_DELAY), (APP, APP_DELAY)] {
            assert_eq!(skips(&record(rules, delay, 0, |_| None).0), 0);
        }
    }

    #[test]
    fn a_real_pause_stays_as_long_as_it_was() {
        for rules in [DEVICE, APP] {
            let mut line = Line::new(rules);
            for at in [0, 480, 960 + 4800] {
                assert_eq!(line.place(Some(at), at + 480, 480), 0);
                (0..480).for_each(|_| line.push([1.0; CH]));
            }
            assert_eq!((line.faults.filled, line.faults.jumps, line.faults.jumped), (4800, 1, 4800));
            let mut block = vec![0.0; 6240 * CH];
            line.take(0, &mut block);
            let heard = |frame: usize| block[frame * CH] == 1.0;
            assert!(heard(959) && !heard(960) && !heard(5759) && heard(5760) && heard(6239));
        }
    }

    #[test]
    fn holes_are_told_from_silence() {
        let count = |frames: &[(usize, f32)]| {
            let mut line = Line::new(APP);
            frames.iter().for_each(|&(n, level)| (0..n).for_each(|_| line.listen([level, -level])));
            line.faults.holes
        };
        assert_eq!(count(&[(500, 0.3), (1440, 0.0), (500, 0.3), (480, 0.0), (9, 0.2)]), 2);
        // A pause between words, a sound that faded out, and a single zero.
        assert_eq!(count(&[(500, 0.3), (9600, 0.0), (500, 0.3)]), 0);
        assert_eq!(count(&[(500, 0.3), (99, 0.00001), (1440, 0.0), (500, 0.3)]), 0);
        assert_eq!(count(&[(500, 0.3), (1, 0.0), (500, 0.3)]), 0);
    }

    /// Lost packets that are too short to be filled in still have to show up in
    /// the log: that's how an app's track can skip without any other fault.
    #[test]
    fn lost_packets_are_counted() {
        let mut line = Line::new(APP);
        for i in (0..100).filter(|i| i % 4 != 3) {
            line.place(Some(i * PACKET), i * PACKET, PACKET as usize);
            (0..PACKET).for_each(|_| line.push([1.0; CH]));
        }
        assert_eq!((line.faults.jumps, line.faults.jumped), (24, 24 * PACKET));
        // Rounding and a time that's missing aren't jumps.
        let mut line = Line::new(APP);
        for at in [Some(0), Some(490), None, Some(5000), Some(5480)] {
            line.place(at, 0, PACKET as usize);
        }
        assert_eq!(line.faults.jumps, 0);
    }

    #[test]
    fn the_inbox_keeps_packets_and_their_samples_together() {
        let mut inbox = Inbox::default();
        let packet = |frames| Packet { time: Some(frames as i64), now: 0, frames, gap: false };
        for _ in 0..2 {
            inbox.push(packet(2), &[1.0, 2.0, 3.0, 4.0]);
            inbox.push(packet(480), &[]);
            inbox.push(packet(1), &[5.0, 6.0]);
            let got: Vec<_> = inbox.iter().map(|(p, s)| (p.frames, s.to_vec())).collect();
            assert_eq!(got, [(2, vec![1.0, 2.0, 3.0, 4.0]), (480, vec![]), (1, vec![5.0, 6.0])]);
            inbox.clear();
            assert_eq!(inbox.iter().count(), 0);
        }
    }

    #[test]
    fn says_what_went_wrong() {
        assert_eq!(Faults::default().text(), "");
        let faults = Faults { filled: 480, missed: 48_000, holes: 3, jumps: 2, jumped: 960, ..Default::default() };
        assert_eq!(
            faults.text(),
            ", 10 ms of pauses filled, 1000 ms came too late, 3 short holes from Windows, 2 jumps in time of 20 ms in all"
        );
    }
}
