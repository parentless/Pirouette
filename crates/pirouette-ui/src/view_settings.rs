//! The Settings page: everything the recorder and this window can be told.
use std::time::Instant;

use gpui::prelude::*;
use gpui::{AnyElement, BoxShadow, Context, Div, FontWeight, MouseButton, SharedString, Window, canvas, div, point, px};

use crate::anim;
use crate::app::PirouetteApp;
use crate::gfx;
use crate::icons::Icon;
use crate::recorder::Hevc;
use crate::settings::{self, Hotkey, Pick};
use crate::theme::*;
use crate::update;
use crate::view::TOP_H;
use crate::widgets::{DROPDOWN_EXTRA, Look, Tnum, action, dropdown, segment_option, segmented, shorten, toggle};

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
        .border_b_1()
        .border_color(c(LINE))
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

fn group(name: &'static str, note: &'static str) -> Div {
    div()
        .flex_none()
        .mt(px(26.))
        .mb(px(2.))
        .child(div().text_size(px(15.5)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(name))
        .when(!note.is_empty(), |d| d.child(div().text_size(px(12.5)).text_color(c(DIM)).child(note)))
}

const RESTARTS: &str = "Changing these starts the replay buffer over, and ends a recording that's running.";

const LIST_ROW: f32 = 32.0;
const LIST_PAD: f32 = 5.0;
const LIST_MAX: f32 = 330.0;

/// Which of the page's children starts the Audio part.
pub const AUDIO_AT: usize = 13;

impl PirouetteApp {
    pub fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = self.narrow;
        let now = Instant::now();
        let mut page = div()
            .id("settings")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.settings_scroll)
            .flex()
            .flex_col()
            .px(px(26.))
            .pb(px(24.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(27.))
                    .line_height(px(34.))
                    .font_weight(FontWeight::BOLD)
                    .child("Settings"),
            );

        page = page
            .child(group("Saving", ""))
            .child(self.hotkey_row(Hotkey::Save, "Save clip", "Keeps what just happened.", cx))
            .child(self.pick_row(Pick::Replay, "Replay length", "How much of it a clip keeps.", cx))
            .child(self.hotkey_row(Hotkey::Record, "Record", "Starts a recording of any length, and stops it.", cx));

        let (memory, disk) = self.config.buffer_mb(self.devices.app_capture);
        let disk = if disk > 0 { format!(", and {disk} MB on disk") } else { String::new() };
        page = page
            .child(group("Video", RESTARTS))
            .child(self.pick_row(Pick::Display, "Display", "", cx))
            .child(self.pick_row(Pick::Resolution, "Resolution", "", cx))
            .child(self.pick_row(Pick::Fps, "Frame rate", "", cx))
            .child(self.format_row(now, cx))
            .child(self.pick_row(
                Pick::Bitrate,
                "Bitrate",
                format!(
                    "Higher is sharper, but bigger. Calm scenes take less. The replay needs up to {memory} MB of memory{disk}."
                ),
                cx,
            ))
            .child(self.switch_row("capture_cursor", "Mouse cursor", "Shows it in clips.", now, cx))
            .child(self.switch_row(
                "keep_stretched",
                "Keep stretched resolutions stretched",
                "If a game changes the display's resolution, clips look the way the game did on screen.",
                now,
                cx,
            ));

        page = page.child(group("Audio", RESTARTS)); // `AUDIO_AT`
        page = page.child(self.device_row(Pick::Output, "system_audio", "System audio", "Everything you hear.", now, cx));
        page = page.child(self.device_row(Pick::Microphone, "microphone", "Microphone", "", now, cx));
        if self.config.microphone {
            page = page.child(self.pick_row(Pick::Volume, "Microphone volume", "", cx));
        }
        page = page.child(self.switch_row(
            "separate_audio_tracks",
            "Separate tracks",
            "Also saves each source on a track of its own, so the editor can turn it down or off. The first track always has everything.",
            now,
            cx,
        ));
        if self.config.separate_audio_tracks {
            page = page.child(self.app_tracks(cx));
        }

        let folder = self.config.save_folder.to_string_lossy().into_owned();
        page = page
            .child(group("Clips", ""))
            .child(option("Save clips to", folder, narrow).child(
                action("folder", "Change…", None, Look::Mid, true, false).on_click(cx.listener(|this, _, _, cx| this.browse_folder(cx))),
            ))
            .child(self.pick_row(
                Pick::CompressSize,
                "Compress to",
                "The size Compress stays under. The sound stays as recorded, the picture loses some detail to fit. Trimming loses nothing.",
                cx,
            ))
            .child(self.sound_row(now, cx))
            .child(self.switch_row("notifications", "Show a notification when a clip is saved", "Problems are always shown.", now, cx));

        let gpu_note = if self.config.low_impact {
            "Low-impact mode is on, so the recorder is using Low whatever you pick here."
        } else {
            "Lower never steals frames from your game; higher keeps recording smooth when the GPU is maxed out."
        };
        page = page
            .child(group("Performance", ""))
            .child(
                option("GPU priority", gpu_note, narrow)
                    .child(self.segments("gpu_priority", &[("low", "Low"), ("normal", "Normal"), ("high", "High")], now, cx)),
            )
            .child(self.switch_row(
                "low_impact",
                "Low-impact mode",
                "Skips repeated frames and lowers the capture thread's priority. Lighter on your PC; recordings of still scenes can look less smooth.",
                now,
                cx,
            ));

        let restarts = "Uses fewer frames at a time, about 20 MB less at 1440p. Changing it starts the replay buffer over.";
        page = page
            .child(group("Memory", "All of these are off unless you turn them on."))
            .child(self.switch_row(
                "only_in_games",
                "Only while a game is open",
                "The rest of the time nothing is recorded and the replay buffer takes no memory. A game is an app that fills the screen, or that Steam or Windows knows as one.",
                now,
                cx,
            ))
            .child(self.switch_row(
                "tight_buffer",
                "Keep less spare footage",
                "Keeps 1 second more than the replay length instead of 3. Clips stay as long.",
                now,
                cx,
            ))
            .child(self.switch_row("less_video_memory", "Use less graphics memory", restarts, now, cx))
            .child(self.switch_row(
                "log_memory",
                "Write memory use to the log",
                "Every 5 minutes, what Pirouette really uses goes into pirouette.log, next to its settings.",
                now,
                cx,
            ));

        page = page
            .child(group("Windows", ""))
            .child(self.switch_row(
                "start_with_windows",
                "Start with Windows",
                "Starts in the tray when you sign in, without opening this window.",
                now,
                cx,
            ))
            .child(self.switch_row(
                "open_window_on_start",
                "Open this window at sign-in",
                "When Pirouette starts with Windows, open this window too instead of only the tray icon.",
                now,
                cx,
            ))
            .child(
                option("Tray menu", "The colours of the menu on the tray icon.", narrow)
                    .child(self.segments("theme", &[("system", "System"), ("light", "Light"), ("dark", "Dark")], now, cx)),
            );

        if !self.slides.values().all(|s| s.done(now)) {
            window.request_animation_frame();
        }
        let page = page.child(group("Updates", "")).child(self.render_update(narrow, cx));
        // The page starts below the window's buttons and the strip that moves
        // the window, so nothing scrolls under them.
        div().size_full().flex().flex_col().child(div().flex_none().h(px(TOP_H))).child(page)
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
        let mut seg = segmented(self.slide(key, now));
        let current = match key {
            "theme" => &self.config.theme,
            "video_format" => &self.config.video_format,
            _ => &self.config.gpu_priority,
        };
        for (i, (value, label)) in options.iter().copied().enumerate() {
            seg = seg.child(
                segment_option((key, i), label, current == value)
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
                .border_color(c(if waiting { RED } else { EDGE }))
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
        let intro = if self.devices.app_capture {
            "Give single apps a track of their own, like voice chat. Several apps can share one: \"Voice: discord.exe, ts3client.exe\"."
        } else {
            "Recording single apps needs Windows 11."
        };
        let mut rows = div().flex().flex_col().gap(px(6.)).mt(px(10.));
        for (i, track) in self.config.app_tracks.iter().enumerate() {
            let (name, apps) = settings::track_parts(track);
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(34.))
                    .pl(px(12.))
                    .pr(px(5.))
                    .rounded(px(7.))
                    .bg(c(FIELD))
                    .child(div().flex_none().max_w(px(180.)).truncate().font_weight(FontWeight::MEDIUM).child(name.to_string()))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(DIM)).child(apps.to_string()))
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
            .border_b_1()
            .border_color(c(LINE))
            .child(div().font_weight(FontWeight::MEDIUM).child("App tracks"))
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
