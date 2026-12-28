//! Stand-ins for non-Windows development builds.
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn single_instance() -> bool {
    true
}

pub fn show_running_window() {}

pub fn reduced_motion() -> bool {
    false
}

pub fn open_default(path: &Path) -> Result<(), String> {
    Command::new("open").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Open one of Windows' own settings pages.
pub fn open_system(_file: &str, _args: &str) -> Result<(), String> {
    Err("This opens Windows' settings".into())
}

pub fn reveal(path: &Path) -> Result<(), String> {
    Command::new("open").arg("-R").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Ok(true) = moved to the Recycle Bin, Ok(false) = deleted for good.
pub fn trash(path: &Path) -> Result<bool, String> {
    std::fs::remove_file(path).map(|_| false).map_err(|e| e.to_string())
}

/// Only Windows has one whose files say where they came from.
pub fn recycle_bin(_folder: &Path) -> Option<PathBuf> {
    None
}

pub fn recycle_bin_changed(_bin: &Path) {}

pub fn copy_file(_path: &Path) -> Result<(), String> {
    Err("Copying files to the clipboard is Windows only".into())
}

/// Always, so the demo's sidebar works.
pub fn recorder_running() -> bool {
    true
}

pub fn notify_reload() {}

pub fn ask_for_settings() {}

pub fn on_ask_for_settings(_: impl Fn() + Send + 'static) {}

pub fn pause_hotkeys(_: bool) {}

/// The window's own key events are used instead.
pub fn grab_keys(_: impl Fn(crate::hotkey::Press) + 'static) {}

pub fn release_keys() {}

pub const HAS_RECYCLE_BIN: bool = false;

/// Updating swaps in a Windows exe; here the check works but installing doesn't.
pub const CAN_UPDATE: bool = false;

pub fn curl() -> Command {
    Command::new("curl")
}

pub fn restart(_exe: &Path) -> Result<(), String> {
    Err("Installing updates only works on Windows".into())
}
