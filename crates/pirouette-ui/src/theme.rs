//! Colours of the "dither" design: warm near-black surfaces with a red accent.
use gpui::{Rgba, rgb, rgba};

/// Sidebar.
pub const SIDE: u32 = 0x090506;
/// Main area and footer.
pub const MAIN: u32 = 0x0e080a;
/// Search box, segmented control, empty thumbnail.
pub const FIELD: u32 = 0x1a1114;
/// Field outlines and the 1px window frame.
pub const EDGE: u32 = 0x2a1f22;
/// Footer and settings separators.
pub const LINE: u32 = 0x251c1e;
pub const TEXT: u32 = 0xf6eeec;
pub const SOFT: u32 = 0xb9adaa;
pub const DIM: u32 = 0x918381;
/// Bars, trim handles, selected outline, caret, status dot.
pub const RED: u32 = 0xf14d58;
/// Red button dither: on, off, far.
pub const GO: u32 = 0x9a2f3e;
pub const GO2: u32 = 0x641f2b;
pub const GO3: u32 = 0x3f141c;
/// Selected row dither: on, off, far.
pub const SEL: u32 = 0x45151d;
pub const SEL2: u32 = 0x260c12;
pub const SEL3: u32 = 0x170a0d;
/// Icon tile, its dots and outline.
pub const TILE: u32 = 0x46181b;
pub const TILE_DOT: u32 = 0x3a1217;
pub const TILE_EDGE: u32 = 0x5a363b;
/// Main grey button: rest, hover, pressed.
pub const BTN: u32 = 0x332b29;
pub const BTN_HOVER: u32 = 0x443a37;
pub const BTN_PRESS: u32 = 0x2a2321;
/// Quiet button: rest, hover, pressed.
pub const BTN2: u32 = 0x241b1c;
pub const BTN2_HOVER: u32 = 0x352a2b;
pub const BTN2_PRESS: u32 = 0x1c1415;
/// Sound: its loud tips, and one that's off.
pub const TIP: u32 = 0xa83c46;
pub const HUSHED: u32 = 0x3c3230;
/// The empty part of a volume slider.
pub const GROOVE: u32 = 0x3a2e2d;
/// Checkered part of bars.
pub const TRACK: u32 = 0x5f5250;
/// Context menu and toast.
pub const MENU: u32 = 0x181012;
pub const MENU_EDGE: u32 = 0x3a2a2d;
/// Key caps.
pub const KBD: u32 = 0x251b1c;
/// Delete and errors.
pub const DANGER: u32 = 0xff7b83;
/// Audio problem.
pub const WARN: u32 = 0xfb923c;

pub fn c(v: u32) -> Rgba {
    rgb(v)
}

/// 0xRRGGBB plus an alpha 0..=255.
pub fn ca(v: u32, alpha: u8) -> Rgba {
    rgba((v << 8) | alpha as u32)
}
