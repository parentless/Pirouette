//! The screenshots: finding them, and what can be done with them.
//! `view_shots` draws the page.
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use gpui::{Context, ListAlignment, ListState, px};
use pirouette_core::clips::ClipInfo;
use pirouette_core::shots::{Kind, kind};

use crate::app::{PirouetteApp, Tab};
use crate::backend;
use crate::jobs;
use crate::library::{self, Cell};
use crate::msg::Msg;
use crate::platform;

/// The filter over the pictures.
pub const KINDS: [(Option<Kind>, &str); 4] =
    [(None, "All"), (Some(Kind::Screen), "Full screen"), (Some(Kind::Window), "Window"), (Some(Kind::Area), "Area")];

pub struct Page {
    /// Newest first.
    pub found: Vec<ClipInfo>,
    /// Those the filter and the search leave.
    pub visible: Vec<usize>,
    /// Those, and deleted ones that are still shown.
    pub cells: Vec<Cell>,
    /// What they're of, for the sidebar, and which one is picked there.
    pub games: Vec<(String, usize)>,
    pub game: String,
    /// `None` is all of them.
    pub kind: Option<Kind>,
    pub selected: Option<PathBuf>,
    pub list: ListState,
    /// As `list_shape` of the clips.
    pub shape: Option<(usize, usize, u32)>,
    /// Which one to scroll to.
    pub reveal: Option<usize>,
    /// Select this one as soon as it's listed.
    pub pending: Option<PathBuf>,
    pub loaded: bool,
    scanning: bool,
    /// The folder's time at the last scan.
    modified: Option<SystemTime>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            found: Vec::new(),
            visible: Vec::new(),
            cells: Vec::new(),
            games: Vec::new(),
            game: library::ALL.into(),
            kind: None,
            selected: None,
            list: ListState::new(0, ListAlignment::Top, px(300.)),
            shape: None,
            reveal: None,
            pending: None,
            loaded: false,
            scanning: false,
            modified: None,
        }
    }
}

impl Page {
    pub fn shown(&self) -> impl Iterator<Item = &ClipInfo> {
        self.visible.iter().map(|&i| &self.found[i])
    }

    /// Whether the filter leaves a screenshot of this kind.
    pub fn is_kind(&self, shot: &ClipInfo) -> bool {
        self.kind.is_none_or(|k| k == kind(&shot.file_name))
    }

    pub fn focused_pos(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.shown().position(|s| &s.path == sel)
    }

    fn shown_path(&self, pos: usize) -> Option<PathBuf> {
        self.visible.get(pos).map(|&i| self.found[i].path.clone())
    }
}

impl PirouetteApp {
    /// The switch at the top of the sidebar: the clips (`Tab::Clips`) or the
    /// screenshots (`Tab::Shots`). It stays with the game that's picked, if
    /// there's any of it on the other side.
    pub fn show_side(&mut self, side: Tab, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.busy.is_some()) {
            return; // saving
        }
        let elsewhere = self.tab != side || self.editor.is_some();
        if self.editor.is_some() {
            self.close_editor(cx);
        }
        self.close_menu(false, cx);
        self.close_tray(cx);
        self.go_hover.clear();
        if self.side != side {
            let (games, from, to) = match side {
                Tab::Shots => (&self.shots.games, &self.filter, &mut self.shots.game),
                _ => (&self.games, &self.shots.game, &mut self.filter),
            };
            let same = games.iter().find(|(g, _)| g.eq_ignore_ascii_case(from));
            *to = same.map_or(library::ALL.into(), |(g, _)| g.clone());
            self.side = side;
            self.refilter();
        }
        if elsewhere {
            self.tab = side;
            self.unpick_deleted();
            (self.shots.shape, self.list_shape) = (None, None);
            self.entrance.epoch += 1;
            self.entrance.epoch_at = Some(Instant::now());
        }
        if side == Tab::Shots {
            self.scan_shots();
        }
        cx.notify();
    }

    pub fn shots_are_stale(&self) -> bool {
        backend::modified(&self.config.shot_folder) != self.shots.modified
    }

    pub fn scan_shots(&mut self) {
        if self.shots.scanning {
            return;
        }
        self.shots.scanning = true;
        self.shots.modified = backend::modified(&self.config.shot_folder);
        jobs::refresh_shots(&self.tx, self.config.shot_folder.clone());
    }

    /// Something was just put there, which a scan that's running may miss.
    pub fn scan_shots_again(&mut self) {
        self.shots.scanning = false;
        self.scan_shots();
    }

    /// Returns false when nothing on screen changed.
    pub fn on_shots(&mut self, folder: PathBuf, found: Vec<ClipInfo>, cx: &mut Context<Self>) -> bool {
        self.shots.scanning = false;
        if folder != self.config.shot_folder {
            return false;
        }
        let page = &mut self.shots;
        let same = |a: &ClipInfo, b: &ClipInfo| a.path == b.path && a.size == b.size && a.modified == b.modified;
        let mut changed = !page.loaded;
        if page.found.len() != found.len() || !page.found.iter().zip(&found).all(|(a, b)| same(a, b)) {
            if page.loaded {
                let new = found.iter().filter(|s| !page.found.iter().any(|o| o.path == s.path));
                self.fresh.extend(new.map(|s| (s.path.clone(), Instant::now())));
            }
            page.found = found;
            page.games = backend::games(&page.found);
            if !page.games.iter().any(|(g, _)| g.eq_ignore_ascii_case(&page.game)) {
                page.game = library::ALL.into();
            }
            if page.selected.as_ref().is_some_and(|p| !page.found.iter().any(|s| &s.path == p)) {
                page.selected = None;
            }
            self.filter_shots();
            self.drop_stale_thumbs(cx);
            changed = true;
        }
        self.shots.loaded = true;
        if let Some(path) = self.shots.pending.take_if(|p| self.shots.found.iter().any(|s| &s.path == p)) {
            self.shots.selected = Some(path);
            if !self.bin.open {
                self.unpick_deleted();
            }
            self.shots.reveal = self.picked_cell(Tab::Shots);
            changed = true;
        }
        changed
    }

    pub fn filter_shots(&mut self) {
        let (page, query) = (&mut self.shots, &self.query);
        let found = library::visible(&page.found, &page.game, query);
        page.visible = found.into_iter().filter(|&i| page.is_kind(&page.found[i])).collect();
        self.weave();
    }

    pub fn set_shot_kind(&mut self, kind: Option<Kind>, cx: &mut Context<Self>) {
        if self.shots.kind == kind {
            return;
        }
        self.shots.kind = kind;
        self.shots.shape = None;
        self.unpick_deleted();
        self.filter_shots();
        self.entrance.epoch += 1;
        self.entrance.epoch_at = Some(Instant::now());
        cx.notify();
    }

    pub fn move_in_shots(&mut self, dx: i32, dy: i32, cx: &mut Context<Self>) {
        let cells = self.shots.cells.len();
        if let Some(pos) = library::move_focus(self.picked_cell(Tab::Shots), cells, self.cols, dx, dy) {
            self.shots.reveal = Some(pos);
            self.pick_cell(Tab::Shots, pos);
            cx.notify();
        }
    }

    pub fn open_shot(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Err(e) = platform::open_default(path) {
            self.say(format!("Couldn't open the screenshot: {e}"), true, cx);
        }
    }

    pub fn copy_shot(&mut self, path: &Path) {
        let path = path.to_path_buf();
        jobs::spawn(&self.tx, "copy", move |tx| match backend::copy_picture(&path) {
            Ok(()) => jobs::toast(tx, "Picture copied to clipboard", false),
            Err(e) => jobs::toast(tx, format!("Couldn't copy it: {e}"), true),
        });
    }

    pub fn delete_shot(&mut self, path: &Path, cx: &mut Context<Self>) {
        let pos = self.shots.focused_pos();
        let folder = self.config.shot_folder.clone();
        self.trash(path, move |tx| {
            let shots = backend::scan_shots(&folder);
            let _ = tx.send(Msg::Shots { folder, shots });
        });
        // The card goes away now; the scan confirms.
        self.shots.found.retain(|s| s.path != path);
        self.shots.games = backend::games(&self.shots.found);
        self.drop_thumb(path, cx);
        self.filter_shots();
        let last = self.shots.visible.len().saturating_sub(1);
        self.shots.selected = pos.and_then(|i| self.shots.shown_path(i.min(last)));
        cx.notify();
    }
}
