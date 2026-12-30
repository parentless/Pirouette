//! Pirouette's clip library. Pure Rust (std only), no Windows APIs, so everything
//! here is unit-testable on any OS. THE PUBLIC API BELOW IS A CONTRACT: the UI
//! crate is written against these signatures while the bodies are filled in.
//! Keep signatures stable; add things freely.

pub mod clips;
pub mod discord;
pub mod mp4;
pub mod recycled;
pub mod settings;
pub mod shots;
pub mod sound;

pub use clips::ClipInfo;
pub use mp4::{Probe, TrimRange};
