//! Messages that background threads send to the UI.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use pirouette_core::clips::ClipInfo;
use pirouette_core::mp4::Probe;
use pirouette_core::recycled::Deleted;
use pirouette_core::settings::RecorderStatus;
use gpui::RenderImage;

use crate::backend::Bin;
use crate::editor::Plan;
use crate::hotkey::Press;
use crate::recorder::{Devices, Hevc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveKind {
    Copy,
    Replace,
    Discord,
}

pub struct Finished {
    pub path: PathBuf,
    pub size: u64,
    /// Nothing had to be encoded again.
    pub lossless: bool,
    /// Whether the new file made it onto the clipboard (or why not).
    pub copied: Result<(), String>,
}

pub enum Msg {
    Scanned { folder: PathBuf, clips: Vec<ClipInfo> },
    Shots { folder: PathBuf, shots: Vec<ClipInfo> },
    /// What's in the Recycle Bin.
    Bin { ver: u64, bin: Bin },
    /// Clips or screenshots were deleted. Those in `undo` are in the Recycle Bin.
    Trashed { paths: HashSet<PathBuf>, undo: Vec<Deleted>, errors: Vec<String> },
    /// Clips or screenshots are back from the Recycle Bin (or why not).
    Restored(Vec<Result<PathBuf, String>>),
    Status(Option<RecorderStatus>),
    UpdateChecked(Result<Option<String>, String>),
    UpdateInstalled(Result<PathBuf, String>),
    /// The new version is running (or why it couldn't be started).
    Restarted(Result<(), String>),
    Thumb { path: PathBuf, img: Option<Arc<RenderImage>> },
    Toast { text: String, error: bool },
    /// The tray's "Settings" was picked while this window was open.
    ShowSettings,
    Devices(Devices),
    Hevc(Hevc),
    /// Hotkeys work in games that run as administrator, or no longer do (or why
    /// that couldn't be changed).
    AdminGames(Result<bool, String>),
    /// Apps that have sound open.
    Apps(Vec<String>),
    /// Everything that's running, as lowercase exe names.
    Running(HashSet<String>),
    /// A key, while a new hotkey is being recorded.
    Key(Press),
    Progress { key: PathBuf, p: f32, note: Option<String> },
    CompressDone { key: PathBuf, result: Result<Finished, String> },
    /// A new hero picture; the `steps` frames of its dissolve follow one by one.
    Hero { ver: u64, missing: bool, steps: u32, frames: Receiver<crate::hero::HeroFrame> },
    EditorProbe { ver: u64, result: Result<Probe, String> },
    EditorFrame { ver: u64, img: Arc<RenderImage> },
    /// The preview can't go on; a toast says why.
    EditorFailed { ver: u64 },
    EditorStrip { ver: u64, i: usize, img: Arc<RenderImage> },
    EditorEstimate { ver: u64, plan: Plan, size: u64 },
    /// How loud an audio track is over the whole clip; more may follow.
    EditorPeaks { ver: u64, track: usize, peaks: Arc<Vec<f32>> },
    /// A screenshot, as large as it's shown while drawing on it.
    Picture { ver: u64, result: Result<Arc<RenderImage>, String> },
    DrawingSaved { ver: u64, kind: SaveKind, result: Result<PathBuf, String> },
    EditorSaved { ver: u64, kind: SaveKind, result: Result<PathBuf, String> },
}
