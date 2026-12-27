#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// The `nostd` feature drops Rust's std (and, in build-small.ps1, the C
// runtime too): see rt.rs. Default builds and tests use std as usual; the
// code goes through rt's small wrappers either way.
#![cfg_attr(all(feature = "nostd", not(test)), no_std, no_main)]

// Without std, format!/vec! come from alloc.
#[cfg_attr(all(feature = "nostd", not(test)), macro_use)]
extern crate alloc;

mod app;
mod audio;
mod capture;
mod clock;
mod config;
mod cursor;
mod encoder;
mod icon;
mod logging;
mod mux;
mod pacing;
mod pipeline;
mod prelude;
mod record;
mod ring;
mod rt;
mod settings;
mod status;
mod theme;
mod util;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, WPARAM};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::{ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
use windows::core::w;

use config::Config;

/// CI sets PIROUETTE_VERSION to the release being built (Cargo.toml's
/// version isn't bumped for every automatic release).
pub const VERSION: &str = match option_env!("PIROUETTE_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

fn main() {
    // `pirouette.exe --ui` is the window (started from the tray). It is the same
    // exe, so there is a single download, but a separate process so the
    // recorder stays tiny while the window is closed.
    #[cfg(all(feature = "window", not(feature = "nostd")))]
    if std::env::args().any(|a| a == "--ui") {
        pirouette_ui::run(util::set_autostart);
        return;
    }
    unsafe {
        // The manifest already sets this; harmless if it fails.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Single instance: a second launch just opens the running one's settings window.
        let _mutex = CreateMutexW(None, true, w!("Local\\Pirouette.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(hwnd) = FindWindowW(app::WINDOW_CLASS, None) {
                // Pick up a config.toml that changed on disk, then show it.
                let _ = PostMessageW(Some(hwnd), app::reload_config_message(), WPARAM(0), LPARAM(0));
                let _ = PostMessageW(Some(hwnd), app::show_settings_message(), WPARAM(0), LPARAM(0));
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
