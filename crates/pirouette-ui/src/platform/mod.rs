//! OS integration. Everything Windows-specific lives in `windows.rs`; the
//! other OSes get harmless stand-ins so the UI can be developed on a Mac.
#[cfg(not(windows))]
mod other;
#[cfg(windows)]
mod windows;

#[cfg(not(windows))]
pub use other::*;
#[cfg(windows)]
pub use windows::*;
