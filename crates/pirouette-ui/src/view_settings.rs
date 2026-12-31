//! The Settings page: everything the recorder and this window can be told.
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{AnyElement, BoxShadow, Context, Div, FontWeight, MouseButton, SharedString, TextRun, Window, canvas, div, point, px};

use crate::anim::{self, Tween};
use crate::app::PirouetteApp;
use crate::gfx::{self, Kind};
use crate::icons::{GRID, Icon};
use crate::recorder::Hevc;
use crate::settings::{self, Hotkey, Pick};
use crate::theme::*;
use crate::update;
use crate::view::TOP_H;
use crate::view_color::wheel;
use crate::view_side::Tip;
use crate::widgets::{DROPDOWN_EXTRA, Look, SEGMENT_W, Tnum, action, dropdown, segment_option, segmented, shorten, toggle};

/// A label with its explanation, and a control on the right.
fn option(title: impl Into<SharedString>, note: impl Into<SharedString>, narrow: bool) -> Div {
    let note = note.into();
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(if narrow { 12. } else { 22. }))
        .min_h(px(58.))
        .py(px(11.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().font_weight(FontWeight::MEDIUM).child(title.into()))
                .when(!note.is_empty(), |d| d.child(div().mt(px(1.)).text_size(px(12.5)).text_color(c(DIM)).child(note))),
        )
}

/// Options that belong together: a title, and a card with one row for each.
fn group(name: &'static str, note: &'static str, rows: impl IntoIterator<Item = Div>) -> Div {
    let title = div()
        .mb(px(11.))
        .child(div().text_size(px(17.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(name))
        .when(!note.is_empty(), |d| d.child(div().mt(px(1.)).text_size(px(12.5)).text_color(c(DIM)).child(note)));
    let rows = rows.into_iter().enumerate().map(|(i, row)| row.when(i > 0, |d| d.border_t_1().border_color(c(CARD_LINE))));
    let card = div().px(px(17.)).rounded(px(11.)).bg(c(CARD)).border_1().border_color(c(CARD_EDGE)).children(rows);
    div().flex_none().mt(px(22.)).child(title).child(card)
}

/// An option that only matters while another one is on.
fn only_if(on: bool, row: Div) -> Div {
    let cover = || div().absolute().top_0().left_0().size_full().block_mouse_except_scroll();
    row.when(!on, |d| d.relative().opacity(0.4).child(cover()))
}

/// One tab of the page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Saving,
    Video,
    Audio,
    Clips,
    Shots,
    Performance,
    App,
}

const PARTS: [(Part, Icon, &str); 7] = [
    (Part::Saving, Icon::Play, "Saving"),
    (Part::Video, Icon::Screen, "Video"),
    (Part::Audio, Icon::Loud, "Audio"),
    (Part::Clips, Icon::Folder, "Clips"),
    (Part::Shots, Icon::Camera, "Screenshots"),
    (Part::Performance, Icon::Gauge, "Performance"),
    (Part::App, Icon::Window, "App"),
];

const SIDES: f32 = 26.0;
const TAB_H: f32 = 36.0;
const TAB_GAP: f32 = 4.0;
/// On both sides of what's in a tab, the same for all of them.
const TAB_PAD: f32 = 14.0;
/// Between a tab's icon and its name.
const TAB_INNER: f32 = 8.0;
const TAB_ICON: f32 = 44.0;

pub struct Tabs {
    /// Whether there's room for their names.
    named: bool,
    /// Where each one starts, and its width.
    pub places: [(f32, f32); PARTS.len()],
}

/// The tabs side by side, on a page of this width. Each is as wide as its name
/// needs, or the long ones would look cramped next to the short ones.
pub fn tabs(page: f32, window: &Window) -> Tabs {
    let mut font = gpui::font(if crate::has_inter() { "Inter" } else { ".SystemUIFont" });
    font.weight = FontWeight::MEDIUM;
    let widths = PARTS.map(|(_, _, name)| {
        let run = TextRun { len: name.len(), font: font.clone(), color: c(TEXT).into(), background_color: None, underline: None, strikethrough: None };
        let text = window.text_system().shape_line(name.into(), px(13.), &[run], None).width;
        (2.0 * TAB_PAD + GRID as f32 + TAB_INNER + f32::from(text)).ceil()
    });
    row_of_tabs(page, widths)
}

fn row_of_tabs(page: f32, widths: [f32; PARTS.len()]) -> Tabs {
    let all = widths.iter().sum::<f32>() + (PARTS.len() - 1) as f32 * TAB_GAP;
    let named = all <= page - 2.0 * SIDES;
    let widths = if named { widths } else { [TAB_ICON; PARTS.len()] };
    let mut x = 0.0;
    let places = widths.map(|w| {
        x += w + TAB_GAP;
        (x - w - TAB_GAP, w)
    });
    Tabs { named, places }
}

const RESTARTS: &str = "Changing these starts the replay buffer over, and ends a recording that's running.";

const LIST_ROW: f32 = 32.0;
const LIST_PAD: f32 = 5.0;
const LIST_MAX: f32 = 330.0;

impl PirouetteApp {
    pub fn show_part(&mut self, part: Part, cx: &mut Context<Self>) {
        if self.part == part {
            return;
        }
        self.stop_recording_hotkey();
        let now = Instant::now();
        self.part = part;
        self.part_moved = Some(now);
        self.part_spread = Tween::new(0.0, 1.0, Duration::from_millis(300), now);
        self.settings_scroll.set_offset(point(px(0.), px(0.)));
        self.ask_running();
        cx.notify();
    }

    pub fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let page = div()
            .id("settings")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.settings_scroll)
            .flex()
            .flex_col()
            .px(px(SIDES))
            .pb(px(SIDES));
        let page = match self.part {
            Part::Saving => page.child(self.saving_options(now, cx)),
            Part::Video => page.child(self.video_options(now, cx)),
            Part::Audio => page.child(self.audio_options(now, cx)),
            Part::Clips => page.child(self.clip_options(now, cx)),
            Part::Shots => page.child(self.shot_options(now, cx)).child(self.shot_saving_options(now, cx)),
            Part::Performance => page.child(self.performance_options(now, cx)).child(self.memory_options(now, cx)),
            Part::App => page
                .child(self.look_options(now, cx))
                .child(self.windows_options(now, cx))
                .child(group("Updates", "", [self.render_update(self.narrow, cx)])),
        };
        let tabs = self.render_parts(now, window, cx);
        let moving = !self.part_pill.iter().chain([&self.part_spread]).all(|t| t.done(now));
        if moving || !self.slides.values().all(|s| s.done(now)) {
            window.request_animation_frame();
        }
        let title = div()
            .flex_none()
            .px(px(SIDES))
            .text_size(px(27.))
            .line_height(px(34.))
            .font_weight(FontWeight::BOLD)
            .child("Settings");
        // The page starts below the window's buttons and the strip that moves
        // the window, so nothing scrolls under them.
        div().size_full().flex().flex_col().child(div().flex_none().h(px(TOP_H))).child(title).child(tabs).child(page)
    }

    /// The tabs, with a highlight that slides like the sidebar's.
    fn render_parts(&mut self, now: Instant, window: &Window, cx: &mut Context<Self>) -> Div {
        let Tabs { named, places } = tabs(self.main_w, window);
        let (left, width) = places[self.part as usize];
        // It slides to another tab, and changes its width on the way. When the
        // window is what changed, it's simply there.
        let slides = self.part_moved.take().is_some();
        for (tween, to) in self.part_pill.iter_mut().zip([left, width]) {
            if tween.target() != to {
                match slides {
                    true => tween.retarget(now, to, Duration::from_millis(260)),
                    false => *tween = Tween::at(to),
                }
            }
        }
        let step = (self.part_spread.value(now) * gfx::PILL_STEPS as f32).round() as u8;
        let highlight = gfx::fill(Kind::Pill(step), 7.)
            .absolute()
            .top_0()
            .left(px(self.part_pill[0].value(now)))
            .w(px(self.part_pill[1].value(now)))
            .h(px(TAB_H));
        let mut tabs = div().relative().flex().gap(px(TAB_GAP)).child(highlight);
        for (part, icon, name) in PARTS {
            let on = self.part == part;
            tabs = tabs.child(
                div()
                    .id(("part", part as usize))
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(TAB_INNER))
                    .w(px(places[part as usize].1))
                    .h(px(TAB_H))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(if on { TEXT } else { SOFT }))
                    .when(!on, |d| d.hover(|s| s.text_color(c(TEXT)).bg(ca(0xffffff, 0x08))))
                    .child(gfx::icon(icon, if on { TEXT } else { SOFT }))
                    .map(|d| match named {
                        true => d.child(name),
                        false => d.tooltip(move |_, cx| cx.new(|_| Tip::note(name)).into()),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.show_part(part, cx))),
            );
        }
        div().flex_none().mx(px(SIDES)).pt(px(14.)).pb(px(14.)).border_b_1().border_color(c(CARD_EDGE)).child(tabs)
    }

    fn saving_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        group("Saving", "", [
            self.hotkey_row(Hotkey::Save, "Save clip", "Keeps what just happened.", cx),
            self.pick_row(Pick::Replay, "Replay length", "How much of it a clip keeps.", cx),
            self.hotkey_row(Hotkey::Record, "Record", "Starts a recording of any length, and stops it.", cx),
            self.switch_row(
                "admin_games",
                "Work in games that run as administrator",
                "Turn this on if a hotkey does nothing in a game. Windows asks for permission once.",
                now,
                cx,
            ),
        ])
    }

    fn video_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let (memory, disk) = self.config.buffer_mb(self.devices.app_capture);
        let disk = if disk > 0 { format!(", and {disk} MB on disk") } else { String::new() };
        let bitrate = format!(
            "Higher is sharper, but bigger. Calm scenes take less. The replay needs up to {memory} MB of memory{disk}."
        );
        group("Video", RESTARTS, [
            self.pick_row(Pick::Display, "Display", "", cx),
            self.pick_row(Pick::Resolution, "Resolution", "", cx),
            self.pick_row(Pick::Fps, "Frame rate", "", cx),
            self.format_row(now, cx),
            self.pick_row(Pick::Bitrate, "Bitrate", bitrate, cx),
            self.switch_row("capture_cursor", "Mouse cursor", "Shows it in clips.", now, cx),
            self.switch_row(
                "keep_stretched",
                "Keep stretched resolutions stretched",
                "If a game changes the display's resolution, clips look the way the game did on screen.",
                now,
                cx,
            ),
        ])
    }

    fn audio_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let mut rows = vec![
            self.device_row(Pick::Output, "system_audio", "System audio", "Everything you hear.", now, cx),
            self.device_row(Pick::Microphone, "microphone", "Microphone", "", now, cx),
        ];
        if self.config.microphone {
            rows.push(self.pick_row(Pick::Volume, "Microphone volume", "", cx));
        }
        rows.push(self.switch_row(
            "separate_audio_tracks",
            "Separate tracks",
            "Also saves each source on a track of its own, so the editor can turn it down or off. The first track always has everything.",
            now,
            cx,
        ));
        if self.config.separate_audio_tracks {
            if self.devices.app_capture {
                let note = if self.config.system_audio {
                    "Your game, voice chat, music, and any other app get a track as soon as they make sound. Nothing to add or set up."
                } else {
                    "Only works while System audio is on, because that's where the apps are found."
                };
                rows.push(self.switch_row("detect_apps", "Find games and apps automatically", note, now, cx));
            }
            rows.push(self.app_tracks(cx));
        }
        group("Audio", RESTARTS, rows)
    }

    fn clip_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let folder = self.config.save_folder.to_string_lossy().into_owned();
        group("Clips", "", [
            option("Save clips to", folder, self.narrow).child(
                action("folder", "Change…", None, Look::Mid, true, false).on_click(cx.listener(|this, _, _, cx| this.browse_folder(cx))),
            ),
            self.pick_row(
                Pick::CompressSize,
                "Compress to",
                "Compress makes a copy as close to this size as it can, and never over it. For another size, right-click a clip and pick Compress to.",
                cx,
            ),
            self.sound_row(now, cx),
            self.switch_row("notifications", "Show a notification when a clip is saved", "You'll still hear about it if something goes wrong.", now, cx),
        ])
    }

    fn shot_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let on = self.config.screenshots;
        group("Taking them", "", [
            self.switch_row(
                "screenshots",
                "Take screenshots",
                "When this is off, the hotkeys below are free for other apps.",
                now,
                cx,
            ),
            only_if(on, self.hotkey_row(Hotkey::ShotScreen, "Full screen", "The whole display, at its real size.", cx)),
            only_if(on, self.hotkey_row(Hotkey::ShotWindow, "Window", "Only the window you're in, at the size it is.", cx)),
            only_if(
                on,
                self.hotkey_row(Hotkey::ShotPick, "Pick", "Freezes the screen, so you can click a window or drag over a part of it.", cx),
            ),
            only_if(
                on,
                self.switch_row(
                    "shot_resize",
                    "Resize before taking it",
                    "The box stays so you can move and resize it. When this is off, it's taken as soon as you let go.",
                    now,
                    cx,
                ),
            ),
            only_if(on, self.switch_row("shot_cursor", "Mouse cursor", "Shows it in screenshots.", now, cx)),
        ])
    }

    fn shot_saving_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let on = self.config.screenshots;
        let files = on && self.config.shot_save;
        let folder = self.config.shot_folder.to_string_lossy().into_owned();
        let change = action("shot-folder", "Change…", None, Look::Mid, true, false)
            .on_click(cx.listener(|this, _, _, cx| this.browse_shot_folder(cx)));
        group("Saving and copying", "", [
            only_if(
                on,
                self.switch_row(
                    "shot_save",
                    "Save to this PC",
                    "When this is off, screenshots are only copied, ready to paste. No file is made.",
                    now,
                    cx,
                ),
            ),
            only_if(
                files,
                self.switch_row(
                    "shot_copy",
                    "Auto-copy",
                    if self.config.shot_save {
                        "Every screenshot is ready to paste right away. With Pick, as soon as you let go of the box."
                    } else {
                        "Always on while screenshots aren't saved."
                    },
                    now,
                    cx,
                ),
            ),
            only_if(
                files,
                option("Format", "PNG keeps every pixel exactly. JPG makes much smaller files.", self.narrow)
                    .child(self.segments("shot_format", &[("png", "PNG"), ("jpg", "JPG")], now, cx)),
            ),
            only_if(files, option("Save screenshots to", folder, self.narrow).child(change)),
            only_if(
                on,
                self.switch_row(
                    "shot_sound",
                    "Play a sound when one is taken",
                    "It's the same sound as for clips, which you can change under Clips.",
                    now,
                    cx,
                ),
            ),
            only_if(
                on,
                self.switch_row(
                    "shot_notifications",
                    "Show a notification when one is taken",
                    "You'll still hear about it if something goes wrong.",
                    now,
                    cx,
                ),
            ),
        ])
    }

    fn performance_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let gpu_note = if self.config.low_impact {
            "Low-impact mode is on, so the recorder is using Low whatever you pick here."
        } else {
            "Lower never steals frames from your game; higher keeps recording smooth when the GPU is maxed out."
        };
        group("Performance", "", [
            option("GPU priority", gpu_note, self.narrow)
                .child(self.segments("gpu_priority", &[("low", "Low"), ("normal", "Normal"), ("high", "High")], now, cx)),
            self.switch_row(
                "low_impact",
                "Low-impact mode",
                "Skips repeated frames and lowers the capture thread's priority. Lighter on your PC; recordings of still scenes can look less smooth.",
                now,
                cx,
            ),
            self.switch_row(
                "full_quality_playback",
                "Full quality playback",
                "Plays clips in the editor as smooth and sharp as other video players do. When it's off, you get a lighter preview.",
                now,
                cx,
            ),
        ])
    }

    fn memory_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let restarts = "Uses fewer frames at a time, about 20 MB less at 1440p. Changing it starts the replay buffer over.";
        group("Memory", "All of these are off unless you turn them on.", [
            self.switch_row(
                "only_in_games",
                "Only while a game is open",
                "The rest of the time nothing is recorded and the replay buffer takes no memory. A game is an app that fills the screen, or that Steam or Windows knows as one.",
                now,
                cx,
            ),
            self.switch_row(
                "tight_buffer",
                "Keep less spare footage",
                "Keeps 1 second more than the replay length instead of 3. Clips stay as long.",
                now,
                cx,
            ),
            self.switch_row("less_video_memory", "Use less graphics memory", restarts, now, cx),
            self.switch_row(
                "log_memory",
                "Write memory use to the log",
                "Every 5 minutes, what Pirouette really uses goes into pirouette.log, next to its settings.",
                now,
                cx,
            ),
        ])
    }

    fn look_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let picked = Accent::from_key(&self.config.accent);
        let choice = |i: usize, on: bool, name: &'static str| {
            div()
                .id(("accent", i))
                .relative()
                .flex_none()
                .p(px(3.))
                .rounded(px(9.))
                .border_2()
                .border_color(if on { c(TEXT) } else { ca(0, 0) })
                .when(!on, |d| d.hover(|s| s.border_color(c(TRACK))))
                .cursor_pointer()
                .tooltip(move |_, cx| cx.new(|_| Tip::note(name)).into())
        };
        let ready = Accent::ALL.into_iter().enumerate().map(|(i, accent)| {
            choice(i, accent == picked, accent.name())
                .child(div().size(px(20.)).rounded(px(5.)).bg(swatch(accent)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_word("accent", &accent.key(), cx)))
        });
        let ready: Vec<_> = ready.collect();
        let own = matches!(picked, Accent::Own(_));
        let place = self.color_place.clone();
        let own = choice(Accent::ALL.len(), own, "Any colour")
            .child(canvas(move |b, _, _| place.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .child(
                wheel(20., 5.)
                    .relative()
                    // What was picked, in the middle.
                    .when(own, |d| d.child(div().absolute().top(px(4.)).left(px(4.)).size(px(12.)).rounded(px(3.)).bg(swatch(picked)))),
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_color(window, cx)));
        let swatches = div().flex_none().flex().gap(px(2.)).children(ready).child(own);
        group("Look", "", [
            option("Colour", "The colour of this whole window.", self.narrow).child(swatches),
            option("Tray menu", "The colours of the menu on the tray icon.", self.narrow)
                .child(self.segments("theme", &[("system", "System"), ("light", "Light"), ("dark", "Dark")], now, cx)),
        ])
    }

    fn windows_options(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        group("Windows", "", [
            self.switch_row(
                "start_with_windows",
                "Start with Windows",
                "Starts in the tray when you sign in, without opening this window.",
                now,
                cx,
            ),
            self.switch_row(
                "open_window_on_start",
                "Open this window at sign-in",
                "When Pirouette starts with Windows, open this window too instead of only the tray icon.",
                now,
                cx,
            ),
        ])
    }

    fn switch(&mut self, key: &'static str, now: Instant, cx: &mut Context<Self>) -> AnyElement {
        toggle(key, self.slide(key, now)).on_click(cx.listener(move |this, _, _, cx| this.toggle_setting(key, cx))).into_any_element()
    }

    fn switch_row(
        &mut self,
        key: &'static str,
        title: &'static str,
        note: &'static str,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> Div {
        option(title, note, self.narrow).child(self.switch(key, now, cx))
    }

    fn segments(
        &mut self,
        key: &'static str,
        options: &[(&'static str, &'static str)],
        now: Instant,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut seg = segmented(self.slide(key, now), SEGMENT_W);
        let current = match key {
            "theme" => &self.config.theme,
            "video_format" => &self.config.video_format,
            "shot_format" => &self.config.shot_format,
            _ => &self.config.gpu_priority,
        };
        for (i, (value, label)) in options.iter().copied().enumerate() {
            seg = seg.child(
                segment_option((key, i), label, current == value, SEGMENT_W)
                    .on_click(cx.listener(move |this, _, _, cx| match key {
                        "video_format" => this.set_format(value, cx),
                        _ => this.set_word(key, value, cx),
                    })),
            );
        }
        seg
    }

    fn format_row(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let hevc = self.config.video_format == "hevc";
        let note = match self.hevc {
            Hevc::NoEncoder if hevc => "Your graphics card can't record HEVC, so clips are H.264.",
            Hevc::NoEncoder => "H.264 plays everywhere. Your graphics card can't record HEVC.",
            Hevc::NoDecoder if hevc => "Windows can't play your HEVC clips without a paid extension from the Microsoft Store.",
            Hevc::NoDecoder => {
                "H.264 plays everywhere. HEVC is smaller, but playing it takes a paid Microsoft Store extension."
            }
            _ if hevc => {
                "Looks as good as H.264 at a lower bitrate, but not every app and website plays it. Compress still makes H.264 copies."
            }
            _ => "H.264 plays everywhere. HEVC looks as good at a lower bitrate, but not every app and website plays it.",
        };
        let get = (self.hevc == Hevc::NoDecoder).then(|| {
            action("get-hevc", "Get it", None, Look::Mid, true, false).on_click(cx.listener(|this, _, _, cx| this.get_hevc(cx)))
        });
        option("Video format", note, self.narrow)
            .children(get)
            .child(self.segments("video_format", &[("h264", "H.264"), ("hevc", "HEVC")], now, cx))
    }

    /// The button showing a setting's value; it opens the list.
    fn picker(&self, pick: Pick, label: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let open = self.pick.as_ref().is_some_and(|p| p.pick == pick);
        let width = if self.narrow { 170. } else { 228. };
        dropdown(("pick", pick as usize), shorten(label, width - DROPDOWN_EXTRA, cx), open, width)
            .child(canvas(settings::measured(self, pick), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .on_click(cx.listener(move |this, _, _, cx| match pick {
                Pick::App => this.ask_apps(),
                _ => this.open_pick(pick, cx),
            }))
            .into_any_element()
    }

    fn pick_row(&self, pick: Pick, title: &'static str, note: impl Into<SharedString>, cx: &mut Context<Self>) -> Div {
        option(title, note, self.narrow).child(self.picker(pick, self.picked(pick), cx))
    }

    /// A source of sound: its switch, and which device while it's on.
    fn device_row(
        &mut self,
        pick: Pick,
        key: &'static str,
        title: &'static str,
        note: &'static str,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> Div {
        let on = self.config.flag(key).is_some_and(|on| *on);
        let device = on.then(|| self.picker(pick, self.picked(pick), cx));
        option(title, note, self.narrow).children(device).child(self.switch(key, now, cx))
    }

    fn hotkey_row(&self, which: Hotkey, title: &'static str, note: &'static str, cx: &mut Context<Self>) -> Div {
        let waiting = self.recording.as_ref().is_some_and(|r| r.hotkey == which);
        let note = if waiting { "Esc keeps the old one, Backspace turns it off." } else { note };
        option(title, note, self.narrow).child(
            div()
                .id(("hotkey", which as usize))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .h(px(32.))
                .min_w(px(116.))
                .px(px(14.))
                .rounded(px(7.))
                .border_1()
                .border_color(c(if waiting { RED } else { MENU_EDGE }))
                .bg(c(KBD))
                .cursor_pointer()
                .hover(|s| s.bg(c(BTN2_HOVER)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(c(if waiting { SOFT } else { TEXT }))
                .child(self.hotkey_label(which))
                // Before the window's own handler, which stops waiting.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.record_hotkey(which, cx))),
        )
    }

    fn sound_row(&mut self, now: Instant, cx: &mut Context<Self>) -> Div {
        let file = self.config.save_sound_file.clone();
        let own = !file.is_empty();
        let name = file.rsplit(['\\', '/']).next().unwrap_or_default().to_string();
        let note = if own { name } else { "The built-in chime.".to_string() };
        let row = option("Play a sound when a clip is saved", note, self.narrow);
        let row = if self.config.save_sound {
            row.when(own, |d| {
                d.child(
                    action("chime", "Use the chime", None, Look::Quiet, true, false)
                        .on_click(cx.listener(|this, _, _, cx| this.set_sound(String::new(), cx))),
                )
            })
            .child(
                action("sound-file", "Choose…", None, Look::Mid, true, false)
                    .on_click(cx.listener(|this, _, _, cx| this.browse_sound(cx))),
            )
        } else {
            row
        };
        row.child(self.switch("save_sound", now, cx))
    }

    /// The apps that get a track of their own.
    fn app_tracks(&self, cx: &mut Context<Self>) -> Div {
        let found = self.config.detect_apps && self.config.system_audio;
        let intro = if self.devices.app_capture && found {
            "You don't need these for apps to be found. Use them to put several on one track, like \"Voice: discord.exe, ts3client.exe\", or to pick the name yourself."
        } else if self.devices.app_capture {
            "Give single apps a track of their own, like voice chat. An app is only in clips made while it was open. Several apps can share one: \"Voice: discord.exe, ts3client.exe\"."
        } else {
            "Recording single apps needs Windows 11."
        };
        let mut rows = div().flex().flex_col().gap(px(6.)).mt(px(10.));
        for (i, track) in self.config.app_tracks.iter().enumerate() {
            let (name, apps) = settings::track_parts(track);
            let closed = self.running.as_ref().is_some_and(|r| !settings::track_is_open(track, r));
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(34.))
                    .pl(px(12.))
                    .pr(px(5.))
                    .rounded(px(7.))
                    .bg(c(BTN2))
                    .child(div().flex_none().max_w(px(180.)).truncate().font_weight(FontWeight::MEDIUM).when(closed, |d| d.text_color(c(DIM)).opacity(0.7)).child(name.to_string()))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(DIM)).when(closed, |d| d.opacity(0.7)).child(apps.to_string()))
                    .when(closed, |d| d.child(div().flex_none().text_size(px(12.)).text_color(c(DIM)).child("Not open")))
                    .child(
                        div()
                            .id(("untrack", i))
                            .flex_none()
                            .p(px(5.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(ca(0xffffff, 0x12)))
                            .child(gfx::icon(Icon::Close, SOFT))
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_track(i, cx))),
                    ),
            );
        }
        if self.devices.app_capture {
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.track_field.clone()))
                    .child(
                        action("track-add", "Add", None, Look::Mid, true, false)
                            .on_click(cx.listener(|this, _, _, cx| this.add_typed_track(cx))),
                    )
                    .child(self.picker(Pick::App, "Playing sound now".into(), cx)),
            );
        }
        div()
            .flex_none()
            .py(px(13.))
            .child(div().font_weight(FontWeight::MEDIUM).child(if self.devices.app_capture && found { "Your own app tracks" } else { "App tracks" }))
            .child(div().mt(px(1.)).text_size(px(12.5)).text_color(c(DIM)).child(intro))
            .child(rows)
    }

    /// The open list, over everything else.
    pub fn render_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.pick.as_ref()?;
        let button = *self.pick_places.borrow().get(&open.pick)?;
        let choices = self.choices(open.pick);
        let view = window.viewport_size();
        // Room for the names of audio devices.
        let wide = matches!(open.pick, Pick::Output | Pick::Microphone | Pick::Display);
        let width = f32::from(button.size.width).max(if wide { 330. } else { 228. });
        let (x, y, height) = settings::list_place(
            button,
            width,
            (choices.len() as f32 * LIST_ROW + 2.0 * LIST_PAD).min(LIST_MAX),
            (f32::from(view.width), f32::from(view.height)),
        );
        let mut list = div()
            .id("pick-list")
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .h(px(height))
            .p(px(LIST_PAD))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&open.scroll)
            .bg(c(MENU))
            .rounded(px(9.))
            .occlude()
            .shadow(vec![
                BoxShadow { color: ca(MENU_EDGE, 0xff).into(), offset: point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(1.) },
                BoxShadow { color: ca(0x000000, 0xaa).into(), offset: point(px(0.), px(14.)), blur_radius: px(34.), spread_radius: px(0.) },
            ]);
        for (i, choice) in choices.into_iter().enumerate() {
            list = list.child(
                div()
                    .id(("choice", i))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(LIST_ROW))
                    .px(px(9.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .tnum()
                    .text_color(c(if choice.on { TEXT } else { SOFT }))
                    .when(open.sel == Some(i), |d| d.bg(c(SEL)))
                    .hover(|s| s.bg(c(SEL)).text_color(c(TEXT)))
                    .whitespace_nowrap()
                    .child(div().flex_1().child(shorten(choice.label, width - 2. * LIST_PAD - 34., cx)))
                    .when(!choice.note.is_empty(), |d| {
                        d.child(div().flex_none().text_size(px(11.5)).text_color(c(DIM)).child(choice.note))
                    })
                    .child(div().flex_none().size(px(6.)).rounded_full().when(choice.on, |d| d.bg(c(RED))))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(i, cx))),
            );
        }
        let backdrop = div()
            .id("pick-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_pick(cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.close_pick(cx)));
        let list = anim::enter(list, ("pick-in", open.ver), 0, 130, -4.0);
        Some(div().absolute().top_0().left_0().size_full().child(backdrop).child(list).into_any_element())
    }

    fn render_update(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        use update::State;
        let title = match update::VERSION {
            Some(v) => format!("Version {v}"),
            None => "Development build".to_string(),
        };
        let note: gpui::SharedString = match &self.update {
            State::Idle => "See whether a newer Pirouette is out.".into(),
            State::Checking => "Checking…".into(),
            State::UpToDate => "You're on the newest version.".into(),
            State::Available(v) => {
                format!("Version {v} is out. Installing restarts Pirouette, so the replay buffer starts over.").into()
            }
            State::Installing(v) => format!("Downloading {v}…").into(),
            State::Ready if self.working() => "Installed. Restarts by itself once the current job is done.".into(),
            State::Ready => "Installed. Restart Pirouette to use it.".into(),
            State::Restarting => "Restarting…".into(),
            State::Failed(why) => format!("Update failed: {why}").into(),
        };
        let (label, enabled) = match &self.update {
            State::Idle | State::UpToDate | State::Failed(_) => ("Check for updates", true),
            State::Checking => ("Checking…", false),
            State::Available(_) => ("Install and restart", true),
            State::Installing(_) => ("Installing…", false),
            State::Ready => ("Restart now", true),
            State::Restarting => ("Restarting…", false),
        };
        option(title, note, narrow).child(
            action("update", label, None, Look::Mid, enabled, false).on_click(cx.listener(|this, _, _, cx| {
                match this.update {
                    State::Idle | State::UpToDate | State::Failed(_) => this.check_for_updates(cx),
                    State::Available(_) => this.install_update(cx),
                    State::Ready if this.working() => {
                        this.say("Pirouette restarts by itself once the job is done", false, cx)
                    }
                    State::Ready => this.restart_to_update(cx),
                    State::Checking | State::Installing(_) | State::Restarting => {}
                }
            })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_have_the_same_room_around_their_names() {
        let widths = [93., 87., 87., 82., 127., 129., 76.];
        let all: f32 = widths.iter().sum::<f32>() + 6. * TAB_GAP;
        let row = row_of_tabs(all + 2. * SIDES, widths);
        assert!(row.named);
        assert_eq!(row.places.map(|p| p.1), widths);
        for two in row.places.windows(2) {
            assert_eq!(two[0].0 + two[0].1 + TAB_GAP, two[1].0);
        }
        // Too narrow for the names: icons, all the same.
        let row = row_of_tabs(all + 2. * SIDES - 1., widths);
        assert!(!row.named && row.places.iter().all(|p| p.1 == TAB_ICON));
        assert_eq!(row.places[2].0, 2. * (TAB_ICON + TAB_GAP));
    }
}
