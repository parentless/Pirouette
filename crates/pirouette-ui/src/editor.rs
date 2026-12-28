//! Trim editor state. No rendering here: see `view_editor.rs`.
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Instant;

use pirouette_core::clips::ClipInfo;
use pirouette_core::mp4::{Probe, TrimRange};
use pirouette_core::sound::{Action, Levels, MAX_PERCENT};
use gpui::{Bounds, Pixels, RenderImage};

use crate::backend;
use crate::jobs::{self, Tx, toast};
use crate::msg::SaveKind;
use crate::player::{Player, Tick};
use crate::timeline::{self, Grab};
use crate::wave::Wave;

pub const STRIP_CELLS: usize = 12;

/// What a save would do, as far as it matters for the size.
#[derive(Clone, PartialEq, Debug)]
pub struct Plan {
    pub start: f64,
    pub end: f64,
    /// For each audio track. The volumes don't matter, so mixes are empty.
    pub sounds: Vec<Action>,
}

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
    /// The sounds, one lane each under the strip.
    pub levels: Levels,
    /// For each lane, the picture of its sound.
    pub waves: Vec<Wave>,
    /// For each lane, where its volume slider is on screen.
    pub sliders: Vec<Rc<Cell<Bounds<Pixels>>>>,
    /// The lane whose volume is being dragged.
    pub volume_drag: Option<usize>,
    /// Exact estimate from the sample tables, with what it was made for.
    pub exact: Option<(Plan, u64)>,
    asked: Option<Plan>,
    pub busy: Option<SaveKind>,
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    tx: Tx,
    stop: Arc<AtomicBool>,
    player: Player,
    /// Played at full quality, with pictures this wide if that was asked.
    pub best: bool,
    width: u32,
    opened: Instant,
    /// A refresh callback is on its way (see `follow_playback`).
    pub following: bool,
    est_tx: Sender<Plan>,
}

/// The volume at a fraction of the slider. "As recorded" is easy to hit.
fn volume_at(frac: f32) -> u32 {
    let percent = (frac.clamp(0.0, 1.0) * MAX_PERCENT as f32).round() as u32;
    if percent.abs_diff(100) <= 3 { 100 } else { percent }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Editor {
    pub fn open(tx: &Tx, ver: u64, clip: ClipInfo, best: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let duration = clip.duration_secs.max(0.0);
        let mut player = Player::open(tx, ver, clip.path.clone(), best);
        crate::trace::watchdog(stop.clone());
        let est_tx = jobs::spawn_estimator(tx, ver, clip.path.clone());
        jobs::probe(tx, ver, clip.path.clone());
        player.seek(0.0);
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
            levels: Levels::default(),
            waves: Vec::new(),
            sliders: Vec::new(),
            volume_drag: None,
            exact: None,
            asked: None,
            busy: None,
            bounds: Rc::new(Cell::new(Bounds::default())),
            tx: tx.clone(),
            stop,
            player,
            best,
            width: 0,
            opened: Instant::now(),
            following: false,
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
        self.levels = Levels::new(&p.audio_names);
        self.waves = self.levels.lanes.iter().map(|_| Wave::default()).collect();
        self.sliders = self.levels.lanes.iter().map(|_| Rc::default()).collect();
        let tx = self.tx.clone();
        let failed = move |e| toast(&tx, format!("Can't play the sound: {e}"), true);
        self.player.sound = backend::playback(&self.clip.path, self.levels.sources(), self.duration, failed);
        self.probe = Some(p);
        jobs::spawn_strip(&self.tx, self.ver, self.clip.path.clone(), self.duration, STRIP_CELLS, self.stop.clone());
        let tracks = self.levels.lanes.iter().map(|l| l.track).collect();
        jobs::spawn_peaks(&self.tx, self.ver, self.clip.path.clone(), tracks, self.duration, self.stop.clone());
        self.levels_changed();
    }

    pub fn range(&self) -> TrimRange {
        TrimRange { start: self.start, end: self.end }
    }

    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    fn plan(&self) -> Plan {
        let mut sounds = self.levels.actions();
        for s in &mut sounds {
            if let Action::Mix(gains) = s {
                gains.clear();
            }
        }
        Plan { start: self.start, end: self.end, sounds }
    }

    fn changed(&mut self) {
        let plan = self.plan();
        if self.asked.as_ref() != Some(&plan) {
            let _ = self.est_tx.send(plan.clone());
            self.asked = Some(plan);
        }
    }

    /// Exact if the estimate is for what's chosen now, else proportional.
    pub fn est_size(&self) -> u64 {
        if let Some((plan, size)) = &self.exact
            && self.asked.as_ref() == Some(plan)
        {
            return *size;
        }
        let total = self.probe.as_ref().map(|p| p.file_size).unwrap_or(self.clip.size);
        timeline::proportional_size(total, self.start, self.end, self.duration)
    }

    /// Move the playhead, within the trim, and show that frame. Stops playback.
    pub fn seek(&mut self, t: f64) {
        self.playhead = timeline::within(t, self.start, self.end);
        self.playing = false;
        self.player.seek(self.playhead);
    }

    /// How wide the pictures are made, in device pixels.
    pub fn set_picture_width(&mut self, width: u32) {
        if std::mem::replace(&mut self.width, width) == width {
            return;
        }
        self.player.set_width(width);
        if !self.playing {
            self.player.seek(self.playhead);
        }
    }

    pub fn pause(&mut self) {
        self.playing = false;
        self.player.hush();
    }

    pub fn toggle_play(&mut self) {
        if self.playing { self.pause() } else { self.play_on() }
    }

    /// Play from the playhead, or from the start if it's at the end.
    fn play_on(&mut self) {
        if self.player.broken() {
            return;
        }
        if self.playhead < self.start || self.playhead >= self.end - 0.05 {
            self.playhead = self.start;
        }
        self.playing = true;
        self.player.play(self.playhead);
    }

    /// The picture for a seek arrived. Returns the one to free.
    pub fn on_frame(&mut self, img: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        // A late one: playback has begun meanwhile.
        if self.playing { Some(img) } else { self.frame.replace(img) }
    }

    /// The monitor refreshes: show the frame that's due, and loop at the end
    /// handle. Returns whether anything changed, and the picture to free.
    pub fn on_refresh(&mut self) -> (bool, Option<Arc<RenderImage>>) {
        let (t, old) = match self.player.tick(self.opened.elapsed().as_secs_f64()) {
            Tick::Same => return (false, None),
            Tick::Show(t, img) if t < self.end => (t, self.frame.replace(img)),
            Tick::Show(..) | Tick::Ended => {
                self.player.play(self.start);
                (self.start, None)
            }
        };
        self.playhead = t;
        (true, old)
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
                self.player.seek(self.start);
                self.playing = false;
            }
            Grab::End => {
                self.drag = Some((Grab::End, t - self.end));
                self.pause();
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

    /// The mouse button went up. Skipping somewhere plays from there.
    pub fn release(&mut self) {
        if let Some((Grab::Playhead, _)) = self.drag.take() {
            self.play_on();
        }
        self.volume_drag = None;
    }

    // ------------------------------------------------------------- sounds

    pub fn on_peaks(&mut self, track: usize, peaks: Arc<Vec<f32>>) {
        if let Some(i) = self.levels.lanes.iter().position(|l| l.track == track) {
            self.waves[i].set(peaks);
        }
    }

    fn levels_changed(&mut self) {
        if let Some(sound) = &self.player.sound {
            sound.set_gains(self.levels.heard());
        }
        self.changed();
    }

    /// The slider of lane `i` was pressed or dragged to `x` px from its left
    /// end. Turns the sound on.
    pub fn set_volume(&mut self, i: usize, x: f32, width: f32) {
        let Some(lane) = self.levels.lanes.get_mut(i) else { return };
        if width > 0.0 {
            lane.percent = volume_at(x / width);
            lane.on = true;
            self.levels_changed();
        }
    }

    pub fn reset_volume(&mut self, i: usize) {
        self.set_volume(i, 100.0, MAX_PERCENT as f32);
    }

    pub fn toggle_sound(&mut self, i: usize) {
        let Some(lane) = self.levels.lanes.get_mut(i) else { return };
        lane.on = !lane.on;
        // At 0% it would still be silent.
        if lane.on && lane.percent == 0 {
            lane.percent = 100;
        }
        self.levels_changed();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slider_goes_to_150_and_stops_at_100() {
        let at: Vec<u32> = [-0.2, 0.0, 0.5, 0.65, 0.666, 0.68, 0.7, 1.0, 1.3].map(volume_at).into();
        assert_eq!(at, [0, 0, 75, 100, 100, 100, 105, 150, 150]);
    }

    fn open() -> Editor {
        backend::use_demo();
        let (tx, _rx) = Tx::channel();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut clip = backend::scan(std::path::Path::new("/nowhere")).pop().unwrap_or_else(|| crate::library::tests::clip("x"));
        clip.path = path.clone();
        let mut e = Editor::open(&tx, 1, clip, false);
        e.on_probe(backend::probe(&path).unwrap());
        e
    }

    #[test]
    fn a_change_of_sound_changes_the_size() {
        let mut e = open();
        assert_eq!(e.levels.lanes.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Game", "Voice chat", "Microphone"]);
        assert_eq!((e.waves.len(), e.sliders.len()), (3, 3));
        let before = e.asked.clone().unwrap();
        assert_eq!(before.sounds, vec![Action::Copy; 4]);
        // An estimate for something else isn't used.
        e.exact = Some((Plan { end: 1.0, ..before.clone() }, 7));
        assert_ne!(e.est_size(), 7);
        e.exact = Some((before.clone(), 7));
        assert_eq!(e.est_size(), 7);
        e.set_volume(0, 40.0, 100.0);
        assert_eq!((e.levels.lanes[0].percent, e.levels.lanes[0].on), (60, true));
        let now = e.asked.clone().unwrap();
        let mix = || Action::Mix(vec![]);
        assert_eq!(now.sounds, [mix(), Action::Copy, Action::Copy, mix()]);
        // Dragging on doesn't ask again: the size is the same.
        e.exact = Some((now, 8));
        e.set_volume(0, 30.0, 100.0);
        assert_eq!(e.est_size(), 8);
        // Off, on, and back to how it was recorded.
        e.toggle_sound(0);
        assert_eq!(e.asked.as_ref().unwrap().sounds[3], Action::Drop);
        e.toggle_sound(0);
        e.reset_volume(0);
        assert_eq!(e.asked, Some(before));
        // Turned down to nothing, then on again: audible.
        e.set_volume(1, 0.0, 100.0);
        e.toggle_sound(1);
        e.toggle_sound(1);
        assert_eq!(e.levels.lanes[1].percent, 100);
    }

    #[test]
    fn a_drag_ends() {
        let mut e = open();
        e.volume_drag = Some(1);
        e.release();
        assert!(e.volume_drag.is_none() && e.drag.is_none());
    }
}
