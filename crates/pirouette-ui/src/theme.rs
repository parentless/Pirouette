//! Colours: near-black neutral surfaces with a dark-green accent.
use gpui::{Rgba, rgb, rgba};

pub const BG: u32 = 0x040405;
pub const PANEL: u32 = 0x090a0b;
pub const RAISE: u32 = 0x0f1011;
pub const LINE: u32 = 0x0a0b0d;
/// 1px frame around the whole window.
pub const FRAME: u32 = 0x0f1013;
/// Info boxes (editor numbers, clip cards): lighter than the panels.
pub const BOX: u32 = 0x17181c;
pub const BOX_EDGE: u32 = 0x25272c;
/// Clip cards in the list: between the panel and the editor info boxes.
pub const CARD: u32 = 0x0c0d0f;
pub const CARD_EDGE: u32 = 0x1a1c20;
pub const EDGE: u32 = 0x0f1013;
pub const HOVER_EDGE: u32 = 0x2a2c31;
/// Grey lines inside floating menus (separators, outline).
pub const MENU_LINE: u32 = 0x2a2c31;
pub const GREEN: u32 = 0x1f7a45;
/// Selected chip / segment: lighter grey gradient.
pub const SEL_TOP: u32 = 0x3a3d44;
pub const SEL_BOTTOM: u32 = 0x26282d;
pub const SEL_PRESS: u32 = 0x202226;
pub const SEL_EDGE: u32 = 0x4a4d55;
/// Outline of the selected clip card: a lighter grey.
pub const SELECTED_EDGE: u32 = 0x4a4d55;
/// Trim selection in the editor: greys only.
pub const TRIM_EDGE: u32 = 0xb4b8c0;
pub const TRIM_HANDLE: u32 = 0x5a5e68;
pub const TRIM_HANDLE_HI: u32 = 0x8a8f98;
pub const GREEN_HI: u32 = 0x3fb871;
pub const TEXT: u32 = 0xe9ebee;
pub const DIM: u32 = 0x8a8f98;
pub const OK: u32 = 0x4ade80;
pub const DANGER: u32 = 0xf87171;
pub const WARN: u32 = 0xfb923c;
/// Flat grey behind a clip with no thumbnail yet (or none at all).
pub const PLACEHOLDER: u32 = 0x202226;
pub const SWITCH_OFF: u32 = 0x1a1b1e;

pub fn c(v: u32) -> Rgba {
    rgb(v)
}

/// 0xRRGGBB plus an alpha 0..=255.
pub fn ca(v: u32, alpha: u8) -> Rgba {
    rgba((v << 8) | alpha as u32)
}


