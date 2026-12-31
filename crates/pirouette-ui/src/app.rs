//! Application state, the message pump and every user action.
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering, Ordering::Relaxed};
use async_channel::Receiver;
use std::time::{Duration, Instant};

use pirouette_core::clips::ClipInfo;
use pirouette_core::recycled::Deleted;
use pirouette_core::settings::{AudioTrouble, Config, RecorderStatus};
use gpui::{
    AppContext, Bounds, Context, Entity, FocusHandle, ListAlignment, ListState, Pixels, Point, RenderImage,
    ScrollHandle, Subscription, Window, px,
};

use crate::anim::Tween;
use crate::backend;
use crate::bin;
use crate::editor::Editor;
use crate::markup::{Brush, Markup};
use crate::gfx;
use crate::hero::HeroState;
use crate::icons::Icon;
use crate::jobs::{self, CompressReq, ThumbPool, Tx};
use crate::library;
use crate::msg::{Finished, Msg, SaveKind};
use crate::platform;
use crate::recorder::{Devices, Hevc};
use crate::search::{Submit, TextField};
use crate::settings::{self, OpenPick, Pick, Recording};
use crate::shots;
use crate::trace;
use crate::update;
use crate::view::{MENU, MenuItem, SHOT_MENU};
use crate::view_color::ColorPick;
use crate::view_full::Full;
use crate::view_settings::Part;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Clips,
    Shots,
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
    /// To the size from the settings.
    Compress,
    /// Opens the menu of sizes next to it.
    CompressTo,
    Copy,
    /// For screenshots.
    Open,
    CopyPicture,
    Delete,
}

pub struct Menu {
    pub path: PathBuf,
    pub items: &'static [MenuItem],
    pub pos: Point<Pixels>,
    /// One of the menu's items, or after those one of the sizes.
    pub sel: Option<usize>,
    /// How far the sizes are open, 0 to 1.
    pub sizes: Tween,
    /// Counts what the mouse did last, so that a wait that's out of date does
    /// nothing.
    hover: u64,
    /// False for keyboard-opened menus (no motion on keyboard actions).
    pub animate: bool,
    pub ver: u64,
    pub closing: bool,
}

pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
    /// The clip this is about, to bring it back from the Recycle Bin.
    pub undo: Option<Box<Deleted>>,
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
    /// Which one the sidebar is about, also under Settings: clips or shots.
    pub side: Tab,
    pub config: Config,
    pub status: Option<RecorderStatus>,
    pub update: update::State,
    /// The installed exe, waiting for a restart.
    update_exe: Option<PathBuf>,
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
    /// Editor saves still running.
    pub saving: usize,
    pub menu: Option<Menu>,
    pub toast: Option<Toast>,
    /// The card about missing sound is open; the number restarts its motion.
    pub help: Option<u64>,
    pub editor: Option<Editor>,
    /// A screenshot that's being drawn on, and with what.
    pub markup: Option<Markup>,
    pub brush: Brush,
    /// The editor's clip fills the screen.
    pub full: Option<Full>,
    pub list: ListState,
    /// What the list's items were built for; `None` starts again from the top.
    pub list_shape: Option<(usize, usize, u32)>,
    /// The list is at the very top (read before it renders).
    pub list_still: bool,
    /// Scroll to the picked clip once the list is up to date (`true` = jump there).
    pub reveal: Option<bool>,
    pub shots: shots::Page,
    /// What was deleted.
    pub bin: bin::Page,
    pub search: Entity<TextField>,
    pub query: String,
    pub hero: HeroState,
    /// Hover progress of the red buttons.
    pub go_hover: HashMap<&'static str, Tween>,
    /// Switches and segmented controls on the move, by setting.
    pub slides: HashMap<&'static str, Tween>,
    pub saver: std::sync::mpsc::Sender<Vec<(&'static str, String)>>,
    pub devices: Devices,
    pub hevc: Hevc,
    /// Windows is asking whether that's allowed.
    pub admin_asking: bool,
    /// Apps on offer in `Pick::App`.
    pub apps: Vec<String>,
    /// What's running, as lowercase exe names. `None`: not known yet.
    pub running: Option<HashSet<String>>,
    pub pick: Option<OpenPick>,
    /// Where the buttons that open lists are on screen.
    pub pick_places: Rc<RefCell<HashMap<Pick, Bounds<Pixels>>>>,
    /// Open while the window gets a colour of its own, and the button for it.
    pub color: Option<ColorPick>,
    pub color_place: Rc<Cell<Bounds<Pixels>>>,
    pub recording: Option<Recording>,
    /// For typing an app track.
    pub track_field: Entity<TextField>,
    pub entrance: Entrance,
    pub cols: usize,
    /// Width of everything right of the sidebar, and the window's height.
    pub main_w: f32,
    pub view_h: f32,
    pub narrow: bool,
    /// The filter highlight's row, its dots spreading, and the Settings row's.
    pub nav_pill: Tween,
    pub pill_spread: Tween,
    pub settings_fade: Tween,
    pub settings_scroll: ScrollHandle,
    /// The settings' tab, and its highlight like the sidebar's.
    pub part: Part,
    /// The highlight's left edge and its width.
    pub part_pill: [Tween; 2],
    /// Another tab was picked, and the highlight hasn't set off yet.
    pub part_moved: Option<Instant>,
    pub part_spread: Tween,
    pub editor_scroll: ScrollHandle,
    renders: u64,
    /// What the sidebar last showed, so an unchanged status redraws nothing.
    shown_status: (bool, String, Vec<AudioTrouble>),
    pub sel_bounds: Rc<Cell<Bounds<Pixels>>>,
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
        let search = cx.new(|cx| TextField::new("Search", Some(Icon::Search), focus.clone(), cx));
        let track_field = cx.new(|cx| TextField::new("Name: app.exe", None, focus.clone(), cx));
        let subs = vec![
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.reload_config();
                    this.rescan();
                    if this.tab == Tab::Settings {
                        this.ask_devices();
                    }
                    if !this.typing(window, cx) {
                        window.focus(&this.focus);
                    }
                    cx.notify();
                } else if this.recording.is_some() {
                    this.stop_recording_hotkey();
                    cx.notify();
                }
            }),
            cx.observe(&search, |this, field, cx| {
                let q = field.read(cx).text.clone();
                if q != this.query {
                    this.apply_query(q, cx);
                }
            }),
            cx.subscribe_in(&search, window, |this, _, _: &Submit, window, _| window.focus(&this.focus)),
            cx.subscribe(&track_field, |this, _, _: &Submit, cx| this.add_typed_track(cx)),
        ];
        let hero = HeroState::start(tx.clone(), backend::config_dir().join("thumbs"));
        let saver = settings::start_saver(&tx);
        let show = tx.clone();
        platform::on_ask_for_settings(move || {
            let _ = show.send(Msg::ShowSettings);
        });
        let mut app = Self {
            tx,
            rx: Some(rx),
            focus,
            tab: Tab::Clips,
            side: Tab::Clips,
            config,
            status: None,
            update: update::State::Idle,
            update_exe: None,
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
            saving: 0,
            menu: None,
            toast: None,
            help: None,
            editor: None,
            markup: None,
            brush: Brush::default(),
            full: None,
            list: ListState::new(0, ListAlignment::Top, px(300.)),
            list_shape: None,
            list_still: true,
            reveal: None,
            shots: shots::Page::default(),
            bin: bin::Page::default(),
            search,
            query: String::new(),
            hero,
            go_hover: HashMap::new(),
            slides: HashMap::new(),
            saver,
            devices: Devices::default(),
            hevc: Hevc::default(),
            admin_asking: false,
            apps: Vec::new(),
            running: None,
            pick: None,
            pick_places: Rc::default(),
            color: None,
            color_place: Rc::default(),
            recording: None,
            track_field,
            entrance: Entrance { first_at: None, epoch: 0, epoch_at: None },
            cols: 3,
            main_w: 678.0,
            view_h: 600.0,
            narrow: false,
            nav_pill: Tween::at(0.0),
            pill_spread: Tween::at(1.0),
            settings_fade: Tween::at(0.0),
            settings_scroll: ScrollHandle::new(),
            part: Part::Saving,
            part_pill: [Tween::at(0.0); 2],
            part_moved: None,
            part_spread: Tween::at(1.0),
            editor_scroll: ScrollHandle::new(),
            renders: 0,
            shown_status: (false, String::new(), Vec::new()),
            sel_bounds: Rc::new(Cell::new(Bounds::default())),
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
                if this.update(cx, |app, cx| app.housekeeping(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Demo only: jump straight to a screen so it can be screenshotted
    /// (`PIROUETTE_DEMO_STATE=settings|video|performance|app|colour|menu|editor|trim|play|best|compress|search|deleted|draw|shots|shotmenu|shotsettings|hero`).
    fn demo_state(&mut self, cx: &mut Context<Self>) {
        let Ok(state) = std::env::var("PIROUETTE_DEMO_STATE") else { return };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            let _ = this.update(cx, |app, cx| {
                let first = app.clips.first().map(|c| c.path.clone());
                match (state.as_str(), first) {
                    ("settings", _) => app.show_settings(cx),
                    ("video", _) => {
                        app.show_settings(cx);
                        app.show_part(Part::Video, cx);
                    }
                    ("app", _) => {
                        app.show_settings(cx);
                        app.show_part(Part::App, cx);
                    }
                    ("colour", _) => {
                        app.show_settings(cx);
                        app.show_part(Part::App, cx);
                        app.demo_color(cx);
                    }
                    ("performance", _) => {
                        app.show_settings(cx);
                        app.show_part(Part::Performance, cx);
                    }
                    ("sizes", _) => {
                        app.show_settings(cx);
                        app.show_part(Part::Clips, cx);
                        app.demo_pick(Pick::CompressSize, cx);
                    }
                    ("devices", _) => {
                        app.show_settings(cx);
                        app.show_part(Part::Audio, cx);
                        app.config.system_audio_device = "voicemeeter input (vb-audio voicemeeter vaio)".into();
                        app.demo_pick(Pick::Output, cx);
                    }
                    ("tracks", _) => {
                        app.show_settings(cx);
                        app.config.separate_audio_tracks = true;
                        app.config.app_tracks = vec!["Voice chat: Discord.exe".into(), "Game: cs2.exe".into()];
                        app.show_part(Part::Audio, cx);
                    }
                    ("shots", _) => app.show_side(Tab::Shots, cx),
                    ("draw", _) => {
                        app.show_side(Tab::Shots, cx);
                        app.demo_markup(cx);
                    }
                    ("shotmenu", _) => {
                        app.show_side(Tab::Shots, cx);
                        let Some(p) = app.shots.found.get(2).map(|s| s.path.clone()) else { return };
                        app.open_menu(p, gpui::point(gpui::px(740.), gpui::px(210.)), true, cx);
                    }
                    ("shotsettings", _) => {
                        app.show_settings(cx);
                        app.show_part(Part::Shots, cx);
                    }
                    ("menu", Some(p)) => {
                        app.open_menu(p, gpui::point(gpui::px(260.), gpui::px(330.)), true, cx);
                        app.show_sizes(true, cx);
                    }
                    ("editor", Some(p)) => app.open_editor(&p, cx),
                    ("trim", _) => {
                        // The sixth clip, cut down to about half, with the
                        // game turned down and the microphone off.
                        let Some(p) = app.clips.get(5).map(|c| c.path.clone()) else { return };
                        app.open_editor(&p, cx);
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(600)).await;
                            let _ = this.update(cx, |app, cx| {
                                if let Some(e) = app.editor.as_mut() {
                                    e.set_start(e.duration * 0.3);
                                    e.set_end(e.duration * 0.8);
                                    e.seek(e.duration * 0.52);
                                    e.set_volume(0, 70., 150.);
                                    e.toggle_sound(2);
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    ("play" | "best", Some(p)) => {
                        app.config.full_quality_playback = state == "best";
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
                    ("full", _) => {
                        let Some(p) = app.clips.get(5).map(|c| c.path.clone()) else { return };
                        app.open_editor(&p, cx);
                        app.set_full(Some(2560), cx);
                        app.editor.as_mut().unwrap().seek(12.);
                    }
                    ("compress", Some(p)) => app.compress_clip(&p, cx),
                    ("search", _) => app.search.update(cx, |s, cx| s.set_text("val", cx)),
                    ("deleted", _) => app.demo_deleted(cx),
                    ("undo", Some(p)) => app.run_act(Act::Delete, p, cx),
                    ("help", _) => app.toggle_help(cx),
                    ("hero", _) => app.selected = app.clips.get(2).map(|c| c.path.clone()),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A screenshot with something of everything drawn on it.
    fn demo_markup(&mut self, cx: &mut Context<Self>) {
        use crate::ink::{Kind, Mark};
        use crate::markup::COLORS;
        let at = std::env::var("PIROUETTE_DEMO_SHOT").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
        let Some(p) = self.shots.found.get(at).map(|s| s.path.clone()) else { return };
        self.open_markup(&p, cx);
        let Some(m) = self.markup.as_mut() else { return };
        let (w, h) = m.size();
        let k = w / 1920.0;
        let at = |x: f32, y: f32| (x * w, y * h);
        let loop_at = |i: i32| {
            let a = i as f32 * 0.17 - 2.0;
            at(0.735 + a.cos() * (0.075 + i as f32 * 0.0002), 0.33 + a.sin() * (0.12 + i as f32 * 0.0004))
        };
        let mark = |kind, color: usize, size: f32| std::sync::Arc::new(Mark { kind, color: COLORS[color], size: size * k });
        m.change(vec![
            mark(Kind::Pen((0..40).map(loop_at).collect()), 1, 8.0),
            mark(Kind::Arrow(at(0.50, 0.56), at(0.64, 0.42)), 0, 10.0),
            mark(Kind::Text(at(0.27, 0.60), "he was right here".into()), 4, 52.0),
            mark(Kind::Box(at(0.018, 0.845), at(0.229, 0.955)), 2, 7.0),
        ]);
    }

    fn demo_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |app, cx| app.open_pick(pick, cx));
        })
        .detach();
    }

    /// What was deleted, with the second one selected.
    fn demo_deleted(&mut self, cx: &mut Context<Self>) {
        self.open_drawer(cx);
        self.bin.selected = self.bin.shown_path(1);
        match std::env::var("PIROUETTE_DEMO_ASK").as_deref() {
            Ok("one") => self.bin.ask = self.bin.selected.clone().map(bin::Ask::One),
            Ok("all") => self.bin.ask = Some(bin::Ask::All),
            _ => {}
        }
    }

    fn demo_color(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = cx.update(|cx| {
                let window = cx.windows().first().copied()?;
                window.update(cx, |_, window, cx| this.update(cx, |app, cx| app.open_color(window, cx))).ok()
            });
        })
        .detach();
    }

    /// The keyboard is in a text field.
    pub fn typing(&self, window: &Window, cx: &gpui::App) -> bool {
        let own = self.color.iter().flat_map(|p| &p.fields);
        let words = self.markup.iter().flat_map(|m| &m.typing).map(|t| &t.field);
        [&self.search, &self.track_field].into_iter().chain(own).chain(words).any(|f| f.read(cx).focus.is_focused(window))
    }

    pub fn add_typed_track(&mut self, cx: &mut Context<Self>) {
        let text = self.track_field.read(cx).text.clone();
        if self.add_track(&text, cx) {
            self.track_field.update(cx, |f, cx| f.set_text("", cx));
        }
    }

    pub fn next_id(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    /// True while something on screen is animating and needs a frame every tick.
    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
            || self.editor.as_ref().is_some_and(|e| e.drag.is_some() || e.busy.is_some())
    }

    /// Handle messages, advance progress bars. Returns true while animating.
    fn tick(&mut self, rx: &Receiver<Msg>, first: Option<Msg>, cx: &mut Context<Self>) -> bool {
        let mut dirty = false;
        for m in first.into_iter().chain(std::iter::from_fn(|| rx.try_recv().ok())) {
            dirty |= self.handle(m, cx);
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

    /// Every 2 s: ask for the recorder's status, and look for new and deleted
    /// files only if a folder changed (a cheap stat) or it has been a while.
    fn housekeeping(&mut self, cx: &mut Context<Self>) {
        jobs::refresh_status(&self.tx);
        let a_while = self.last_scan.elapsed() > Duration::from_secs(30);
        if a_while || backend::modified(&self.config.save_folder) != self.dir_mtime {
            self.scan_clips();
        }
        if a_while || self.shots_are_stale() {
            self.scan_shots();
        }
        if a_while || self.bin.is_stale() {
            self.look_in_bin();
        }
        if a_while && self.bin.open {
            cx.notify(); // "5 min ago" is 6 by now
        }
        self.ask_running();
    }

    pub fn rescan(&mut self) {
        self.scan_clips();
        self.scan_shots();
        self.look_in_bin();
    }

    fn scan_clips(&mut self) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.last_scan = Instant::now();
        self.dir_mtime = backend::modified(&self.config.save_folder);
        jobs::refresh(&self.tx, self.config.save_folder.clone());
    }

    /// Something was just put there, which a scan that's running may miss.
    pub fn scan_clips_again(&mut self) {
        self.scanning = false;
        self.scan_clips();
    }

    /// One of the folders is another one now.
    pub fn scan_again(&mut self) {
        self.scan_clips_again();
        self.scan_shots_again();
        self.look_in_bin_again();
    }

    /// Whether a clip is small enough already.
    pub fn fits(&self, size: u64) -> bool {
        size <= self.config.compress_bytes()
    }

    /// The size "Compress" aims for: "20 MB".
    pub fn limit(&self) -> String {
        format!("{} MB", self.config.compress_mb)
    }

    /// Returns false when nothing on screen changed.
    fn handle(&mut self, m: Msg, cx: &mut Context<Self>) -> bool {
        match m {
            Msg::Scanned { folder, clips } => {
                self.scanning = false;
                return folder == self.config.save_folder && self.apply_scan(clips, cx);
            }
            Msg::Shots { folder, shots } => return self.on_shots(folder, shots, cx),
            Msg::Bin { ver, bin } => return self.on_bin(ver, bin, cx),
            Msg::Trashed { undo } => self.say_deleted(undo, cx),
            Msg::Restored(result) => self.on_restored(result, cx),
            Msg::Status(s) => {
                self.status = s;
                let line = self.status_line();
                let changed = line != self.shown_status;
                self.shown_status = line;
                return changed;
            }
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
            Msg::UpdateChecked(result) => {
                self.update = match result {
                    Ok(Some(version)) => update::State::Available(version),
                    Ok(None) => update::State::UpToDate,
                    Err(e) => update::State::Failed(e),
                };
            }
            Msg::UpdateInstalled(result) => match result {
                Ok(exe) => {
                    self.update_exe = Some(exe);
                    self.update = update::State::Ready;
                    self.restart_to_update(cx);
                }
                Err(e) => self.update = update::State::Failed(e),
            },
            Msg::Restarted(result) => match result {
                Ok(()) => cx.quit(),
                Err(e) => self.update = update::State::Failed(e),
            },
            Msg::Toast { text, error } => self.say(text, error, cx),
            Msg::ShowSettings => self.show_settings(cx),
            Msg::Hevc(hevc) => self.hevc = hevc,
            Msg::AdminGames(result) => self.on_admin_games(result, cx),
            Msg::Devices(devices) => {
                let changed = devices != self.devices;
                self.devices = devices;
                return changed && self.tab == Tab::Settings;
            }
            Msg::Apps(apps) => self.on_apps(apps, cx),
            Msg::Running(apps) => return self.on_running(apps),
            Msg::Key(press) => self.on_hotkey_press(press, cx),
            Msg::Progress { key, p, note } => {
                if let Some(j) = self.jobs.get_mut(&key) {
                    j.target = j.target.max(p);
                    j.note = note;
                }
            }
            Msg::CompressDone { key, result } => self.compress_done(key, result, cx),
            Msg::Hero { ver, missing, steps, frames } => return self.on_hero(ver, missing, steps, frames),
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
            Msg::EditorFrame { ver, img } => {
                let old = match self.editor.as_mut().filter(|e| e.ver == ver) {
                    Some(e) => e.on_frame(img),
                    None => Some(img),
                };
                if let Some(old) = old {
                    gfx::retire(old, cx);
                }
            }
            Msg::EditorFailed { ver } => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    e.pause();
                }
            }
            Msg::EditorStrip { ver, i, img } => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    if let Some(slot) = e.strip.get_mut(i) {
                        *slot = Some(img);
                    }
                }
            }
            Msg::EditorEstimate { ver, plan, size } => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    e.exact = Some((plan, size));
                }
            }
            Msg::EditorPeaks { ver, track, peaks } => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) {
                    e.on_peaks(track, peaks);
                }
            }
            Msg::EditorSaved { ver, kind, result } => self.saved(ver, kind, result, cx),
            Msg::Picture { ver, result } => return self.on_picture(ver, result, cx),
            Msg::DrawingSaved { ver, kind, result } => self.markup_saved(ver, kind, result, cx),
        }
        true
    }

    // ------------------------------------------------------------- listing

    fn apply_scan(&mut self, clips: Vec<ClipInfo>, cx: &mut Context<Self>) -> bool {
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
            self.clips = clips;
            self.drop_stale_thumbs(cx);
            self.games = backend::games(&self.clips);
            if self.filter != library::ALL && !self.games.iter().any(|(g, _)| g.eq_ignore_ascii_case(&self.filter)) {
                self.filter = library::ALL.into();
                self.list_shape = None;
            }
            self.refilter();
            if self.selected.as_ref().is_some_and(|s| !self.clips.iter().any(|c| &c.path == s)) {
                self.selected = None;
            }
        }
        let mut changed = !same;
        if !self.loaded {
            changed = true;
            self.loaded = true;
            self.entrance.first_at = Some(Instant::now());
        }
        if let Some(p) = self.pending_select.take() {
            if self.clips.iter().any(|c| c.path == p) {
                self.selected = Some(p);
                if !self.bin.open {
                    self.unpick_deleted();
                }
                self.reveal = Some(true);
                changed = true;
            } else {
                self.pending_select = Some(p); // not listed yet; try next scan
            }
        }
        changed
    }

    /// Counts redraws for `PIROUETTE_TRACE`: idle must not add any.
    pub fn count_render(&mut self) {
        self.renders += 1;
        if std::env::var_os("PIROUETTE_TRACE").is_some() {
            eprintln!("trace: render {}", self.renders);
        }
    }

    pub fn refilter(&mut self) {
        self.visible = library::visible(&self.clips, &self.filter, &self.query);
        self.filter_shots();
    }

    fn apply_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        if self.leave_editor(cx) {
            // The clips or the screenshots, and what was deleted of them.
            self.tab = self.side;
        }
        self.close_menu(false, cx);
        self.refilter();
        self.bin.ask = None;
        self.bin.scroll = Default::default();
        self.shots.shape = None;
        // No motion for typing, and back to the top.
        self.entrance.epoch_at = None;
        self.list_shape = None;
        self.hero.next_dur = Some(Duration::from_millis(200));
        cx.notify();
    }

    /// Show only this game's clips, or screenshots.
    pub fn set_filter(&mut self, game: &str, cx: &mut Context<Self>) {
        let filter = if self.side == Tab::Shots { &mut self.shots.game } else { &mut self.filter };
        if filter == game {
            return;
        }
        *filter = game.to_string();
        self.close_menu(false, cx);
        self.unpick_deleted();
        self.shots.shape = None;
        self.refilter();
        self.entrance.epoch += 1;
        self.entrance.epoch_at = Some(Instant::now());
        self.list_shape = None;
        cx.notify();
    }

    pub fn focused_pos(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.visible.iter().position(|&i| &self.clips[i].path == sel)
    }

    pub fn move_focus(&mut self, dx: i32, dy: i32, cx: &mut Context<Self>) {
        if let Some(pos) = library::move_focus(self.focused_pos(), self.visible.len(), self.cols, dx, dy) {
            self.selected = Some(self.clips[self.visible[pos]].path.clone());
            self.reveal = Some(false);
            self.hero.next_dur = Some(Duration::from_millis(120));
            cx.notify();
        }
    }

    pub fn clip(&self, path: &Path) -> Option<&ClipInfo> {
        self.clips.iter().find(|c| c.path == path)
    }

    // ---------------------------------------------------------- thumbnails

    /// Called while rendering visible cards. `home`: where the clip was made.
    pub fn want_thumb(&mut self, clip: &ClipInfo, home: &Path) {
        if self.thumbs.contains_key(&clip.path) {
            return;
        }
        self.thumbs.insert(
            clip.path.clone(),
            Thumb { state: ThumbState::Loading, stamp: (clip.modified, clip.size) },
        );
        self.pool.request(clip.path.clone(), home.to_path_buf(), clip.modified, clip.size);
    }

    /// Pictures of files that changed or vanished.
    pub fn drop_stale_thumbs(&mut self, cx: &mut Context<Self>) {
        let clips = self.clips.iter().chain(&self.shots.found).chain(self.bin.clips().iter().map(|d| &d.clip));
        let current: HashMap<&Path, (std::time::SystemTime, u64)> =
            clips.map(|c| (c.path.as_path(), (c.modified, c.size))).collect();
        let stale: Vec<PathBuf> = self
            .thumbs
            .iter()
            .filter(|(p, t)| current.get(p.as_path()) != Some(&t.stamp))
            .map(|(p, _)| p.clone())
            .collect();
        for p in stale {
            self.drop_thumb(&p, cx);
        }
    }

    pub fn drop_thumb(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(Thumb { state: ThumbState::Ready(img), .. }) = self.thumbs.remove(path) {
            gfx::retire(img, cx);
        }
        self.thumb_order.retain(|p| p != path);
    }

    /// Keep memory flat with hundreds of clips: old pictures reload from the PNG cache.
    fn evict_thumbs(&mut self, cx: &mut Context<Self>) {
        while self.thumb_order.len() > 90 {
            if let Some(p) = self.thumb_order.pop_front() {
                if let Some(Thumb { state: ThumbState::Ready(img), .. }) = self.thumbs.remove(&p) {
                    gfx::retire(img, cx);
                }
            }
        }
    }

    // --------------------------------------------------------------- toast

    pub fn say(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        let id = self.next_id();
        let text = text.into();
        if error && !backend::is_demo() {
            crate::trace::log(&format!("told the user: {text}"));
        }
        self.toast = Some(Toast { id, text, error, undo: None, closing: false });
        self.hold_toast(id, if error { 4500 } else { 2600 }, cx);
        cx.notify();
    }

    /// Say that something was deleted, with a button to bring it back if it's in
    /// the Recycle Bin.
    fn say_deleted(&mut self, undo: Option<Box<Deleted>>, cx: &mut Context<Self>) {
        if undo.is_none() {
            return self.say("Deleted", false, cx);
        }
        let id = self.next_id();
        self.toast = Some(Toast { id, text: "Moved to the Recycle Bin".into(), error: false, undo, closing: false });
        // Time to change one's mind.
        self.hold_toast(id, 6000, cx);
        cx.notify();
    }

    fn hold_toast(&mut self, id: u64, hold: u64, cx: &mut Context<Self>) {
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
    }

    // ---------------------------------------------------------------- menu

    /// The clip, or the screenshot on their page.
    pub fn select(&mut self, path: PathBuf) {
        self.unpick_deleted();
        match self.tab {
            Tab::Shots => self.shots.selected = Some(path),
            _ => self.selected = Some(path),
        }
    }

    pub fn open_menu(&mut self, path: PathBuf, pos: Point<Pixels>, animate: bool, cx: &mut Context<Self>) {
        let ver = self.next_id();
        self.select(path.clone());
        let items: &[MenuItem] = if self.tab == Tab::Shots { &SHOT_MENU } else { &MENU };
        self.menu = Some(Menu { path, items, pos, sel: if animate { None } else { Some(0) }, sizes: Tween::at(0.0), hover: 0, animate, ver, closing: false });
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

    /// Open or close the menu of sizes next to "Compress to".
    pub fn show_sizes(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(m) = self.menu.as_mut() else { return };
        m.hover += 1;
        let to = if open { 1.0 } else { 0.0 };
        if m.sizes.target() != to {
            // No motion on keyboard actions.
            let ms = if m.animate { 130 } else { 0 };
            m.sizes.retarget(Instant::now(), to, Duration::from_millis(ms));
            cx.notify();
        }
    }

    /// The same once the mouse has rested on something for a moment: it may
    /// only be passing, or cross another item on its way to the sizes.
    pub fn rest_on(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(m) = self.menu.as_mut() else { return };
        m.hover += 1;
        if m.closing || (m.sizes.target() == 1.0) == open {
            return;
        }
        let (ver, hover) = (m.ver, m.hover);
        let wait = Duration::from_millis(if open { 90 } else { 260 });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |app, cx| {
                if app.menu.as_ref().is_some_and(|m| m.ver == ver && m.hover == hover && !m.closing) {
                    app.show_sizes(open, cx);
                }
            });
        })
        .detach();
    }

    pub fn run_act(&mut self, act: Act, path: PathBuf, cx: &mut Context<Self>) {
        if act == Act::CompressTo {
            return self.show_sizes(true, cx);
        }
        self.close_menu(false, cx);
        self.select(path.clone());
        match act {
            Act::Play => self.play(&path, cx),
            Act::Edit if self.tab == Tab::Shots => self.open_markup(&path, cx),
            Act::Edit => self.open_editor(&path, cx),
            Act::Show => {
                if let Err(e) = platform::reveal(&path) {
                    self.say(format!("Couldn't open the folder: {e}"), true, cx);
                }
            }
            Act::Compress => self.compress_clip(&path, cx),
            Act::CompressTo => {}
            Act::Copy => self.copy_clip(&path, cx),
            Act::Open => self.open_shot(&path, cx),
            Act::CopyPicture => self.copy_shot(&path),
            Act::Delete if self.tab == Tab::Shots => self.delete_shot(&path, cx),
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
        let folder = self.config.save_folder.clone();
        self.trash(path, move |tx| {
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

    /// Move a file to the Recycle Bin, say so, and then see what's left.
    pub fn trash(&mut self, path: &Path, then: impl FnOnce(&Tx) + Send + 'static) {
        let p = path.to_path_buf();
        let folders = self.folders();
        let ver = self.bin.change();
        // Not an older one that had the same name.
        let since = std::time::SystemTime::now() - Duration::from_secs(5);
        jobs::spawn(&self.tx, "delete", move |tx| {
            let trashed = backend::trash(&p);
            let deleted = bin::look(tx, ver, &folders);
            match trashed {
                // Windows skips the Recycle Bin for some files, like very big
                // ones or those on a network drive, so only what's there can
                // come back.
                Ok(_) => {
                    let undo = deleted.into_iter().find(|d| d.original == p && d.at >= since).map(Box::new);
                    let _ = tx.send(Msg::Trashed { undo });
                }
                Err(e) => jobs::toast(tx, format!("Couldn't delete: {e}"), true),
            }
            then(tx);
        });
    }

    // ------------------------------------------------------------ compress

    pub fn compress_clip(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.compress(path, self.config.compress_mb, cx);
    }

    /// Whether "Compress to" can make a copy of this clip that's `mb` big: it
    /// can't add to it, and there's only so much that a long clip can lose.
    pub fn can_get_to(clip: &ClipInfo, mb: u32) -> Result<(), &'static str> {
        let limit = pirouette_core::discord::limit_bytes(mb);
        if clip.size <= limit {
            Err("The clip is smaller already")
        } else if backend::plan(clip.duration_secs, crate::squeeze::AUDIO_BPS, limit).is_none() {
            Err("Too small for a clip this long")
        } else {
            Ok(())
        }
    }

    /// Make a copy that's just under `mb`.
    pub fn compress(&mut self, path: &Path, mb: u32, cx: &mut Context<Self>) {
        let Some(clip) = self.clip(path).cloned() else { return };
        if self.jobs.contains_key(path) {
            self.say("Already compressing this clip", true, cx);
            return;
        }
        if clip.size <= pirouette_core::discord::limit_bytes(mb) {
            let limit = format!("{mb} MB");
            let p = clip.path.clone();
            jobs::spawn(&self.tx, "copy", move |tx| match platform::copy_file(&p) {
                Ok(()) => jobs::toast(tx, format!("Already under {limit}, copied as-is. No re-encode."), false),
                Err(e) => jobs::toast(tx, format!("Already under {limit}. {e}"), true),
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
                limit_mb: mb,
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
        // After a failure, leave the message up; Settings still has the button.
        let restart = result.as_ref().err().is_none_or(|e| e == "cancelled");
        match result {
            Ok(f) => {
                self.discord_ok.insert(f.path.clone());
                self.pending_select = Some(f.path.clone());
                self.scanning = false;
                self.rescan();
                let lossless = if f.lossless { ", nothing lost" } else { "" };
                let head = format!("Copy ready · {}{lossless}", crate::fmt::size(f.size));
                match f.copied {
                    Ok(()) => self.say(format!("{head} · copied to clipboard"), false, cx),
                    Err(e) => self.say(format!("{head} · {e}"), false, cx),
                }
            }
            Err(e) if e == "cancelled" => self.say("Compression cancelled", false, cx),
            Err(e) => self.say(e, true, cx),
        }
        if restart {
            self.restart_to_update(cx);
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
        self.close_drawer(cx);
        self.go_hover.clear();
        self.editor_scroll.set_offset(Default::default());
        self.editor = Some(Editor::open(&self.tx, ver, clip, self.config.full_quality_playback));
        cx.notify();
    }

    /// While a clip plays, look for the next picture at every monitor refresh,
    /// and render only when there is one. Called from every render.
    pub fn follow_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let playing = self.editor.as_ref().is_some_and(|e| e.playing);
        trace::HEARTBEAT.store(trace::now_ms(), Relaxed);
        trace::PLAYING.store(playing, Relaxed);
        let Some(e) = self.editor.as_mut().filter(|e| e.playing && !e.following) else { return };
        e.following = true;
        let ver = e.ver;
        let this = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = this.update(cx, |app, cx| app.on_refresh(ver, window, cx));
        });
    }

    fn on_refresh(&mut self, ver: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut().filter(|e| e.ver == ver) else { return };
        e.following = false;
        if e.playing {
            let (changed, old) = e.on_refresh();
            if let Some(old) = old {
                gfx::retire(old, cx);
            }
            if changed {
                cx.notify();
            }
        }
        self.follow_playback(window, cx);
    }

    pub fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.go_hover.clear();
        if let Some(e) = self.editor.take() {
            if let Some(img) = e.frame.clone() {
                gfx::retire(img, cx);
            }
            for img in e.strip.iter().flatten() {
                gfx::retire(img.clone(), cx);
            }
            for wave in &e.waves {
                if let Some(img) = wave.take() {
                    gfx::retire(img, cx);
                }
            }
        }
        cx.notify();
    }

    pub fn editor_save(&mut self, kind: SaveKind, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        if e.busy.is_some() || !e.ready() {
            return;
        }
        let (path, range, levels) = (e.clip.path.clone(), e.range(), e.levels.clone());
        match kind {
            SaveKind::Discord => {
                let cancel = Arc::new(AtomicBool::new(false));
                self.jobs.insert(
                    path.clone(),
                    JobUi { target: 0.0, shown: 0.0, cancel: cancel.clone(), note: Some("Trimming".into()) },
                );
                jobs::trim_then_compress(&self.tx, path.clone(), range, levels, self.config.compress_mb, cancel);
                self.pending_select = Some(path);
                self.close_editor(cx);
                self.say("Trimming, then compressing", false, cx);
            }
            _ => {
                e.busy = Some(kind);
                self.saving += 1;
                let ver = e.ver;
                jobs::save_trim(&self.tx, ver, kind, path, range, levels);
                cx.notify();
            }
        }
    }

    fn saved(&mut self, ver: u64, kind: SaveKind, result: Result<PathBuf, String>, cx: &mut Context<Self>) {
        self.saving = self.saving.saturating_sub(1);
        // A failed save keeps its message and the trim in the editor.
        if result.is_ok() {
            self.restart_to_update(cx);
        }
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
                    _ => self.say_replaced("Clip", cx),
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

    /// `what` was saved over the one it was made from.
    pub fn say_replaced(&mut self, what: &str, cx: &mut Context<Self>) {
        let tail = if platform::HAS_RECYCLE_BIN { "the original is in the Recycle Bin" } else { "replaced the original" };
        self.say(format!("{what} saved · {tail}"), false, cx);
    }

    // ------------------------------------------------------------- updates

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        self.update = update::State::Checking;
        jobs::spawn(&self.tx, "update-check", |tx| {
            let _ = tx.send(Msg::UpdateChecked(update::check()));
        });
        cx.notify();
    }

    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        let update::State::Available(version) = self.update.clone() else { return };
        self.update = update::State::Installing(version.clone());
        jobs::spawn(&self.tx, "update-install", move |tx| {
            let _ = tx.send(Msg::UpdateInstalled(update::install(&version)));
        });
        cx.notify();
    }

    /// A compression or a save is running, or there's a drawing that isn't
    /// saved. Saves are counted here because the editor can be closed while one
    /// is still going.
    pub fn working(&self) -> bool {
        !self.jobs.is_empty() || self.saving > 0 || self.markup.as_ref().is_some_and(|m| m.can_undo())
    }

    /// Restart into an installed update. Restarting would cut off a compression
    /// or a save, so this is called again when those finish.
    pub fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.update, update::State::Ready) || self.working() {
            return;
        }
        let Some(exe) = self.update_exe.clone() else { return };
        self.update = update::State::Restarting;
        jobs::spawn(&self.tx, "update-restart", move |tx| {
            let _ = tx.send(Msg::Restarted(platform::restart(&exe)));
        });
        cx.notify();
    }
}
