//! Colours: near-black neutral surfaces with a dark-green accent.
use gpui::{Hsla, Rgba, rgb, rgba};

pub const BG: u32 = 0x040405;
pub const PANEL: u32 = 0x090a0b;
pub const RAISE: u32 = 0x0f1011;
pub const LINE: u32 = 0x111214;
pub const EDGE: u32 = 0x18191c;
pub const HOVER_EDGE: u32 = 0x2e3036;
pub const GREEN: u32 = 0x1f7a45;
pub const GREEN_HI: u32 = 0x3fb871;
pub const GREEN_HOVER: u32 = 0x279055;
pub const TEXT: u32 = 0xe9ebee;
pub const DIM: u32 = 0x8a8f98;
pub const OK: u32 = 0x4ade80;
pub const DANGER: u32 = 0xf87171;
pub const WARN: u32 = 0xfb923c;
pub const SWITCH_OFF: u32 = 0x1a1b1e;

pub fn c(v: u32) -> Rgba {
    rgb(v)
}

/// 0xRRGGBB plus an alpha 0..=255.
pub fn ca(v: u32, alpha: u8) -> Rgba {
    rgba((v << 8) | alpha as u32)
}

pub fn hsla(v: u32) -> Hsla {
    rgb(v).into()
}

/// Placeholder gradient for a clip with no thumbnail yet, stable per game.
pub fn game_gradient(game: &str) -> (u32, u32) {
    const PAIRS: [(u32, u32); 7] = [
        (0x2b2f3a, 0x4b5670),
        (0x14283b, 0x1f5a7a),
        (0x3b1424, 0x7a1f4a),
        (0x143b22, 0x1f7a45),
        (0x2a2a2a, 0x555555),
        (0x2a143b, 0x5a1f7a),
        (0x3b2a14, 0x7a5a1f),
    ];
    let mut h: u32 = 2166136261;
    for b in game.to_lowercase().bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    PAIRS[(h as usize) % PAIRS.len()]
}
