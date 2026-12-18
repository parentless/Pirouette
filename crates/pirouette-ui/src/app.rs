//! Application state, the message pump and every user action.
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use async_channel::Receiver;
use std::time::{Duration, Instant};

use pirouette_core::clips::ClipInfo;
use pirouette_core::discord;
use pirouette_core::settings::{Config, RecorderStatus};
use gpui::{
    Bounds, Context, FocusHandle, Pixels, Point, RenderImage, Subscription, UniformListScrollHandle,
    Window,
};

use crate::backend;
use crate::editor::Editor;
use crate::jobs::{self, CompressReq, ThumbPool, Tx};
use crate::library;
use crate::msg::{Finished, Msg, SaveKind};
use crate::platform;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Clips,
    Settings,
}

pub enum ThumbState {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

pub struct Thumb {
    pub state: ThumbState,
    pub stamp: (std::time::SystemTime, u64),
}

/// A running compress, shown as a sweep on the card.
pub struct JobUi {
    pub target: f32,
    pub shown: f32,
    pub cancel: Arc<AtomicBool>,
    pub note: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Play,
    Edit,
    Show,
    Compress,
    Copy,
    Delete,
}

pub struct Menu {
    pub path: PathBuf,
    pub pos: Point<Pixels>,
    pub sel: Option<usize>,
    /// False for keyboard-opened menus (no motion on keyboard actions).
    pub animate: bool,
    pub ver: u64,
    pub closing: bool,
}

pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
    pub closing: bool,
}

/// How cards enter, decided per frame from these timestamps.
pub struct Entrance {
    /// First time clips were shown: staggered rise.
    pub first_at: Option<Instant>,
    /// Last filter change: plain quick fade.
    pub epoch: u64,
    pub epoch_at: Option<Instant>,
}

pub struct PirouetteApp {
    pub tx: Tx,
    pub rx: Option<Receiver<Msg>>,
    pub focus: FocusHandle,
    pub tab: Tab,
    pub config: Config,
    pub status: Option<RecorderStatus>,
    pub clips: Vec<ClipInfo>,
    pub loaded: bool,
    pub filter: String,
    pub games: Vec<(String, usize)>,
    pub visible: Vec<usize>,
    pub thumbs: HashMap<PathBuf, Thumb>,
    pub thumb_order: VecDeque<PathBuf>,
    pub pool: Arc<ThumbPool>,
    pub selected: Option<PathBuf>,
    pub pending_select: Option<PathBuf>,
    pub discord_ok: HashSet<PathBuf>,
    pub fresh: HashMap<PathBuf, Instant>,
    pub jobs: HashMap<PathBuf, JobUi>,
    pub menu: Option<Menu>,
    pub toast: Option<Toast>,
    pub editor: Option<Editor>,
    pub list_scroll: UniformListScrollHandle,
    pub entrance: Entrance,
    pub cols: usize,
    pub avail_w: f32,
    pub view_h: f32,
    pub sel_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub toggles: usize,
    pub toggled_at: Option<Instant>,
    /// Which switch was flipped last, so only that one replays its slide.
    pub toggled_id: &'static str,
    counter: u64,
    scanning: bool,
    last_scan: Instant,
    dir_mtime: Option<std::time::SystemTime>,
    last_trace: Instant,
    _subs: Vec<Subscription>,
}

impl PirouetteApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = Tx::channel();
        let config = backend::load_config();
        let pool = ThumbPool::start(tx.clone(), backend::config_dir().join("thumbs"));
        let focus = cx.focus_handle();
        window.focus(&focus);
        let subs = vec![cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.rescan();
                window.focus(&this.focus);
                cx.notify();
            }
        })];
        let mut app = Self {
            tx,
            rx: Some(rx),
            focus,
            tab: Tab::Clips,
            config,
            status: None,
            clips: Vec::new(),
            loaded: false,
            filter: library::ALL.into(),
            games: Vec::new(),
            visible: Vec::new(),
            thumbs: HashMap::new(),
            thumb_order: VecDeque::new(),
            pool,
            selected: None,
            pending_select: None,
            discord_ok: HashSet::new(),
            fresh: HashMap::new(),
            jobs: HashMap::new(),
            menu: None,
            toast: None,
            editor: None,
            list_scroll: UniformListScrollHandle::new(),
            entrance: Entrance { first_at: None, epoch: 0, epoch_at: None },
            cols: 3,
            avail_w: 732.0,
            view_h: 600.0,
            sel_bounds: Rc::new(Cell::new(Bounds::default())),
            toggles: 0,
            toggled_at: None,
            toggled_id: "",
            counter: 0,
            scanning: false,
            last_scan: Instant::now(),
            dir_mtime: None,
            last_trace: Instant::now(),
            _subs: subs,
        };
        app.rescan();
        jobs::refresh_status(&app.tx);
        app.start_pump(cx);
        if backend::is_demo() {
            app.demo_state(cx);
        }
        app
    }

    /// The UI thread sleeps until a background job sends something. While
    /// something animates it ticks every 16 ms; otherwise it does nothing at all.
    fn start_pump(&mut self, cx: &mut Context<Self>) {
        let Some(rx) = self.rx.take() else { return };
        cx.spawn(async move |this, cx| {
            let mut busy = true;
            loop {
                let first = if busy {
                    cx.background_executor().timer(Duration::from_millis(16)).await;
                    None
                } else {
                    match rx.recv().await {
                        Ok(m) => Some(m),
                        Err(_) => break,
                    }
                };
                match this.update(cx, |app, cx| app.tick(&rx, first, cx)) {
                    Ok(b) => busy = b,
                    Err(_) => break,
                }
            }
        })
        .detach();
        // Slow housekeeping: recorder status and new clips. Twice a minute at
        // idle would do, but the status text is shown live, so every 2 s.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if this.update(cx, |app, _| app.housekeeping()).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Demo only: jump straight to a screen so it can be screenshotted
    /// (`PIROUETTE_DEMO_STATE=settings|menu|editor|compress`).
    fn demo_state(&mut self, cx: &mut Context<Self>) {
        let Ok(state) = std::env::var("PIROUETTE_DEMO_STATE") else { return };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            let _ = this.update(cx, |app, cx| {
                let first = app.clips.first().map(|c| c.path.clone());
                match (state.as_str(), first) {
                    ("settings", _) => app.tab = Tab::Settings,
                    ("menu", Some(p)) => app.open_menu(p, gpui::point(gpui::px(260.), gpui::px(330.)), true, cx),
                    ("editor", Some(p)) => app.open_editor(&p, cx),
                    ("play", Some(p)) => {
                        app.open_editor(&p, cx);
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(1500)).await;
                            let _ = this.update(cx, |app, cx| {
                                if let Some(e) = app.editor.as_mut() {
                                    e.toggle_play();
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    ("compress", Some(p)) => app.compress_clip(&p, cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn next_id(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    /// True while something on screen is animating and needs a frame every tick.
    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
            || self.editor.as_ref().is_some_and(|e| e.playing || e.drag.is_some() || e.busy.is_some())
            || self.entrance.first_at.is_some_and(|t| t.elapsed() < Duration::from_millis(900))
    }

    /// Handle messages, advance progress bars. Returns true while animating.
    fn tick(&mut self, rx: &Receiver<Msg>, first: Option<Msg>, cx: &mut Context<Self>) -> bool {
        crate::trace::HEARTBEAT.store(crate::trace::now_ms(), std::sync::atomic::Ordering::Relaxed);
        crate::trace::PLAYING.store(self.editor.as_ref().is_some_and(|e| e.playing), std::sync::atomic::Ordering::Relaxed);
        let mut dirty = false;
        for m in first.into_iter().chain(std::iter::from_fn(|| rx.try_recv().ok())) {
            self.handle(m, cx);
            dirty = true;
        }
        for j in self.jobs.values_mut() {
            let d = j.target - j.shown;
            if d.abs() > 0.001 {
                j.shown += d * 0.3;
                dirty = true;
            }
        }
        let busy = self.busy();
        if dirty || busy {
            cx.notify();
        }
        if std::env::var_os("PIROUETTE_TRACE").is_some() && self.last_trace.elapsed() >= Duration::from_secs(1) {
            self.last_trace = Instant::now();
            let ph = self.editor.as_ref().map(|e| (e.playing, e.playhead));
            eprintln!("trace: busy={busy} editor(playing,playhead)={ph:?}");
        }
        busy
    }

    /// Every 2 s: ask for the recorder's status, and look for new clips only
    /// if the folder changed (a cheap stat) or it has been a while.
    fn housekeeping(&mut self) {
        jobs::refresh_status(&self.tx);
        let changed = std::fs::metadata(&self.config.save_folder).and_then(|m| m.modified()).ok() != self.dir_mtime;
        if changed || self.last_scan.elapsed() > Duration::from_secs(30) {
            self.rescan();
        }
    }

    pub fn rescan(&mut self) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.last_scan = Instant::now();
        self.dir_mtime = std::fs::metadata(&self.config.save_folder).and_then(|m| m.modified()).ok();
        jobs::refresh(&self.tx, self.config.save_folder.clone());
    }

    fn handle(&mut self, m: Msg, cx: &mut Context<Self>) {
        match m {
            Msg::Scanned { folder, clips } => {
                self.scanning = false;
                if folder == self.config.save_folder {
                    self.apply_scan(clips, cx);
                }
            }
            Msg::Status(s) => self.status = s,
            Msg::Thumb { path, img } => {
                if let Some(t) = self.thumbs.get_mut(&path) {
                    t.state = match img {
                        Some(i) => {
                            self.thumb_order.push_back(path.clone());
                            ThumbState::Ready(i)
                        }
                        None => ThumbState::Failed,
                    };
                    self.evict_thumbs(cx);
                }
            }
            Msg::Toast { text, error } => self.say(text, error, cx),
            Msg::Progress { key, p, note } => {
                if let Some(j) = self.jobs.get_mut(&key) {
                    j.target = j.target.max(p);
                    j.note = note;
                }
            }
            Msg::CompressDone { key, result } => self.compress_done(key, result, cx),
            Msg::EditorProbe { ver, result } => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    match result {
                        Ok(p) => e.on_probe(p),
                        Err(err) => {
                            let t = format!("Can't read this clip: {err}");
                            self.say(t, true, cx);
                        }
                    }
                }
            }
            Msg::EditorFrame { ver, t, img } => {
                crate::trace::HANDLED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // Only this thread decrements, so check-then-subtract can't underflow.
                if crate::trace::IN_FLIGHT.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                    crate::trace::IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                }
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    if let Some(old) = e.on_frame(t, img) {
                        cx.drop_image(old, None);
                    }
                } else {
                    cx.drop_image(img, None);
                }
            }
            Msg::EditorEnded { ver } => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    e.on_ended();
                }
            }
            Msg::EditorStrip { ver, i, img } => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    if let Some(slot) = e.strip.get_mut(i) {
                        *slot = Some(img);
                    }
                }
            }
            Msg::EditorEstimate { ver, start, end, size } => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    e.on_estimate(start, end, size);
                }
            }
            Msg::EditorSaved { ver, kind, result } => self.saved(ver, kind, result, cx),
        }
    }

    // ------------------------------------------------------------- listing

    fn apply_scan(&mut self, clips: Vec<ClipInfo>, cx: &mut Context<Self>) {
        let same = self.loaded
            && self.clips.len() == clips.len()
            && self.clips.iter().zip(&clips).all(|(a, b)| a.path == b.path && a.size == b.size && a.modified == b.modified);
        if !same {
            if self.loaded {
                for c in &clips {
                    if !self.clips.iter().any(|o| o.path == c.path) {
                        self.fresh.insert(c.path.clone(), Instant::now());
                    }
                }
            }
            // Pictures of files that changed or vanished are stale.
            let current: HashMap<&Path, (std::time::SystemTime, u64)> =
                clips.iter().map(|c| (c.path.as_path(), (c.modified, c.size))).collect();
            let stale: Vec<PathBuf> = self
                .thumbs
                .iter()
                .filter(|(p, t)| current.get(p.as_path()) != Some(&t.stamp))
                .map(|(p, _)| p.clone())
                .collect();
            for p in stale {
                self.drop_thumb(&p, cx);
            }
            self.clips = clips;
            self.games = backend::games(&self.clips);
            if self.filter != library::ALL && !self.games.iter().any(|(g, _)| g.eq_ignore_ascii_case(&self.filter)) {
                self.filter = library::ALL.into();
            }
            self.refilter();
            if self.selected.as_ref().is_some_and(|s| !self.clips.iter().any(|c| &c.path == s)) {
                self.selected = None;
            }
        }
        if !self.loaded {
            self.loaded = true;
            self.entrance.first_at = Some(Instant::now());
        }
        if let Some(p) = self.pending_select.take() {
            if self.clips.iter().any(|c| c.path == p) {
                self.selected = Some(p.clone());
                self.scroll_to(&p);
            } else {
                self.pending_select = Some(p); // not listed yet; try next scan
            }
        }
        cx.notify();
    }

    pub fn refilter(&mut self) {
        self.visible = library::visible(&self.clips, &self.filter);
    }

    pub fn set_filter(&mut self, game: &str, cx: &mut Context<Self>) {
        if self.filter == game {
            return;
        }
        self.close_menu(false, cx);
        self.filter = game.to_string();
        self.refilter();
        self.entrance.epoch += 1;
        self.entrance.epoch_at = Some(Instant::now());
        self.list_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    fn scroll_to(&self, path: &Path) {
        if let Some(pos) = self.visible.iter().position(|&i| self.clips[i].path == path) {
            self.list_scroll
                .scroll_to_item(pos / self.cols.max(1), gpui::ScrollStrategy::Center);
        }
    }

    /// Scroll just enough to bring `row` into view.
    fn keep_row_visible(&self, row: usize) {
        let cw = library::card_width(self.avail_w, self.cols.max(1));
        let row_h = library::card_height(cw) + library::GAP;
        let rows_visible = (((self.view_h - 150.0) / row_h).floor() as usize).max(1);
        let off = -f32::from(self.list_scroll.0.borrow().base_handle.offset().y);
        let top = (off / row_h).floor().max(0.0) as usize;
        if row < top {
            self.list_scroll.scroll_to_item(row, gpui::ScrollStrategy::Top);
        } else if row >= top + rows_visible {
            self.list_scroll.scroll_to_item(row, gpui::ScrollStrategy::Bottom);
        }
    }

    pub fn focused_pos(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.visible.iter().position(|&i| &self.clips[i].path == sel)
    }

    pub fn move_focus(&mut self, dx: i32, dy: i32, cx: &mut Context<Self>) {
        let n = self.visible.len();
        if let Some(j) = library::move_focus(self.focused_pos(), n, self.cols, dx, dy) {
            let p = self.clips[self.visible[j]].path.clone();
            self.keep_row_visible(j / self.cols.max(1));
            self.selected = Some(p);
            cx.notify();
        }
    }

    pub fn clip(&self, path: &Path) -> Option<&ClipInfo> {
        self.clips.iter().find(|c| c.path == path)
    }

    // ---------------------------------------------------------- thumbnails

    /// Called while rendering visible cards.
    pub fn want_thumb(&mut self, clip: &ClipInfo) {
        if self.thumbs.contains_key(&clip.path) {
            return;
        }
        self.thumbs.insert(
            clip.path.clone(),
            Thumb { state: ThumbState::Loading, stamp: (clip.modified, clip.size) },
        );
        self.pool.request(clip.path.clone(), clip.modified, clip.size);
    }

    fn drop_thumb(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(Thumb { state: ThumbState::Ready(img), .. }) = self.thumbs.remove(path) {
            cx.drop_image(img, None);
        }
        self.thumb_order.retain(|p| p != path);
    }

    /// Keep memory flat with hundreds of clips: old pictures reload from the PNG cache.
    fn evict_thumbs(&mut self, cx: &mut Context<Self>) {
        while self.thumb_order.len() > 90 {
            if let Some(p) = self.thumb_order.pop_front() {
                if let Some(Thumb { state: ThumbState::Ready(img), .. }) = self.thumbs.remove(&p) {
                    cx.drop_image(img, None);
                }
            }
        }
    }

    // --------------------------------------------------------------- toast

    pub fn say(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        let id = self.next_id();
        self.toast = Some(Toast { id, text: text.into(), error, closing: false });
        let hold = if error { 4500 } else { 2600 };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(hold)).await;
            let _ = this.update(cx, |app, cx| {
                if let Some(t) = app.toast.as_mut().filter(|t| t.id == id) {
                    t.closing = true;
                    cx.notify();
                }
            });
            cx.background_executor().timer(Duration::from_millis(160)).await;
            let _ = this.update(cx, |app, cx| {
                if app.toast.as_ref().is_some_and(|t| t.id == id) {
                    app.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    // ---------------------------------------------------------------- menu

    pub fn open_menu(&mut self, path: PathBuf, pos: Point<Pixels>, animate: bool, cx: &mut Context<Self>) {
        let ver = self.next_id();
        self.selected = Some(path.clone());
        self.menu = Some(Menu { path, pos, sel: if animate { None } else { Some(0) }, animate, ver, closing: false });
        cx.notify();
    }

    pub fn close_menu(&mut self, fade: bool, cx: &mut Context<Self>) {
        let Some(m) = self.menu.as_mut() else { return };
        if m.closing {
            return;
        }
        if fade && m.animate {
            m.closing = true;
            let ver = m.ver;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let _ = this.update(cx, |app, cx| {
                    if app.menu.as_ref().is_some_and(|m| m.ver == ver) {
                        app.menu = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.menu = None;
        }
        cx.notify();
    }

    pub fn run_act(&mut self, act: Act, path: PathBuf, cx: &mut Context<Self>) {
        self.close_menu(false, cx);
        self.selected = Some(path.clone());
        match act {
            Act::Play => self.play(&path, cx),
            Act::Edit => self.open_editor(&path, cx),
            Act::Show => {
                if let Err(e) = platform::reveal(&path) {
                    self.say(format!("Couldn't open the folder: {e}"), true, cx);
                }
            }
            Act::Compress => self.compress_clip(&path, cx),
            Act::Copy => self.copy_clip(&path, cx),
            Act::Delete => self.delete_clip(&path, cx),
        }
    }

    fn play(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Err(e) = platform::open_default(path) {
            self.say(format!("Couldn't open the clip: {e}"), true, cx);
        }
    }

    fn copy_clip(&mut self, path: &Path, cx: &mut Context<Self>) {
        let p = path.to_path_buf();
        jobs::spawn(&self.tx, "copy", move |tx| match platform::copy_file(&p) {
            Ok(()) => jobs::toast(tx, "File copied to clipboard", false),
            Err(e) => jobs::toast(tx, e, true),
        });
        cx.notify();
    }

    fn delete_clip(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.jobs.contains_key(path) {
            self.say("This clip is being compressed", true, cx);
            return;
        }
        let pos = self.focused_pos();
        let p = path.to_path_buf();
        let folder = self.config.save_folder.clone();
        jobs::spawn(&self.tx, "delete", move |tx| {
            match platform::trash(&p) {
                Ok(true) => jobs::toast(tx, "Moved to the Recycle Bin", false),
                Ok(false) => jobs::toast(tx, "Deleted", false),
                Err(e) => jobs::toast(tx, format!("Couldn't delete: {e}"), true),
            }
            let clips = backend::scan(&folder);
            let _ = tx.send(Msg::Scanned { folder, clips });
        });
        // Optimistic: the card goes away now; the scan confirms.
        self.clips.retain(|c| c.path != path);
        self.drop_thumb(path, cx);
        self.games = backend::games(&self.clips);
        self.refilter();
        self.selected = pos
            .and_then(|i| self.visible.get(i.min(self.visible.len().saturating_sub(1))))
            .map(|&i| self.clips[i].path.clone());
        cx.notify();
    }

    // ------------------------------------------------------------ compress

    pub fn compress_clip(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(clip) = self.clip(path).cloned() else { return };
        if self.jobs.contains_key(path) {
            self.say("Already compressing this clip", true, cx);
            return;
        }
        if discord::fits(clip.size) {
            let p = clip.path.clone();
            jobs::spawn(&self.tx, "copy", move |tx| match platform::copy_file(&p) {
                Ok(()) => jobs::toast(tx, "Already under 50 MB, copied as-is. No re-encode.", false),
                Err(e) => jobs::toast(tx, format!("Already under 50 MB. {e}"), true),
            });
            return;
        }
        if clip.duration_secs <= 0.0 {
            self.say("Can't read this clip's length", true, cx);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.jobs.insert(
            clip.path.clone(),
            JobUi { target: 0.0, shown: 0.0, cancel: cancel.clone(), note: None },
        );
        jobs::start_compress(
            &self.tx,
            CompressReq {
                key: clip.path.clone(),
                input: clip.path.clone(),
                naming: clip.path.clone(),
                duration: clip.duration_secs,
                cleanup: None,
            },
            cancel,
        );
        cx.notify();
    }

    pub fn cancel_compress(&mut self, path: &Path) {
        if let Some(j) = self.jobs.get(path) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn compress_done(&mut self, key: PathBuf, result: Result<Finished, String>, cx: &mut Context<Self>) {
        self.jobs.remove(&key);
        match result {
            Ok(f) => {
                self.discord_ok.insert(f.path.clone());
                self.pending_select = Some(f.path.clone());
                self.scanning = false;
                self.rescan();
                let head = format!("Discord copy ready · {}", crate::fmt::size(f.size));
                match f.copied {
                    Ok(()) => self.say(format!("{head} · copied to clipboard"), false, cx),
                    Err(e) => self.say(format!("{head} · {e}"), false, cx),
                }
            }
            Err(e) if e == "cancelled" => self.say("Compression cancelled", false, cx),
            Err(e) => self.say(e, true, cx),
        }
        cx.notify();
    }

    // -------------------------------------------------------------- editor

    pub fn open_editor(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(clip) = self.clip(path).cloned() else { return };
        if self.jobs.contains_key(path) {
            self.say("This clip is being compressed", true, cx);
            return;
        }
        let ver = self.next_id();
        self.close_menu(false, cx);
        self.editor = Some(Editor::open(&self.tx, ver, clip));
        cx.notify();
    }

    pub fn close_editor(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.take() {
            if let Some(img) = e.frame.clone() {
                cx.drop_image(img, None);
            }
            for img in e.strip.iter().flatten() {
                cx.drop_image(img.clone(), None);
            }
        }
        cx.notify();
    }

    pub fn editor_save(&mut self, kind: SaveKind, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        if e.busy.is_some() || !e.ready() {
            return;
        }
        let (path, range) = (e.clip.path.clone(), e.range());
        match kind {
            SaveKind::Discord => {
                let cancel = Arc::new(AtomicBool::new(false));
                self.jobs.insert(
                    path.clone(),
                    JobUi { target: 0.0, shown: 0.0, cancel: cancel.clone(), note: Some("Trimming".into()) },
                );
                jobs::trim_then_compress(&self.tx, path.clone(), range, cancel);
                self.pending_select = Some(path);
                self.close_editor(cx);
                self.say("Trimming, then compressing for Discord", false, cx);
            }
            _ => {
                e.busy = Some(kind);
                let ver = e.ver;
                jobs::save_trim(&self.tx, ver, kind, path, range);
                cx.notify();
            }
        }
    }

    fn saved(&mut self, ver: u64, kind: SaveKind, result: Result<PathBuf, String>, cx: &mut Context<Self>) {
        if !self.editor.as_ref().is_some_and(|e| e.ver == ver) {
            // Editor was closed meanwhile; still tell the user and refresh.
            if let Ok(p) = &result {
                self.pending_select = Some(p.clone());
                self.rescan();
            }
            return;
        }
        match result {
            Ok(path) => {
                self.close_editor(cx);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.pending_select = Some(path);
                self.scanning = false;
                self.rescan();
                match kind {
                    SaveKind::Copy => self.say(format!("Saved as “{name}” · added to Clips"), false, cx),
                    _ => {
                        let tail = if platform::HAS_RECYCLE_BIN {
                            "the original is in the Recycle Bin"
                        } else {
                            "replaced the original"
                        };
                        self.say(format!("Trimmed clip saved · {tail}"), false, cx)
                    }
                }
            }
            Err(e) => {
                if let Some(ed) = self.editor.as_mut() {
                    ed.busy = None;
                }
                self.say(e, true, cx);
            }
        }
    }

    // ------------------------------------------------------------ settings

    pub fn set_gpu_priority(&mut self, level: &str, cx: &mut Context<Self>) {
        if self.config.gpu_priority == level {
            return;
        }
        self.config.gpu_priority = level.into();
        self.save_setting("gpu_priority", format!("\"{level}\""));
        cx.notify();
    }

    pub fn toggle_low_impact(&mut self, cx: &mut Context<Self>) {
        self.config.low_impact = !self.config.low_impact;
        self.toggles += 1;
        self.toggled_at = Some(Instant::now());
        self.toggled_id = "low-impact";
        self.save_setting("low_impact", self.config.low_impact.to_string());
        cx.notify();
    }

    pub fn toggle_open_on_start(&mut self, cx: &mut Context<Self>) {
        self.config.open_window_on_start = !self.config.open_window_on_start;
        self.toggles += 1;
        self.toggled_at = Some(Instant::now());
        self.toggled_id = "open-on-start";
        self.save_setting("open_window_on_start", self.config.open_window_on_start.to_string());
        cx.notify();
    }

    fn save_setting(&self, key: &'static str, value: String) {
        jobs::spawn(&self.tx, "settings", move |tx| match backend::save_keys(&[(key, value)]) {
            Ok(()) => platform::notify_reload(),
            Err(e) => jobs::toast(tx, format!("Couldn't save settings: {e}"), true),
        });
    }

    pub fn open_full_settings(&mut self, cx: &mut Context<Self>) {
        if !platform::show_recorder_settings() {
            self.say("The recorder isn't running", true, cx);
        }
    }
}
