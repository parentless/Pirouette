#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// The `nostd` feature drops Rust's std (and, in build-small.ps1, the C
// runtime too): see rt.rs. Default builds and tests use std as usual; the
// code goes through rt's small wrappers either way.
#![cfg_attr(all(feature = "nostd", not(test)), no_std, no_main)]

// Without std, format!/vec! come from alloc.
#[cfg_attr(all(feature = "nostd", not(test)), macro_use)]
extern crate alloc;

mod admin;
mod app;
mod audio;
mod capture;
mod clock;
mod config;
mod cursor;
mod detect;
mod dib;
mod encoder;
mod follow;
mod games;
mod hotkeys;
mod icon;
mod line;
mod logging;
mod memory;
mod mux;
mod overlay;
mod pacing;
mod pick;
mod picture;
mod pipeline;
mod prelude;
mod record;
mod ring;
mod rt;
mod select;
mod settings;
mod shot;
mod sides;
mod spill;
mod status;
mod still;
mod theme;
mod trouble;
mod util;

use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{CreateMutexW, ExitProcess};
use windows::Win32::UI::Controls::{ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::core::w;

use config::Config;

/// CI sets PIROUETTE_VERSION to the release being built (Cargo.toml's
/// version isn't bumped for every automatic release).
pub const VERSION: &str = match option_env!("PIROUETTE_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// Whether this build has the window.
pub const HAS_WINDOW: bool = cfg!(all(feature = "window", not(feature = "nostd")));

/// What the window can't do by itself, lent to it by the recorder's code. It
/// runs in the window's process, so it also works while the recorder doesn't.
#[cfg(all(feature = "window", not(feature = "nostd")))]
fn run_window() {
    // The audio lists use COM, on whichever thread the window asks from.
    fn init_com() {
        use windows::Win32::System::Com::COINIT_MULTITHREADED;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }
    fn devices() -> pirouette_ui::Devices {
        init_com();
        // For looking at the encoders.
        let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
        let list = |v: Vec<audio::DeviceInfo>| v.into_iter().map(|d| (d.id, d.name)).collect();
        let devices = pirouette_ui::Devices {
            displays: capture::list_monitors()
                .into_iter()
                .map(|m| {
                    // The part that matters first: long names get cut short.
                    let (name, primary) = m.name.split_once(" (").unwrap_or((&m.name, ""));
                    let main = if primary.is_empty() { "" } else { " (main)" };
                    format!("{name}, {}x{}{main}", m.width, m.height)
                })
                .collect(),
            outputs: list(audio::list_outputs()),
            microphones: list(audio::list_microphones()),
            app_capture: audio::app_capture_supported(),
            hevc_encoder: capture::hevc_supported(),
        };
        let _ = unsafe { MFShutdown() };
        devices
    }
    fn apps_with_audio() -> Vec<String> {
        init_com();
        audio::apps_with_audio()
    }
    pirouette_ui::run(pirouette_ui::Recorder {
        set_autostart: util::set_autostart,
        set_admin_games: |on| {
            init_com();
            admin::set(on)
        },
        devices,
        apps_with_audio,
        running_apps: || util::processes().into_iter().map(|p| p.exe).collect(),
        hotkey_name: util::hotkey_name,
        play_sound: util::play_saved_sound,
        copy_picture: shot::copy,
    });
}

/// Launched while the recorder is already running: bring up the window.
#[cfg(all(feature = "window", not(feature = "nostd")))]
fn launched_again() {
    run_window();
}

/// Without a window, the running recorder shows its settings.
#[cfg(not(all(feature = "window", not(feature = "nostd"))))]
fn launched_again() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    unsafe {
        if let Ok(hwnd) = FindWindowW(app::WINDOW_CLASS, None) {
            // Pick up a config.toml that changed on disk, then show it.
            let _ = PostMessageW(Some(hwnd), app::reload_config_message(), WPARAM(0), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), app::show_settings_message(), WPARAM(0), LPARAM(0));
        }
    }
}

fn main() {
    // The helper for games that run as administrator, or setting it up.
    if let Some(code) = admin::handle_command_line(&util::command_line()) {
        unsafe { ExitProcess(code) };
    }
    // `pirouette.exe --ui` is the window (opened by the recorder). It is the same
    // exe, so there is a single download, but a separate process so the
    // recorder stays tiny while the window is closed.
    #[cfg(all(feature = "window", not(feature = "nostd")))]
    if std::env::args().any(|a| a == "--ui") {
        run_window();
        return;
    }
    unsafe {
        // The manifest already sets this; harmless if it fails.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Single instance. The handle stays open for as long as this runs.
        let mutex = CreateMutexW(None, true, w!("Local\\Pirouette.SingleInstance"));
        // Denied is what a recorder running as administrator answers.
        if [ERROR_ALREADY_EXISTS, ERROR_ACCESS_DENIED].contains(&GetLastError()) {
            // Held on to, it would outlive the recorder and keep it from
            // starting again while the window below is open.
            if let Ok(m) = mutex {
                let _ = CloseHandle(m);
            }
            if !util::launched_at_login() {
                launched_again();
            }
            return;
        }

        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
            log!("Media Foundation unavailable: {e}");
            return;
        }
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        });

        let dir = Config::dir();
        let _ = rt::fs::create_dir_all(&dir);
        // Users coming from Bufferless keep their settings.
        let migrated = Config::migrate_legacy();
        let first_run = !rt::fs::exists(&rt::path::join(&dir, "config.toml"));
        clock::uptime(); // starts counting
        logging::init(&rt::path::join(&dir, "pirouette.log"));
        log!("pirouette {VERSION} starting");
        if migrated {
            log!("copied the Bufferless config into {dir}");
        }

        app::run(first_run);

        let _ = MFShutdown();
        log!("bye");
    }
}
