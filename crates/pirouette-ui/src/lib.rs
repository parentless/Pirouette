//! Pirouette's window (clips, trim editor, settings), built on GPUI.
//! The recorder starts it as `pirouette.exe --ui` from the tray's "Open
//! Pirouette"; closing the window ends that process, so the window costs no
//! memory while it is closed.
mod anim;
mod app;
mod backend;
mod bin;
mod dither;
mod editor;
mod fmt;
mod gfx;
mod group;
mod hero;
mod hotkey;
mod icons;
mod ink;
mod jobs;
mod library;
mod markup;
mod msg;
mod platform;
mod playclock;
mod player;
mod recorder;
mod search;
mod settings;
mod shots;
mod squeeze;
mod theme;
mod timeline;
mod trace;
mod trouble;
mod update;
mod view;
mod view_clips;
mod view_color;
mod view_deleted;
mod view_editor;
mod view_full;
mod view_help;
mod view_markup;
mod view_settings;
mod view_shots;
mod view_side;
mod wave;
mod widgets;

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

pub use recorder::{Devices, Recorder};

use gpui::{App, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};

/// Inter (OFL, see assets/fonts/OFL.txt), subset to the scripts clip names use.
static FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
];

static HAS_INTER: AtomicBool = AtomicBool::new(false);

/// False if the bundled font could not be loaded; then the system font is used.
pub(crate) fn has_inter() -> bool {
    HAS_INTER.load(Ordering::Relaxed)
}

/// Runs the window until it is closed. With `--settings` it opens on that page.
pub fn run(recorder: Recorder) {
    let settings = std::env::args().any(|a| a == "--settings");
    if !platform::single_instance() {
        if settings {
            platform::ask_for_settings();
        }
        platform::show_running_window();
        return;
    }
    update::clean_up();
    backend::init(recorder);
    trace::init();
    anim::set_reduced_motion(platform::reduced_motion());

    Application::new().run(move |cx: &mut App| {
        match cx.text_system().add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect()) {
            Ok(()) => HAS_INTER.store(true, Ordering::Relaxed),
            Err(e) => trace::log(&format!("couldn't load the Inter font: {e}")),
        }
        // Wide enough for four clips in a row, but never larger than the screen.
        let screen = cx.primary_display().map_or(size(px(1920.), px(1080.)), |d| d.bounds().size);
        let room = size(screen.width - px(40.), screen.height - px(80.));
        let mut bounds = Bounds::centered(None, size(px(1120.), px(760.)).min(&room), cx);
        // Demo only, "x,y" or "x,y,w,h": park the window so a stray pointer
        // doesn't hover it while screenshotting, or try another size.
        let place: Vec<f32> = std::env::var("PIROUETTE_DEMO_POS")
            .map(|v| v.split(',').filter_map(|n| n.trim().parse().ok()).collect())
            .unwrap_or_default();
        if let [x, y, ref dims @ ..] = place[..] {
            bounds.origin = gpui::point(px(x), px(y));
            if let [w, h] = *dims {
                bounds.size = size(px(w), px(h));
            }
        }
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Pirouette".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(gpui::point(px(-200.), px(-200.))),
                }),
                window_min_size: Some(size(px(520.), px(520.))),
                app_id: Some("pirouette-ui".into()),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut app = app::PirouetteApp::new(window, cx);
                    if settings {
                        app.show_settings(cx);
                    }
                    app
                })
            },
        );
        if opened.is_err() {
            cx.quit();
            return;
        }
        // Closing the window ends the process: no UI memory while it's closed.
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
