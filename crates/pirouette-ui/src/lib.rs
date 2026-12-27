//! Pirouette's window (clips, trim editor, settings), built on GPUI.
//! The recorder starts it as `pirouette.exe --ui` from the tray's "Open
//! Pirouette"; closing the window ends that process, so the window costs no
//! memory while it is closed.
mod anim;
mod app;
mod backend;
#[allow(dead_code)]
mod dither;
mod editor;
mod fmt;
#[allow(dead_code)]
mod gfx;
#[allow(dead_code)]
mod icons;
mod jobs;
mod library;
mod msg;
mod platform;
mod squeeze;
mod theme;
mod timeline;
mod trace;
mod view;
mod view_clips;
mod view_editor;
mod view_settings;
#[allow(dead_code)]
mod widgets;

use gpui::{App, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};

/// Runs the window until it is closed.
pub fn run() {
    if !platform::single_instance() {
        return;
    }
    backend::init();
    trace::init();
    anim::set_reduced_motion(platform::reduced_motion());

    Application::new().run(|cx: &mut App| {
        let mut bounds = Bounds::centered(None, size(px(760.), px(740.)), cx);
        // Demo only: park the window at x,y so a stray pointer doesn't hover it while screenshotting.
        if let Some((x, y)) = std::env::var("PIROUETTE_DEMO_POS").ok().and_then(|v| {
            let (a, b) = v.split_once(',')?;
            Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?))
        }) {
            bounds.origin = gpui::point(px(x), px(y));
        }
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Pirouette".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(gpui::point(px(-200.), px(-200.))),
                }),
                window_min_size: Some(size(px(520.), px(480.))),
                app_id: Some("pirouette-ui".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| app::PirouetteApp::new(window, cx)),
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
