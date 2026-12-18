//! Trim editor state. No rendering here: see `view_editor.rs`.
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Instant;

use pirouette_core::clips::ClipInfo;
use pirouette_core::discord;
use pirouette_core::mp4::{Probe, TrimRange};
use gpui::{Bounds, Pixels, RenderImage};

use crate::jobs::{self, PreviewCmd, Tx};
use crate::msg::SaveKind;
use crate::timeline::{self, Grab};

pub const STRIP_CELLS: usize = 12;

pub struct Editor {
    pub ver: u64,
    pub clip: ClipInfo,
    pub probe: Option<Probe>,
    pub duration: f64,
    pub start: f64,
    pub end: f64,
    pub playhead: f64,
    pub playing: bool,
    /// What is being dragged and how far (seconds) the cursor was from the edge.
    pub drag: Option<(Grab, f64)>,
    pub frame: Option<Arc<RenderImage>>,
    pub strip: Vec<Option<Arc<RenderImage>>>,
    /// Exact estimate from the sample tables, with the range it was made for.
    pub exact: Option<(f64, f64, u64)>,
    pub busy: Option<SaveKind>,
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    pub opened: Instant,
    tx: Tx,
    stop: Arc<AtomicBool>,
    prev_tx: Sender<PreviewCmd>,
    est_tx: Sender<(f64, f64)>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Editor {
    pub fn open(tx: &Tx, ver: u64, clip: ClipInfo) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let duration = clip.duration_secs.max(0.0);
        let prev_tx = jobs::spawn_preview(tx, ver, clip.path.clone(), stop.clone());
        let est_tx = jobs::spawn_estimator(tx, ver, clip.path.clone());
        jobs::probe(tx, ver, clip.path.clone());
        let _ = prev_tx.send(PreviewCmd::Seek(0.0));
        Self {
            ver,
            probe: None,
            duration,
            start: 0.0,
            end: duration,
            playhead: 0.0,
            playing: false,
            drag: None,
            frame: None,
            strip: vec![None; STRIP_CELLS],
            exact: None,
            busy: None,
            bounds: Rc::new(Cell::new(Bounds::default())),
            opened: Instant::now(),
            tx: tx.clone(),
            stop,
            prev_tx,
            est_tx,
            clip,
        }
    }

    pub fn ready(&self) -> bool {
        self.probe.is_some() || self.duration > 0.0
    }

    pub fn keyframes(&self) -> &[f64] {
        self.probe.as_ref().map(|p| p.keyframes.as_slice()).unwrap_or(&[])
    }

    pub fn on_probe(&mut self, p: Probe) {
        self.duration = p.duration_secs;
        self.start = 0.0;
        self.end = p.duration_secs;
        self.probe = Some(p);
        jobs::spawn_strip(&self.tx, self.ver, self.clip.path.clone(), self.duration, STRIP_CELLS, self.stop.clone());
        self.changed();
    }

    pub fn range(&self) -> TrimRange {
        TrimRange { start: self.start, end: self.end }
    }

    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    fn changed(&mut self) {
        let _ = self.est_tx.send((self.start, self.end));
    }

    pub fn on_estimate(&mut self, start: f64, end: f64, size: u64) {
        self.exact = Some((start, end, size));
    }

    /// Exact if the estimate matches the current range, else proportional.
    pub fn est_size(&self) -> u64 {
        if let Some((s, e, size)) = self.exact {
            if (s - self.start).abs() < 1e-6 && (e - self.end).abs() < 1e-6 {
                return size;
            }
        }
        let total = self.probe.as_ref().map(|p| p.file_size).unwrap_or(self.clip.size);
        timeline::proportional_size(total, self.start, self.end, self.duration)
    }

    pub fn is_exact(&self) -> bool {
        self.exact.is_some_and(|(s, e, _)| (s - self.start).abs() < 1e-6 && (e - self.end).abs() < 1e-6)
    }

    pub fn fits(&self) -> bool {
        discord::fits(self.est_size())
    }

    pub fn trimmed(&self) -> bool {
        self.start > 1e-6 || (self.duration - self.end).abs() > 1e-6
    }

    /// Move the playhead and show that frame. Stops playback.
    pub fn seek(&mut self, t: f64) {
        self.playhead = t.clamp(0.0, self.duration);
        self.playing = false;
        let _ = self.prev_tx.send(PreviewCmd::Seek(self.playhead));
    }

    pub fn toggle_play(&mut self) {
        if self.playing {
            self.playing = false;
            let _ = self.prev_tx.send(PreviewCmd::Pause);
            return;
        }
        if self.playhead < self.start || self.playhead >= self.end - 0.05 {
            self.playhead = self.start;
        }
        self.playing = true;
        let _ = self.prev_tx.send(PreviewCmd::Play(self.playhead));
    }

    /// A decoded frame arrived. While playing it moves the playhead and loops
    /// at the end handle.
    pub fn on_frame(&mut self, t: f64, img: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        let old = self.frame.replace(img);
        if self.playing {
            self.playhead = t;
            if t >= self.end {
                self.playhead = self.start;
                let _ = self.prev_tx.send(PreviewCmd::Play(self.start));
            }
        }
        old
    }

    pub fn on_ended(&mut self) {
        if self.playing {
            self.playhead = self.start;
            let _ = self.prev_tx.send(PreviewCmd::Play(self.start));
        }
    }

    pub fn set_start(&mut self, t: f64) {
        self.start = timeline::snap_start(self.keyframes(), t, self.end);
        self.playhead = self.playhead.max(self.start);
        self.changed();
    }

    pub fn set_end(&mut self, t: f64) {
        self.end = timeline::snap_end(t, self.start, self.duration);
        self.playhead = self.playhead.min(self.end);
        self.changed();
    }

    /// Press on the timeline at `x` px from its left edge.
    pub fn press(&mut self, x: f32, width: f32) {
        if !self.ready() || width <= 0.0 {
            return;
        }
        let sx = timeline::time_to_frac(self.start, self.duration) * width;
        let ex = timeline::time_to_frac(self.end, self.duration) * width;
        let t = timeline::x_to_time(x, width, self.duration);
        match timeline::hit_test(x, sx, ex) {
            Grab::Start => {
                self.drag = Some((Grab::Start, t - self.start));
                let _ = self.prev_tx.send(PreviewCmd::Seek(self.start));
                self.playing = false;
            }
            Grab::End => {
                self.drag = Some((Grab::End, t - self.end));
                self.playing = false;
            }
            Grab::Playhead => {
                self.drag = Some((Grab::Playhead, 0.0));
                self.seek(t);
            }
        }
    }

    pub fn drag_to(&mut self, x: f32, width: f32) {
        let Some((grab, off)) = self.drag else { return };
        let t = timeline::x_to_time(x, width, self.duration) - off;
        match grab {
            Grab::Start => {
                self.set_start(t);
                self.seek(self.start);
            }
            Grab::End => {
                self.set_end(t);
                self.seek((self.end - 0.1).max(self.start));
            }
            Grab::Playhead => self.seek(t),
        }
    }

    pub fn release(&mut self) {
        self.drag = None;
    }

    pub fn nudge(&mut self, dir: i32, shift: bool) {
        self.seek(timeline::nudge(self.playhead, dir, shift, self.duration));
    }

    pub fn mark_in(&mut self) {
        self.set_start(self.playhead);
    }

    pub fn mark_out(&mut self) {
        self.set_end(self.playhead);
    }
}
