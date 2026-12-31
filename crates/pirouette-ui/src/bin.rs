//! What was deleted: clips and screenshots in the Recycle Bin, and putting
//! them back or deleting it for good. They're in the tray that the bin next to
//! Settings opens and, if that's wanted, where they were between the others.
//! `view_deleted` draws both.
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{Context, ScrollHandle};
use pirouette_core::recycled::Deleted;
use pirouette_core::shots::is_picture;

use crate::anim::Tween;
use crate::app::{PirouetteApp, Tab};
use crate::backend::{self, Bin, Folders};
use crate::fmt;
use crate::jobs;
use crate::library::{self, Cell};
use crate::msg::Msg;

/// Deleting for good can't be undone, so it takes a second click.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Ask {
    One(PathBuf),
    /// Everything in the tray.
    All,
    /// The ones between the clips or screenshots on screen.
    Here,
}

pub struct Page {
    /// Newest deletion first.
    pub found: Bin,
    /// Those the search finds.
    pub visible: Vec<usize>,
    pub selected: Option<PathBuf>,
    pub ask: Option<Ask>,
    /// The tray, and how far it's up, 0 to 1.
    pub open: bool,
    pub slide: Tween,
    pub scroll: ScrollHandle,
    /// Which one to scroll to in there.
    pub reveal: Option<usize>,
    /// When the ones between the others were turned on.
    pub mixed_at: Option<Instant>,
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
            open: false,
            slide: Tween::at(0.0),
            scroll: ScrollHandle::new(),
            reveal: None,
            mixed_at: None,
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

    /// Which clip is at `pos` in the tray.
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
    /// Slide the tray up over whatever is there, which stays as it is.
    pub fn open_tray(&mut self, cx: &mut Context<Self>) {
        self.close_menu(false, cx);
        if let Some(e) = self.editor.as_mut() {
            e.pause();
        }
        self.unpick_deleted();
        self.bin.scroll.set_offset(Default::default());
        self.bin.open = true;
        self.bin.slide.retarget(Instant::now(), 1.0, Duration::from_millis(260));
        self.look_in_bin();
        cx.notify();
    }

    pub fn close_tray(&mut self, cx: &mut Context<Self>) {
        if self.bin.open {
            self.unpick_deleted();
            self.bin.open = false;
            self.bin.slide.retarget(Instant::now(), 0.0, Duration::from_millis(150));
            cx.notify();
        }
    }

    pub fn toggle_tray(&mut self, cx: &mut Context<Self>) {
        if self.bin.open { self.close_tray(cx) } else { self.open_tray(cx) }
    }

    pub fn unpick_deleted(&mut self) {
        (self.bin.selected, self.bin.ask) = (None, None);
    }

    /// Put the deleted ones back between the others, or leave them out. After
    /// every change to one of the lists.
    pub fn weave(&mut self) {
        let gone = |shots: bool| {
            let page = &self.shots;
            let here = |d: &Deleted| match shots {
                true => library::is_in(&d.clip, &page.game) && page.is_kind(&d.clip),
                false => library::is_in(&d.clip, &self.filter),
            };
            let shown = self.bin.visible.iter().copied().filter(|_| self.config.show_deleted);
            shown.filter(|&i| self.bin.found.clips[i].is_shot() == shots && here(&self.bin.found.clips[i])).collect()
        };
        let cells = library::weave(&self.clips, &self.visible, self.bin.clips(), gone(false));
        self.shots.cells = library::weave(&self.shots.found, &self.shots.visible, self.bin.clips(), gone(true));
        self.cells = cells;
    }

    /// The grid of the clips, or of the screenshots.
    pub fn grid(&self, tab: Tab) -> &[Cell] {
        if tab == Tab::Shots { &self.shots.cells } else { &self.cells }
    }

    /// The deleted ones in it.
    pub fn gone_in(&self, tab: Tab) -> impl Iterator<Item = &Deleted> {
        self.grid(tab).iter().filter_map(|cell| match *cell {
            Cell::Gone(i) => Some(&self.bin.found.clips[i]),
            Cell::Live(_) => None,
        })
    }

    /// Where the picked one is in it, whether it's there or deleted.
    pub fn picked_cell(&self, tab: Tab) -> Option<usize> {
        let (list, live) = match tab {
            Tab::Shots => (&self.shots.found, self.shots.selected.as_ref()),
            _ => (&self.clips, self.selected.as_ref()),
        };
        let gone = self.bin.selected.as_ref().filter(|_| !self.bin.open);
        self.grid(tab).iter().position(|cell| match *cell {
            Cell::Live(i) => live == Some(&list[i].path),
            Cell::Gone(i) => gone == Some(&self.bin.found.clips[i].clip.path),
        })
    }

    /// Pick what's at `pos` in it.
    pub fn pick_cell(&mut self, tab: Tab, pos: usize) {
        self.unpick_deleted();
        let (mut live, mut gone) = (None, None);
        match self.grid(tab).get(pos).copied() {
            Some(Cell::Live(i)) if tab == Tab::Shots => live = Some(self.shots.found[i].path.clone()),
            Some(Cell::Live(i)) => live = Some(self.clips[i].path.clone()),
            Some(Cell::Gone(i)) => gone = Some(self.bin.found.clips[i].clip.path.clone()),
            None => {}
        }
        self.bin.selected = gone;
        match tab {
            Tab::Shots => self.shots.selected = live,
            _ => self.selected = live,
        }
    }

    /// The deleted one that's picked, in the tray or between the others.
    pub fn picked_deleted(&self) -> Option<PathBuf> {
        let there = if self.bin.open {
            self.bin.focused_pos().is_some()
        } else {
            self.gone_in(self.tab).any(|d| Some(&d.clip.path) == self.bin.selected.as_ref())
        };
        self.bin.selected.clone().filter(|_| there)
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
        self.drop_stale_thumbs(cx);
        true
    }

    fn bin_changed(&mut self) {
        self.filter_bin();
        let is_there = |p: &PathBuf| self.bin.shown().any(|d| &d.clip.path == p);
        let gone = self.bin.selected.as_ref().is_some_and(|p| !is_there(p));
        // "All" was asked about other clips than these.
        let other = self.bin.ask.as_ref().is_some_and(|a| match a {
            Ask::One(p) => !is_there(p),
            Ask::All | Ask::Here => true,
        });
        if gone {
            self.bin.selected = None;
        }
        if other {
            self.bin.ask = None;
        }
    }

    pub fn filter_bin(&mut self) {
        let clips = self.bin.clips().iter().enumerate();
        self.bin.visible = clips.filter(|(_, d)| library::matches(&d.clip, &self.query)).map(|(i, _)| i).collect();
        self.weave();
    }

    /// Take clips off the screen right away. Another look follows and has the
    /// last word. Returns them, and the number of that look.
    fn take_from_bin(&mut self, which: impl Fn(&Deleted) -> bool) -> (Vec<Deleted>, u64) {
        let pos = self.bin.focused_pos().filter(|_| self.bin.open);
        let (gone, kept) = std::mem::take(&mut self.bin.found.clips).into_iter().partition(|d| which(d));
        self.bin.found.clips = kept;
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
            self.restore(d, cx);
        }
    }

    fn restore(&mut self, d: Deleted, cx: &mut Context<Self>) {
        let (_, ver) = self.take_from_bin(|other| other.clip.path == d.clip.path);
        let folders = self.folders();
        jobs::spawn(&self.tx, "restore", move |tx| {
            let _ = tx.send(Msg::Restored(backend::restore(&d).map_err(|e| e.to_string())));
            look(tx, ver, &folders);
        });
        cx.notify();
    }

    pub fn on_restored(&mut self, result: Result<PathBuf, String>, cx: &mut Context<Self>) {
        match result {
            Ok(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let renamed = name.contains("(restored");
                let shot = is_picture(&path);
                if shot {
                    self.shots.pending = Some(path);
                    self.scan_shots_again();
                } else {
                    self.pending_select = Some(path);
                    self.scan_clips_again();
                }
                if renamed {
                    self.say(format!("Restored as “{name}”"), false, cx);
                } else {
                    self.say(if shot { "Back in your screenshots" } else { "Back in your clips" }, false, cx);
                }
            }
            Err(e) => self.say(format!("Couldn't restore: {e}"), true, cx),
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
            Some(Ask::Here) => self.gone_in(self.tab).map(|d| d.clip.path.clone()).collect(),
        };
        // Between the others, the next one is picked, whatever it is.
        let next = self.picked_cell(self.tab).filter(|_| self.picked_deleted().is_some_and(|p| which.contains(&p)));
        let (gone, ver) = self.take_from_bin(|d| which.contains(&d.clip.path));
        if let (Some(pos), Some(last)) = (next, self.grid(self.tab).len().checked_sub(1)) {
            self.pick_cell(self.tab, pos.min(last));
        }
        let folders = self.folders();
        jobs::spawn(&self.tx, "erase", move |tx| {
            let (freed, errors) = backend::erase(&gone);
            let (text, error) = erased_text(gone.len(), &count(gone.iter()), freed, &errors);
            jobs::toast(tx, text, error);
            look(tx, ver, &folders);
        });
        cx.notify();
    }

    /// Bring back what was just deleted, while its message is up.
    pub fn undo_delete(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.toast.as_mut().and_then(|t| t.undo.take()) else { return };
        self.toast = None;
        self.restore(*d, cx);
    }

    /// To the next one in the tray, or the one before.
    pub fn move_in_tray(&mut self, dx: i32, cx: &mut Context<Self>) {
        if let Some(pos) = library::move_focus(self.bin.focused_pos(), self.bin.visible.len(), 1, dx, 0) {
            self.bin.ask = None;
            self.bin.reveal = Some(pos);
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
