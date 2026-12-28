//! Turning a clip's audio tracks into one sound, for saving and for playing.
//! Decoding and the speakers are behind traits, so all of the timing is tested
//! on any host.

use crate::Result;
use pirouette_core::mp4::AAC_RATE as RATE;

/// Left and right.
pub type Frame = [f32; 2];

/// Some decoded sound.
#[derive(Clone, Debug, Default)]
pub struct Piece {
    /// Seconds from the clip's first picture.
    pub time: f64,
    pub rate: u32,
    pub channels: usize,
    pub pcm: Vec<i16>,
}

/// One track, decoded in order.
pub trait Decode {
    /// Go on from `t` or a little before it.
    fn seek(&mut self, t: f64) -> Result<()>;
    /// None at the end.
    fn next(&mut self) -> Result<Option<Piece>>;
}

fn stereo(s: &[i16]) -> Frame {
    let v = |i: usize| s[i] as f32 / 32768.0;
    match s.len() {
        1 => [v(0); 2],
        2 => [v(0), v(1)],
        // Surround: the voices are in the middle one.
        _ => [v(0) + v(2) * 0.7, v(1) + v(2) * 0.7],
    }
}

/// A timestamp this far off (source samples) is rounding, not a gap.
const JITTER: i64 = 2;

/// A track as an unbroken row of 48 kHz frames from any point on, silent
/// where the track has nothing.
pub struct Stem<D> {
    dec: D,
    /// The clip's length in seconds. Silence isn't made up beyond it.
    length: f64,
    /// Clip time of the first frame.
    start: f64,
    rate: u32,
    /// Source samples placed since `start`.
    placed: i64,
    /// Where between `last` and the next source sample the next frame is.
    phase: f64,
    last: Frame,
    ready: std::collections::VecDeque<Frame>,
    done: bool,
}

impl<D: Decode> Stem<D> {
    pub fn new(dec: D, length: f64) -> Self {
        let ready = Default::default();
        Self { dec, length, start: 0.0, rate: RATE, placed: 0, phase: 1.0, last: [0.0; 2], ready, done: false }
    }

    pub fn seek(&mut self, t: f64) -> Result<()> {
        self.dec.seek(t)?;
        self.start = t;
        self.restart();
        self.ready.clear();
        self.done = false;
        Ok(())
    }

    fn restart(&mut self) {
        (self.placed, self.phase, self.last) = (0, 1.0, [0.0; 2]);
    }

    /// The next frames; silence after the end.
    pub fn read(&mut self, out: &mut [Frame]) -> Result<()> {
        while self.ready.len() < out.len() && !self.done {
            match self.dec.next()? {
                Some(piece) => self.place(&piece),
                None => self.done = true,
            }
        }
        out.fill_with(|| self.ready.pop_front().unwrap_or_default());
        Ok(())
    }

    fn place(&mut self, p: &Piece) {
        if p.rate == 0 || p.channels == 0 {
            return;
        }
        if p.rate != self.rate {
            // Only ever at the start, when the rate first becomes known.
            self.start += self.placed as f64 / self.rate as f64;
            self.rate = p.rate;
            self.restart();
        }
        let end = ((self.length - self.start) * self.rate as f64) as i64;
        let at = ((p.time - self.start) * self.rate as f64).round() as i64;
        let mut skip = 0;
        if (at - self.placed).abs() > JITTER {
            for _ in self.placed..at.min(end) {
                self.push([0.0; 2]);
            }
            skip = (self.placed - at).max(0) as usize;
        }
        for s in p.pcm.chunks_exact(p.channels).skip(skip) {
            self.push(stereo(s));
        }
    }

    /// The next source sample. Makes the frames that lie before it.
    fn push(&mut self, s: Frame) {
        self.placed += 1;
        if self.rate == RATE {
            self.ready.push_back(s);
            return;
        }
        while self.phase <= 1.0 {
            let mix = |i: usize| self.last[i] + (s[i] - self.last[i]) * self.phase as f32;
            self.ready.push_back([mix(0), mix(1)]);
            self.phase += self.rate as f64 / RATE as f64;
        }
        self.phase -= 1.0;
        self.last = s;
    }
}

/// Several stems at their volumes.
pub struct Mixer<D> {
    stems: Vec<Input<D>>,
    part: Vec<Frame>,
}

struct Input<D> {
    track: usize,
    stem: Stem<D>,
    /// Now, and where it's going.
    gain: f32,
    target: f32,
}

impl<D: Decode> Mixer<D> {
    /// (audio track, its stem), all silent.
    pub fn new(stems: Vec<(usize, Stem<D>)>) -> Self {
        let stems = stems.into_iter().map(|(track, stem)| Input { track, stem, gain: 0.0, target: 0.0 }).collect();
        Self { stems, part: Vec::new() }
    }

    /// Tracks that aren't mentioned are silent.
    pub fn set(&mut self, gains: &[(usize, f32)]) {
        for i in &mut self.stems {
            i.target = gains.iter().find(|g| g.0 == i.track).map_or(0.0, |g| g.1);
        }
    }

    pub fn seek(&mut self, t: f64) -> Result<()> {
        for i in &mut self.stems {
            i.stem.seek(t)?;
            i.gain = i.target;
        }
        Ok(())
    }

    /// A change in volume is spread over `out`, or it would click.
    pub fn read(&mut self, out: &mut [Frame]) -> Result<()> {
        out.fill([0.0; 2]);
        self.part.resize(out.len(), [0.0; 2]);
        for i in &mut self.stems {
            // Silent ones are read too, to stay level with the others.
            i.stem.read(&mut self.part)?;
            let step = (i.target - i.gain) / out.len().max(1) as f32;
            for (n, (o, p)) in out.iter_mut().zip(&self.part).enumerate() {
                let g = i.gain + step * (n + 1) as f32;
                o[0] += p[0] * g;
                o[1] += p[1] * g;
            }
            i.gain = i.target;
        }
        for o in out {
            *o = o.map(|v| v.clamp(-1.0, 1.0));
        }
        Ok(())
    }
}

/// The loudest sample in each of `buckets` equal parts of the clip, 0 to 1.
/// `progress` hears about it after each part, and stops it with false.
pub fn peaks<D: Decode>(stem: &mut Stem<D>, buckets: usize, mut progress: impl FnMut(&[f32]) -> bool) -> Result<Vec<f32>> {
    let mut peaks = vec![0.0f32; buckets];
    let total = (stem.length * RATE as f64) as usize;
    let mut block = Vec::new();
    stem.seek(0.0)?;
    for i in 0..buckets {
        block.resize(total * (i + 1) / buckets - total * i / buckets, [0.0; 2]);
        stem.read(&mut block)?;
        peaks[i] = block.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs())).min(1.0);
        if !progress(&peaks) {
            break;
        }
    }
    Ok(peaks)
}

/// The speakers.
pub trait Out {
    /// Frames written that haven't been heard yet.
    fn queued(&mut self) -> Result<usize>;
    /// Seconds between a frame's turn and hearing it.
    fn latency(&self) -> f64;
    fn write(&mut self, frames: &[Frame]) -> Result<()>;
    fn start(&mut self) -> Result<()>;
    /// Go quiet at once, and forget what was written.
    fn stop(&mut self) -> Result<()>;
}

/// How much sound waits in the speakers' buffer. A change in volume is heard
/// this much later; a hitch that lasts longer is heard as a gap.
const QUEUE: usize = RATE as usize * 80 / 1000;
/// Sound and picture may be this far apart before the sound jumps. Below
/// what people notice.
const APART: f64 = 0.045;
/// Written at a time.
const BLOCK: usize = 480;

/// Keeps the speakers fed with what belongs to the picture.
pub struct Pump<D, O> {
    mixer: Mixer<D>,
    pub out: O,
    /// Clip time of the next frame to write, while playing.
    next: Option<f64>,
}

impl<D: Decode, O: Out> Pump<D, O> {
    pub fn new(mixer: Mixer<D>, out: O) -> Self {
        Self { mixer, out, next: None }
    }

    /// Call every 10 to 20 ms. `now` is the clip time on screen this instant,
    /// or None when nothing plays.
    pub fn step(&mut self, now: impl Fn() -> Option<f64>, gains: &[(usize, f32)]) -> Result<()> {
        self.mixer.set(gains);
        let Some(at) = now() else { return self.stop() };
        if let Some(next) = self.next {
            let heard = at + self.out.queued()? as f64 / RATE as f64 + self.out.latency();
            if (next - heard).abs() > APART {
                self.stop()?;
            }
        }
        if self.next.is_none() {
            // Getting going takes a moment, so aim a little ahead and wait
            // for the picture to get there, or skip what it's already past.
            let from = at + self.out.latency() + 0.03;
            self.mixer.seek(from)?;
            let mut block = vec![[0.0; 2]; BLOCK];
            self.mixer.read(&mut block)?;
            let Some(at) = now() else { return Ok(()) };
            let early = ((from - at - self.out.latency()) * RATE as f64).round() as i64;
            if early >= 0 {
                self.out.write(&vec![[0.0; 2]; (early as usize).min(RATE as usize / 10)])?;
            } else {
                let mut late = -early as usize;
                while late >= block.len() {
                    late -= block.len();
                    self.mixer.read(&mut block)?;
                }
                block.drain(..late);
            }
            self.out.write(&block)?;
            let written = early.max(0) as usize + block.len();
            self.next = Some(at + self.out.latency() + written as f64 / RATE as f64);
            self.fill()?;
            return self.out.start();
        }
        self.fill()
    }

    fn fill(&mut self) -> Result<()> {
        let mut block = [[0.0; 2]; BLOCK];
        let missing = QUEUE.saturating_sub(self.out.queued()?);
        for _ in 0..missing.div_ceil(BLOCK) {
            self.mixer.read(&mut block)?;
            self.out.write(&block)?;
            self.next = self.next.map(|t| t + BLOCK as f64 / RATE as f64);
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        match self.next.take() {
            Some(_) => self.out.stop(),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// A track whose sample at clip time t is `t` itself (in 1/100 of full
    /// scale), in packets of 1024, with nothing in `hole`.
    struct Ramp {
        rate: u32,
        channels: usize,
        offset: f64,
        length: f64,
        hole: (f64, f64),
        i: i64,
        /// Every other timestamp is this much off.
        jitter: f64,
    }

    fn ramp(rate: u32, channels: usize) -> Ramp {
        Ramp { rate, channels, offset: 0.0, length: 10.0, hole: (0.0, 0.0), i: 0, jitter: 0.0 }
    }

    impl Decode for Ramp {
        fn seek(&mut self, t: f64) -> Result<()> {
            self.i = (((t - self.offset) * self.rate as f64 / 1024.0).floor() as i64 - 1).max(0);
            Ok(())
        }
        fn next(&mut self) -> Result<Option<Piece>> {
            loop {
                let time = self.offset + self.i as f64 * 1024.0 / self.rate as f64;
                self.i += 1;
                if time >= self.length {
                    return Ok(None);
                }
                if time >= self.hole.0 && time < self.hole.1 {
                    continue;
                }
                let sample = |n: usize| ((time + (n / self.channels) as f64 / self.rate as f64) / 100.0 * 32768.0).round() as i16;
                let pcm = (0..1024 * self.channels).map(sample).collect();
                let time = time + if self.i % 2 == 0 { self.jitter } else { 0.0 };
                return Ok(Some(Piece { time, rate: self.rate, channels: self.channels, pcm }));
            }
        }
    }

    /// Clip times heard in the `secs` from `t` on.
    fn times(dec: Ramp, t: f64, secs: f64) -> Vec<f64> {
        let mut stem = Stem::new(dec, 10.0);
        stem.seek(t).unwrap();
        let mut out = vec![[0.0; 2]; (secs * RATE as f64) as usize];
        // In odd pieces, as they're asked for in real life.
        for part in out.chunks_mut(777) {
            stem.read(part).unwrap();
        }
        assert!(out.iter().all(|f| f[0] == f[1]));
        out.iter().map(|f| f[0] as f64 * 100.0).collect()
    }

    /// One step of a 16 bit sample is 3 ms on the ramp.
    const EXACT: f64 = 0.0035;

    #[test]
    fn stems_are_in_time_at_any_rate() {
        for (rate, channels) in [(48_000, 2), (48_000, 1), (44_100, 2), (32_000, 1), (96_000, 2)] {
            for t in [0.0, 0.5, 3.21] {
                let v = times(ramp(rate, channels), t, 2.0);
                for (i, heard) in v.iter().enumerate() {
                    let want = t + i as f64 / RATE as f64;
                    assert!((heard - want).abs() < EXACT, "{rate} Hz from {t}: {heard} at {want}");
                }
            }
        }
    }

    #[test]
    fn gaps_are_silent_and_rounding_is_not_a_gap() {
        let v = times(Ramp { hole: (2.0, 3.0), ..ramp(48_000, 2) }, 1.0, 4.0);
        for (i, heard) in v.iter().enumerate() {
            let want = 1.0 + i as f64 / RATE as f64;
            let quiet = (2.03..2.99).contains(&want);
            let near = (1.99..2.03).contains(&want) || (2.99..3.03).contains(&want);
            assert!(near || (heard - if quiet { 0.0 } else { want }).abs() < EXACT, "{heard} at {want}");
        }
        // Timestamps rounded to the millisecond or so: no silence between.
        let v = times(Ramp { jitter: 0.00004, ..ramp(48_000, 2) }, 1.0, 4.0);
        assert!(v.windows(2).all(|w| (w[1] - w[0]).abs() < EXACT));
        // A track that starts late, and one that starts before the picture.
        let v = times(Ramp { offset: 0.5, ..ramp(48_000, 2) }, 0.0, 1.0);
        assert!(v[..23_900].iter().all(|t| *t == 0.0) && (v[24_100] - 0.502).abs() < EXACT);
        let v = times(Ramp { offset: -0.4, ..ramp(48_000, 2) }, 0.0, 1.0);
        assert!(v[0].abs() < EXACT && (v[24_000] - 0.5).abs() < EXACT);
        // After the end there's silence, not an error.
        let v = times(ramp(48_000, 2), 9.5, 1.0);
        assert!((v[1000] - 9.52).abs() < EXACT && v[30_000..].iter().all(|t| *t == 0.0));
    }

    #[test]
    fn a_wild_timestamp_does_not_fill_the_memory() {
        let far = Ramp { offset: 1e9, length: 1e10, ..ramp(48_000, 2) };
        let mut stem = Stem::new(far, 10.0);
        stem.seek(0.0).unwrap();
        stem.dec.i = 0;
        stem.read(&mut [[0.0; 2]; 100]).unwrap();
        assert!(stem.ready.len() < 11 * RATE as usize);
    }

    #[test]
    fn volumes_add_up_and_change_without_a_jump() {
        let stem = || Stem::new(ramp(48_000, 2), 10.0);
        let mut m = Mixer::new(vec![(0, stem()), (3, stem())]);
        m.set(&[(3, 0.5)]);
        m.seek(4.0).unwrap();
        let mut out = vec![[0.0; 2]; 480];
        m.read(&mut out).unwrap();
        assert!(out.iter().all(|f| (f[0] - 0.02).abs() < 1e-3));
        // Both, over one block.
        m.set(&[(3, 0.5), (0, 1.0)]);
        m.read(&mut out).unwrap();
        assert!(out.windows(2).all(|w| (w[1][0] - w[0][0]).abs() < 2e-4), "it jumps");
        assert!((out[479][0] - 0.06).abs() < 1e-3);
        // Too loud is cut off, not wrapped around.
        m.set(&[(0, 50.0), (3, 50.0)]);
        m.read(&mut out).unwrap();
        assert_eq!(out[479], [1.0; 2]);
    }

    #[test]
    fn peaks_find_the_loudest_sample() {
        let mut stem = Stem::new(ramp(44_100, 1), 10.0);
        let mut seen = 0;
        let p = peaks(&mut stem, 100, |_| {
            seen += 1;
            true
        });
        assert_eq!(seen, 100);
        for (i, p) in p.unwrap().iter().enumerate() {
            assert!((p - (i + 1) as f32 / 1000.0).abs() < 1e-4, "{i}: {p}");
        }
        let p = peaks(&mut stem, 100, |_| false).unwrap();
        assert!(p[0] > 0.0 && p[1] == 0.0);
    }

    /// Speakers on a clock of their own. Remembers what was heard when.
    struct Fake {
        clock: Rc<Cell<f64>>,
        queue: std::collections::VecDeque<Frame>,
        started: Option<f64>,
        played: usize,
        heard: Vec<(f64, f64)>,
        gaps: usize,
    }

    const LATENCY: f64 = 0.015;

    impl Fake {
        fn run(&mut self) {
            let Some(started) = self.started else { return };
            let due = ((self.clock.get() - started) * RATE as f64) as usize;
            while self.played < due {
                let at = started + self.played as f64 / RATE as f64 + LATENCY;
                match self.queue.pop_front() {
                    Some(f) => self.heard.push((at, f[0] as f64 * 100.0)),
                    None => self.gaps += 1,
                }
                self.played += 1;
            }
        }
    }

    impl Out for Fake {
        fn queued(&mut self) -> Result<usize> {
            self.run();
            Ok(self.queue.len())
        }
        fn latency(&self) -> f64 {
            LATENCY
        }
        fn write(&mut self, f: &[Frame]) -> Result<()> {
            self.queue.extend(f);
            Ok(())
        }
        fn start(&mut self) -> Result<()> {
            (self.started, self.played) = (Some(self.clock.get()), 0);
            Ok(())
        }
        fn stop(&mut self) -> Result<()> {
            self.run();
            self.started = None;
            self.queue.clear();
            Ok(())
        }
    }

    /// Decodes in real time: seeking costs 12 ms.
    struct Slow(Ramp, Rc<Cell<f64>>);
    impl Decode for Slow {
        fn seek(&mut self, t: f64) -> Result<()> {
            self.1.set(self.1.get() + 0.012);
            self.0.seek(t)
        }
        fn next(&mut self) -> Result<Option<Piece>> {
            self.0.next()
        }
    }

    #[test]
    fn sound_stays_with_the_picture() {
        let clock = Rc::new(Cell::new(100.0));
        let out = Fake { clock: clock.clone(), queue: Default::default(), started: None, played: 0, heard: vec![], gaps: 0 };
        let stem = Stem::new(Slow(ramp(48_000, 2), clock.clone()), 10.0);
        let mut pump = Pump::new(Mixer::new(vec![(0, stem)]), out);
        // Clip time 0 on the clock; None = paused.
        let zero = Cell::new(None);
        let run = |pump: &mut Pump<Slow, Fake>, secs: f64| {
            let until = clock.get() + secs;
            pump.out.heard.clear();
            while clock.get() < until {
                pump.step(|| zero.get().map(|z: f64| clock.get() - z), &[(0, 1.0)]).unwrap();
                clock.set(clock.get() + 0.012);
            }
            // (how far the sound was off, when) after getting going.
            let z = zero.get().unwrap_or(0.0);
            let off: Vec<f64> = pump.out.heard.iter().filter(|h| h.1 > 0.0).map(|h| h.1 - (h.0 - z)).collect();
            off
        };
        assert!(run(&mut pump, 0.5).is_empty());

        zero.set(Some(clock.get() - 3.0)); // plays from 3 s
        let off = run(&mut pump, 2.0);
        assert!(off.len() > 90_000 && off.iter().all(|o| o.abs() < 0.005), "{:?}", off.iter().fold(0.0f64, |m, o| m.max(o.abs())));
        assert_eq!(pump.out.gaps, 0);
        // The picture's clock leans a little: nothing happens.
        zero.set(zero.get().map(|z| z + 0.02));
        let off = run(&mut pump, 0.5);
        assert!(off.len() > 22_000 && off.iter().all(|o| o.abs() < 0.026));
        // It has to wait 150 ms: the sound follows.
        zero.set(zero.get().map(|z| z + 0.15));
        run(&mut pump, 0.1);
        assert!(run(&mut pump, 0.5).iter().all(|o| o.abs() < 0.005));
        // Back to the start, as when looping.
        zero.set(Some(clock.get() - 3.0));
        run(&mut pump, 0.1);
        let off = run(&mut pump, 0.5);
        assert!(off.len() > 22_000 && off.iter().all(|o| o.abs() < 0.005));
        // Paused: quiet at once.
        zero.set(None);
        run(&mut pump, 0.05);
        assert!(run(&mut pump, 0.5).is_empty() && pump.out.queue.is_empty());
        assert_eq!(pump.out.gaps, 0);
    }
}
