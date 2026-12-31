//! Several clips or screenshots picked at once with Shift or Ctrl, and
//! deleting them. One that's picked alone is `selected`, as ever.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gpui::{Context, Modifiers};
use pirouette_core::clips::ClipInfo;
use pirouette_core::recycled::Deleted;

use crate::app::{PirouetteApp, Tab};
use crate::backend;
use crate::bin;
use crate::fmt;
use crate::jobs;
use crate::msg::Msg;

/// All of them are on the page, so nothing that's out of view by a filter or
/// the search gets deleted.
#[derive(Default)]
pub struct Group {
    /// Empty, or two and more. The selected one is always among them.
    paths: HashSet<PathBuf>,
    /// Where Shift reaches from.
    from: Option<PathBuf>,
}

/// "Couldn't delete it", or 2 of 12 of them.
pub fn failed(what: &str, n: usize, errors: &[String]) -> Option<String> {
    let first = errors.first()?;
    Some(if n == 1 { format!("Couldn't {what} it: {first}") } else { format!("Couldn't {what} {} of {n}: {first}", errors.len()) })
}

impl PirouetteApp {
    /// What the page shows: clips or screenshots.
    fn listed(&self) -> Box<dyn Iterator<Item = &ClipInfo> + '_> {
        match self.side {
            Tab::Shots => Box::new(self.shots.shown()),
            _ => Box::new(self.visible.iter().map(|&i| &self.clips[i])),
        }
    }

    fn place_of(&self, path: &Path) -> Option<usize> {
        self.listed().position(|c| c.path == path)
    }

    /// The selected one, if it's on the page.
    fn focused(&self) -> Option<PathBuf> {
        let selected = if self.side == Tab::Shots { &self.shots.selected } else { &self.selected };
        selected.clone().filter(|p| self.place_of(p).is_some())
    }

    fn focus_on(&mut self, path: Option<PathBuf>) {
        match self.side {
            Tab::Shots => self.shots.selected = path,
            _ => self.selected = path,
        }
    }

    /// How many are picked, if it's more than one.
    pub fn grouped(&self) -> usize {
        self.group.paths.len()
    }

    pub fn is_grouped(&self, path: &Path) -> bool {
        self.group.paths.contains(path)
    }

    /// "5 clips".
    pub fn group_count(&self) -> String {
        let n = self.grouped();
        if self.side == Tab::Shots { fmt::shots(n) } else { fmt::clips(n) }
    }

    /// Back to the selected one alone.
    pub fn ungroup(&mut self) {
        self.group = Group::default();
    }

    /// Only this one: the clip, or the screenshot on their page.
    pub fn select(&mut self, path: PathBuf) {
        self.unpick_deleted();
        self.ungroup();
        self.focus_on(Some(path));
    }

    /// A click on a card. Shift takes all up to it, Ctrl adds it or takes it
    /// out again, as in Explorer.
    pub fn click_card(&mut self, path: &Path, keys: Modifiers) {
        if keys.shift {
            self.reach(path, keys.secondary());
        } else if keys.secondary() {
            self.toggle(path);
        } else {
            self.select(path.to_path_buf());
        }
    }

    /// Everything from the one picked before up to this one, and with `add`
    /// also what's picked already.
    pub fn reach(&mut self, to: &Path, add: bool) {
        let Some(end) = self.place_of(to) else { return };
        let from = self.group.from.clone().filter(|p| self.place_of(p).is_some()).or_else(|| self.focused());
        let from = from.unwrap_or_else(|| to.to_path_buf());
        let start = self.place_of(&from).unwrap_or(end);
        let (first, last) = (start.min(end), start.max(end));
        let mut paths: HashSet<PathBuf> = self.listed().skip(first).take(last - first + 1).map(|c| c.path.clone()).collect();
        if add {
            paths.extend(self.all_picked());
        }
        self.regroup(paths, to.to_path_buf(), from);
    }

    fn toggle(&mut self, path: &Path) {
        let mut paths = self.all_picked();
        let mut focus = path.to_path_buf();
        if paths.remove(path) {
            let left = self.focused().filter(|p| p != path);
            let first = || self.listed().find(|c| paths.contains(&c.path)).map(|c| c.path.clone());
            let Some(next) = left.or_else(first) else {
                // It was the only one.
                self.ungroup();
                return self.focus_on(None);
            };
            focus = next;
        } else {
            paths.insert(focus.clone());
        }
        self.regroup(paths, focus, path.to_path_buf());
    }

    fn all_picked(&self) -> HashSet<PathBuf> {
        if self.grouped() > 0 { self.group.paths.clone() } else { self.focused().into_iter().collect() }
    }

    fn regroup(&mut self, paths: HashSet<PathBuf>, focus: PathBuf, from: PathBuf) {
        self.unpick_deleted();
        self.focus_on(Some(focus));
        self.group = Group { paths: if paths.len() > 1 { paths } else { HashSet::new() }, from: Some(from) };
    }

    /// The page shows others now: those that are gone from it aren't picked
    /// any more.
    pub fn trim_group(&mut self) {
        if self.grouped() == 0 {
            return;
        }
        let mut paths = std::mem::take(&mut self.group.paths);
        let listed: HashSet<&Path> = self.listed().map(|c| c.path.as_path()).collect();
        paths.retain(|p| listed.contains(p.as_path()));
        let focus = self.focused().filter(|p| paths.contains(p));
        let focus = focus.or_else(|| self.listed().find(|c| paths.contains(&c.path)).map(|c| c.path.clone()));
        if let Some(focus) = focus {
            self.focus_on(Some(focus));
        }
        if paths.len() > 1 {
            self.group.paths = paths;
        } else {
            self.ungroup();
        }
    }

    // ------------------------------------------------------------ deleting

    pub fn delete_group(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.focused().filter(|p| self.is_grouped(p)) {
            self.delete(path, cx);
        }
    }

    /// This one, or the whole group if it's one of them. It takes no question:
    /// Ctrl+Z or the drawer brings them back.
    pub fn delete(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let mut paths = if self.is_grouped(&path) {
            self.group.paths.iter().cloned().collect()
        } else {
            self.select(path.clone());
            vec![path]
        };
        let all = paths.len();
        paths.retain(|p| !self.jobs.contains_key(p));
        match all - paths.len() {
            0 => {}
            1 if all == 1 => self.say("This clip is being compressed", true, cx),
            1 => self.say("One is being compressed, so it stays", true, cx),
            n => self.say(format!("{n} are being compressed, so they stay"), true, cx),
        }
        if paths.is_empty() {
            return;
        }
        let gone: HashSet<&PathBuf> = paths.iter().collect();
        let first = self.listed().position(|c| gone.contains(&c.path));
        // The cards go away now; the scan confirms.
        let list = if self.side == Tab::Shots { &mut self.shots.found } else { &mut self.clips };
        list.retain(|c| !gone.contains(&c.path));
        self.games = backend::games(&self.clips);
        self.shots.games = backend::games(&self.shots.found);
        for p in &paths {
            self.drop_thumb(p, cx);
        }
        self.trash(paths);
        self.ungroup();
        self.refilter();
        let last = self.listed().count().saturating_sub(1);
        let next = first.and_then(|i| self.listed().nth(i.min(last))).map(|c| c.path.clone());
        self.focus_on(next);
        cx.notify();
    }

    /// Move files to the Recycle Bin, and then see what's left.
    fn trash(&mut self, paths: Vec<PathBuf>) {
        let folders = self.folders();
        let ver = self.bin.change();
        let shots = self.side == Tab::Shots;
        self.deleting.push(paths.iter().cloned().collect());
        // Not older ones that had the same names.
        let since = SystemTime::now() - Duration::from_secs(5);
        jobs::spawn(&self.tx, "delete", move |tx| {
            let errors: Vec<String> = paths.iter().filter_map(|p| backend::trash(p).err()).collect();
            // Windows skips the Recycle Bin for some files, like very big ones
            // or those on a network drive, so only what's there can come back.
            let mut undo = bin::look(tx, ver, &folders);
            let gone: HashSet<PathBuf> = paths.into_iter().collect();
            undo.retain(|d| d.at >= since && gone.contains(&d.original));
            let _ = tx.send(Msg::Trashed { paths: gone, undo, errors });
            let _ = tx.send(match shots {
                true => Msg::Shots { shots: backend::scan_shots(&folders.shots), folder: folders.shots },
                false => Msg::Scanned { clips: backend::scan(&folders.clips), folder: folders.clips },
            });
        });
    }

    /// Still on its way to the Recycle Bin, so a scan may find it but it isn't
    /// shown.
    pub fn is_going(&self, clip: &ClipInfo) -> bool {
        self.deleting.iter().any(|paths| paths.contains(&clip.path))
    }

    /// They're in the Recycle Bin. That says nothing: the cards are gone, and
    /// the line at the bottom counts them.
    pub fn on_trashed(&mut self, paths: HashSet<PathBuf>, undo: Vec<Deleted>, errors: Vec<String>, cx: &mut Context<Self>) {
        self.deleting.retain(|p| *p != paths);
        let n = paths.len();
        let lost = n.saturating_sub(errors.len() + undo.len());
        if !undo.is_empty() {
            self.bin.undo.push(undo);
        }
        if let Some(text) = failed("delete", n, &errors) {
            self.say(text, true, cx);
        } else if lost > 0 {
            let what = if n == 1 { "This one".into() } else { format!("{lost} of {n}") };
            self.say(format!("{what} didn't go to the Recycle Bin and can't be brought back"), false, cx);
        }
        if self.deleting.is_empty() && std::mem::take(&mut self.undo_soon) {
            self.undo_delete(cx);
        }
    }

    /// Bring back what was deleted last, and the time after that what was
    /// deleted before.
    pub fn undo_delete(&mut self, cx: &mut Context<Self>) {
        if !self.deleting.is_empty() {
            // As soon as it's there.
            self.undo_soon = true;
        } else if let Some(list) = self.bin.undo.pop() {
            self.restore(list, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_went_wrong() {
        let error = || "it's open".to_string();
        assert_eq!(failed("delete", 3, &[]), None);
        assert_eq!(failed("delete", 1, &[error()]).unwrap(), "Couldn't delete it: it's open");
        assert_eq!(failed("restore", 12, &[error(), error()]).unwrap(), "Couldn't restore 2 of 12: it's open");
    }
}
