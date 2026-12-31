//! What was deleted: clips and screenshots in the Recycle Bin, and putting
//! them back or deleting it for good. They're in a drawer under the clips or
//! the screenshots, which `view_deleted` draws.
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{Context, ScrollStrategy, UniformListScrollHandle};
use pirouette_core::recycled::Deleted;
use pirouette_core::shots::is_picture;

use crate::anim::Tween;
use crate::app::{PirouetteApp, Tab};
use crate::backend::{self, Bin, Folders};
use crate::fmt;
use crate::group::failed;
use crate::jobs;
use crate::library;
use crate::msg::Msg;

/// Deleting for good can't be undone, so it takes a second click.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Ask {
    One(PathBuf),
    /// Everything in the drawer.
    All,
}

/// The drawer in someone's hand.
pub struct Pull {
    /// Where the pointer took it, and how far up it was.
    from: (f32, f32),
    /// Where the pointer was last, and how fast it went up, in pixels a second.
    last: (f32, Instant),
    speed: f32,
    /// It really moved, so this isn't a click.
    pub moved: bool,
}

/// Let go of faster than this, it carries on that way.
const FLICK: f32 = 400.0;

pub struct Page {
    /// Newest deletion first.
    pub found: Bin,
    /// Those in the drawer: what was deleted from the page it belongs to.
    pub visible: Vec<usize>,
    pub selected: Option<PathBuf>,
    pub ask: Option<Ask>,
    /// What was deleted since the window opened, together what went together,
    /// for Ctrl+Z.
    pub undo: Vec<Vec<Deleted>>,
    /// The drawer, and how far it's up, 0 to 1.
    pub open: bool,
    pub slide: Tween,
    pub pull: Option<Pull>,
    pub scroll: UniformListScrollHandle,
    /// Goes up with everything done to the clips: an older look at the
    /// Recycle Bin doesn't know about that yet, and isn't used.
    ver: u64,
    looking: bool,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            found: Bin::default(),
            visible: Vec::new(),
            selected: None,
            ask: None,
            undo: Vec::new(),
            open: false,
            slide: Tween::sheet(0.0),
            pull: None,
            scroll: UniformListScrollHandle::new(),
            ver: 0,
            looking: false,
        }
    }
}

impl Page {
    pub fn clips(&self) -> &[Deleted] {
        &self.found.clips
    }

    /// The listed clips.
    pub fn shown(&self) -> impl Iterator<Item = &Deleted> {
        self.visible.iter().map(|&i| &self.found.clips[i])
    }

    /// Which clip is at `pos` in the drawer.
    pub fn shown_path(&self, pos: usize) -> Option<PathBuf> {
        self.visible.get(pos).map(|&i| self.found.clips[i].clip.path.clone())
    }

    /// Something was put there or taken away since the last look.
    pub fn is_stale(&self) -> bool {
        self.found.places.iter().any(|(dir, modified)| backend::modified(dir) != *modified)
    }

    pub fn focused_pos(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.shown().position(|d| &d.clip.path == sel)
    }

    /// The version for the next thing done to the clips.
    pub fn change(&mut self) -> u64 {
        self.ver += 1;
        self.looking = true;
        self.ver
    }
}

/// Look into the Recycle Bin, on a background thread.
pub fn look(tx: &jobs::Tx, ver: u64, folders: &Folders) -> Vec<Deleted> {
    let bin = backend::deleted(folders);
    let clips = bin.clips.clone();
    let _ = tx.send(Msg::Bin { ver, bin });
    clips
}

/// "12 clips and 3 screenshots".
pub fn count<'a>(list: impl Iterator<Item = &'a Deleted>) -> String {
    let (shots, all) = list.fold((0, 0), |(shots, all), d| (shots + d.is_shot() as usize, all + 1));
    fmt::both(all - shots, shots)
}

/// What to say about files that are gone for good; `what` counts them.
fn erased_text(n: usize, what: &str, freed: u64, errors: &[io::Error]) -> (String, bool) {
    let what = if n == 1 { "Deleted for good".to_string() } else { format!("Deleted {what} for good") };
    match errors.first() {
        Some(e) if n == 1 => (format!("Couldn't delete it: {e}"), true),
        Some(e) => (format!("Couldn't delete {} of {n}: {e}", errors.len()), true),
        None if freed > 0 => (format!("{what} · {} freed", fmt::total(freed)), false),
        None => (what, false),
    }
}

impl PirouetteApp {
    /// Slide the drawer up over the clips or screenshots it's about.
    pub fn open_drawer(&mut self, cx: &mut Context<Self>) {
        self.close_menu(false, cx);
        self.unpick_deleted();
        self.ungroup();
        self.scroll_drawer(0);
        self.bin.open = true;
        self.bin.slide.retarget(Instant::now(), 1.0, Duration::from_millis(340));
        self.look_in_bin();
        cx.notify();
    }

    pub fn close_drawer(&mut self, cx: &mut Context<Self>) {
        self.bin.pull = None;
        if self.bin.open {
            self.unpick_deleted();
            self.bin.open = false;
            self.bin.slide.retarget(Instant::now(), 0.0, Duration::from_millis(240));
            cx.notify();
        }
    }

    pub fn toggle_drawer(&mut self, cx: &mut Context<Self>) {
        if self.bin.open { self.close_drawer(cx) } else { self.open_drawer(cx) }
    }

    /// Nothing left in it to look at.
    fn close_empty_drawer(&mut self, cx: &mut Context<Self>) {
        if self.bin.visible.is_empty() && self.query.is_empty() {
            self.close_drawer(cx);
        }
    }

    fn scroll_drawer(&self, pos: usize) {
        self.bin.scroll.scroll_to_item(pos / self.cols.max(1), ScrollStrategy::Top);
    }

    /// The pointer took hold of the drawer, at `y`.
    pub fn hold_drawer(&mut self, y: f32) {
        let now = Instant::now();
        self.bin.pull = Some(Pull { from: (y, self.bin.slide.value(now)), last: (y, now), speed: 0.0, moved: false });
    }

    /// It's where the pointer is, `travel` being all the way up.
    pub fn pull_drawer(&mut self, y: f32, travel: f32, cx: &mut Context<Self>) {
        let Some(pull) = self.bin.pull.as_mut() else { return };
        pull.moved |= (y - pull.from.0).abs() > 4.0;
        if !pull.moved {
            return;
        }
        let now = Instant::now();
        let secs = now.duration_since(pull.last.1).as_secs_f32();
        if secs > 0.0 {
            pull.speed = (pull.last.0 - y) / secs;
            pull.last = (y, now);
        }
        // A little further than it goes, against some resistance.
        let up = (pull.from.1 + (pull.from.0 - y) / travel.max(1.0)).max(0.0);
        self.bin.slide = Tween::sheet(if up > 1.0 { 1.0 + (up - 1.0) * 0.15 } else { up });
        cx.notify();
    }

    /// Let go of it: it goes on to the nearest end, or where it was thrown. A
    /// click opens or closes it.
    pub fn drop_drawer(&mut self, cx: &mut Context<Self>) {
        let Some(pull) = self.bin.pull.take() else { return };
        // Held still for a moment first, it isn't thrown.
        let speed = if pull.last.1.elapsed() < Duration::from_millis(100) { pull.speed } else { 0.0 };
        let open = match pull.moved {
            false => !self.bin.open,
            true if speed.abs() > FLICK => speed > 0.0,
            true => self.bin.slide.value(Instant::now()) > 0.5,
        };
        if open != self.bin.open {
            self.toggle_drawer(cx);
        } else {
            let to = if open { 1.0 } else { 0.0 };
            self.bin.slide.retarget(Instant::now(), to, Duration::from_millis(240));
            cx.notify();
        }
    }

    pub fn unpick_deleted(&mut self) {
        (self.bin.selected, self.bin.ask) = (None, None);
    }

    /// Fill the drawer with what was deleted of the clips or the screenshots,
    /// whichever are on screen: of this game or kind, if there's one picked,
    /// and what the search finds. After every change to one of the lists.
    pub fn fill_drawer(&mut self) {
        let (page, shots) = (&self.shots, self.side == Tab::Shots);
        let here = |d: &Deleted| {
            let game = if shots { &page.game } else { &self.filter };
            d.is_shot() == shots
                && library::is_in(&d.clip, game)
                && (!shots || page.is_kind(&d.clip))
                && library::matches(&d.clip, &self.query)
        };
        self.bin.visible = self.bin.clips().iter().enumerate().filter(|(_, d)| here(d)).map(|(i, _)| i).collect();
    }

    /// The one that's picked in the drawer.
    pub fn picked_deleted(&self) -> Option<PathBuf> {
        self.bin.selected.clone().filter(|_| self.bin.focused_pos().is_some())
    }

    pub fn folders(&self) -> Folders {
        Folders { clips: self.config.save_folder.clone(), shots: self.config.shot_folder.clone() }
    }

    pub fn look_in_bin(&mut self) {
        if self.bin.looking {
            return;
        }
        self.bin.looking = true;
        let (ver, folders) = (self.bin.ver, self.folders());
        jobs::spawn(&self.tx, "bin", move |tx| {
            look(tx, ver, &folders);
        });
    }

    /// One of the folders is another one now.
    pub fn look_in_bin_again(&mut self) {
        self.bin.change();
        self.bin.looking = false;
        self.look_in_bin();
    }

    /// Returns false when nothing on screen changed.
    pub fn on_bin(&mut self, ver: u64, bin: Bin, cx: &mut Context<Self>) -> bool {
        if ver != self.bin.ver {
            return false;
        }
        self.bin.looking = false;
        let same = |a: &Deleted, b: &Deleted| a.clip.path == b.clip.path && a.at == b.at && a.original == b.original;
        let old = std::mem::replace(&mut self.bin.found, bin);
        if old.clips.len() == self.bin.clips().len() && old.clips.iter().zip(self.bin.clips()).all(|(a, b)| same(a, b)) {
            return false;
        }
        self.bin_changed();
        self.close_empty_drawer(cx);
        self.drop_stale_thumbs(cx);
        true
    }

    fn bin_changed(&mut self) {
        self.fill_drawer();
        let is_there = |p: &PathBuf| self.bin.shown().any(|d| &d.clip.path == p);
        let gone = self.bin.selected.as_ref().is_some_and(|p| !is_there(p));
        // "All" was asked about other clips than these.
        let other = self.bin.ask.as_ref().is_some_and(|a| match a {
            Ask::One(p) => !is_there(p),
            Ask::All => true,
        });
        if gone {
            self.bin.selected = None;
        }
        if other {
            self.bin.ask = None;
        }
    }

    /// Take clips off the screen right away. Another look follows and has the
    /// last word. Returns them, and the number of that look.
    fn take_from_bin(&mut self, which: impl Fn(&Deleted) -> bool) -> (Vec<Deleted>, u64) {
        let pos = self.bin.focused_pos();
        let (gone, kept) = std::mem::take(&mut self.bin.found.clips).into_iter().partition(|d| which(d));
        self.bin.found.clips = kept;
        // There's nothing about them to undo any more.
        self.bin.undo.iter_mut().for_each(|list| list.retain(|d| !which(d)));
        self.bin.undo.retain(|list| !list.is_empty());
        self.bin_changed();
        self.bin.ask = None;
        if self.bin.selected.is_none()
            && let (Some(pos), Some(last)) = (pos, self.bin.visible.len().checked_sub(1))
        {
            self.bin.selected = self.bin.shown_path(pos.min(last));
        }
        (gone, self.bin.change())
    }

    pub fn restore_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let clip = self.bin.clips().iter().find(|d| d.clip.path == path).cloned();
        if let Some(d) = clip {
            self.restore(vec![d], cx);
        }
    }

    pub fn restore(&mut self, list: Vec<Deleted>, cx: &mut Context<Self>) {
        let (_, ver) = self.take_from_bin(|other| list.iter().any(|d| d.clip.path == other.clip.path));
        let folders = self.folders();
        jobs::spawn(&self.tx, "restore", move |tx| {
            let back = list.iter().map(|d| backend::restore(d).map_err(|e| e.to_string()));
            let _ = tx.send(Msg::Restored(back.collect()));
            look(tx, ver, &folders);
        });
        self.close_empty_drawer(cx);
        cx.notify();
    }

    pub fn on_restored(&mut self, results: Vec<Result<PathBuf, String>>, cx: &mut Context<Self>) {
        let n = results.len();
        let (back, errors): (Vec<_>, Vec<_>) = results.into_iter().partition(|r| r.is_ok());
        let errors: Vec<String> = errors.into_iter().filter_map(Result::err).collect();
        let first = back.into_iter().flatten().next();
        let shot = first.as_deref().is_some_and(is_picture);
        let renamed = first.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        if let Some(path) = first {
            if shot {
                self.shots.pending = Some(path);
                self.scan_shots_again();
            } else {
                self.pending_select = Some(path);
                self.scan_clips_again();
            }
        }
        if let Some(text) = failed("restore", n, &errors) {
            self.say(text, true, cx);
        } else if let Some(name) = renamed.filter(|name| n == 1 && name.contains("(restored")) {
            self.say(format!("Restored as “{name}”"), false, cx);
        } else {
            self.say(if shot { "Back in your screenshots" } else { "Back in your clips" }, false, cx);
        }
    }

    /// Ask before deleting for good; `None` takes the question back.
    pub fn ask_erase(&mut self, ask: Option<Ask>, cx: &mut Context<Self>) {
        self.bin.ask = ask;
        cx.notify();
    }

    /// The answer was yes.
    pub fn erase_asked(&mut self, cx: &mut Context<Self>) {
        let which: Vec<PathBuf> = match self.bin.ask.take() {
            None => return,
            Some(Ask::One(path)) => vec![path],
            Some(Ask::All) => self.bin.shown().map(|d| d.clip.path.clone()).collect(),
        };
        let (gone, ver) = self.take_from_bin(|d| which.contains(&d.clip.path));
        let folders = self.folders();
        jobs::spawn(&self.tx, "erase", move |tx| {
            let (freed, errors) = backend::erase(&gone);
            let (text, error) = erased_text(gone.len(), &count(gone.iter()), freed, &errors);
            jobs::toast(tx, text, error);
            look(tx, ver, &folders);
        });
        self.close_empty_drawer(cx);
        cx.notify();
    }

    /// To another one in the drawer.
    pub fn move_in_drawer(&mut self, dx: i32, dy: i32, cx: &mut Context<Self>) {
        if let Some(pos) = library::move_focus(self.bin.focused_pos(), self.bin.visible.len(), self.cols, dx, dy) {
            self.bin.ask = None;
            self.scroll_drawer(pos);
            self.bin.selected = self.bin.shown_path(pos);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pirouette_core::discord::MB;

    #[test]
    fn says_what_was_deleted() {
        let error = || io::Error::other("it's open");
        assert_eq!(erased_text(1, "1 clip", 118 * MB, &[]), ("Deleted for good · 118 MB freed".into(), false));
        assert_eq!(erased_text(12, "12 clips", 2048 * MB, &[]), ("Deleted 12 clips for good · 2.0 GB freed".into(), false));
        assert_eq!(erased_text(1, "1 clip", 0, &[error()]), ("Couldn't delete it: it's open".into(), true));
        assert_eq!(erased_text(12, "12 clips", MB, &[error(), error()]), ("Couldn't delete 2 of 12: it's open".into(), true));
    }
}
