//! Colours of the "dither" design: warm near-black surfaces with a red accent.
//! They're all written down in red. With another accent picked in the settings,
//! [`tint`] turns each one, at the last moment, into its likeness in that colour.
use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};

use gpui::{Rgba, rgb, rgba};

/// Sidebar.
pub const SIDE: u32 = 0x090506;
/// Main area and footer.
pub const MAIN: u32 = 0x0e080a;
/// Search box, segmented control, empty thumbnail.
pub const FIELD: u32 = 0x1a1114;
/// Field outlines and the 1px window frame.
pub const EDGE: u32 = 0x2a1f22;
/// Footer separator.
pub const LINE: u32 = 0x251c1e;
pub const TEXT: u32 = 0xf6eeec;
pub const SOFT: u32 = 0xb9adaa;
pub const DIM: u32 = 0x918381;
/// Bars, trim handles, selected outline, caret, status dot.
pub const RED: u32 = 0xf14d58;
/// A trim handle under the pointer.
pub const RED_HOVER: u32 = 0xff6b74;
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
/// Card with settings: surface, outline, and the lines between its rows.
pub const CARD: u32 = 0x181013;
pub const CARD_EDGE: u32 = 0x2f2226;
pub const CARD_LINE: u32 = 0x281d20;
/// Context menu and toast.
pub const MENU: u32 = 0x181012;
pub const MENU_EDGE: u32 = 0x3a2a2d;
/// Key caps.
pub const KBD: u32 = 0x251b1c;
/// Delete and errors.
pub const DANGER: u32 = 0xff7b83;
/// Audio problem.
pub const WARN: u32 = 0xfb923c;
/// The window's close button under the pointer, as everywhere on Windows.
pub const CLOSE: u32 = 0xc42b3a;

/// The colour of the whole window, picked in the settings.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Accent {
    Red,
    Amber,
    Green,
    Blue,
    Purple,
    Pink,
    Grey,
}

impl Accent {
    pub const ALL: [Accent; 7] =
        [Accent::Red, Accent::Amber, Accent::Green, Accent::Blue, Accent::Purple, Accent::Pink, Accent::Grey];

    /// Its value in config.toml.
    pub fn key(self) -> &'static str {
        pirouette_core::settings::ACCENTS[self as usize]
    }

    pub fn name(self) -> &'static str {
        ["Red", "Amber", "Green", "Blue", "Purple", "Pink", "Grey"][self as usize]
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|a| a.key() == key).unwrap_or(Accent::Red)
    }

    /// Hue in degrees, how much of the red's strength it has, and how much
    /// lighter the accent itself is: some colours look dull as dark as the red.
    fn recipe(self) -> (f32, f32, f32) {
        match self {
            Accent::Red => (0.0, 1.0, 0.0),
            Accent::Amber => (75.0, 0.85, 0.12),
            Accent::Green => (150.0, 0.8, 0.08),
            Accent::Blue => (256.0, 0.95, 0.03),
            Accent::Purple => (298.0, 1.0, 0.02),
            Accent::Pink => (350.0, 0.95, 0.05),
            Accent::Grey => (0.0, 0.0, 0.16),
        }
    }
}

static ACCENT: AtomicU8 = AtomicU8::new(0);

pub fn accent() -> Accent {
    Accent::ALL[ACCENT.load(Ordering::Relaxed) as usize]
}

/// Whether that's a change.
pub fn set_accent(accent: Accent) -> bool {
    ACCENT.swap(accent as u8, Ordering::Relaxed) != accent as u8
}

/// A red-theme colour as it is in the picked one.
pub fn tint(v: u32) -> u32 {
    const SLOTS: usize = 128;
    thread_local! {
        /// The answers so far; the same few dozen colours come back all the time.
        static KNOWN: [Cell<(u32, u8, u32)>; SLOTS] = const { [const { Cell::new((0, 0, 0)) }; SLOTS] };
    }
    let accent = accent();
    if accent == Accent::Red {
        return v;
    }
    let slot = (v.wrapping_mul(0x9e37_79b1) >> 25) as usize;
    KNOWN.with(|known| {
        let (from, by, to) = known[slot].get();
        if (from, by) == (v, accent as u8) {
            return to;
        }
        let to = shade(v, accent);
        known[slot].set((v, accent as u8, to));
        to
    })
}

/// `v` in another accent: as light as before, in the accent's hue. Warnings and
/// errors keep their colours, which mean something.
pub fn shade(v: u32, accent: Accent) -> u32 {
    if accent == Accent::Red || matches!(v, DANGER | WARN | CLOSE | 0xffffff | 0x000000) {
        return v;
    }
    let (hue, strength, lighter) = accent.recipe();
    let [l, a, b] = to_oklab(v);
    let l = if matches!(v, RED | RED_HOVER) { (l + lighter).min(0.95) } else { l };
    let (sin, cos) = hue.to_radians().sin_cos();
    let mut chroma = a.hypot(b) * strength;
    // Screens can't show every hue as strongly as red.
    loop {
        match from_oklab([l, chroma * cos, chroma * sin]) {
            Some(v) => return v,
            None => chroma *= 0.96,
        }
    }
}

/// OKLab: how light a colour looks, and its hue and strength as a direction.
fn to_oklab(v: u32) -> [f32; 3] {
    let channel = |shift: u32| {
        let x = ((v >> shift) & 0xff) as f32 / 255.0;
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    let (r, g, b) = (channel(16), channel(8), channel(0));
    let l = (0.412_221_47 * r + 0.536_332_54 * g + 0.051_445_99 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// `None` for colours a screen can't show. Greys always work.
fn from_oklab([light, a, b]: [f32; 3]) -> Option<u32> {
    let l = (light + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (light - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (light - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let rgb = [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ];
    let mut v = 0;
    for x in rgb {
        if a.hypot(b) > 0.001 && !(-0.001..=1.001).contains(&x) {
            return None;
        }
        let x = x.clamp(0.0, 1.0);
        let x = if x <= 0.003_130_8 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
        v = v << 8 | (x * 255.0).round() as u32;
    }
    Some(v)
}

pub fn c(v: u32) -> Rgba {
    rgb(tint(v))
}

/// 0xRRGGBB plus an alpha 0..=255.
pub fn ca(v: u32, alpha: u8) -> Rgba {
    rgba((tint(v) << 8) | alpha as u32)
}

/// What `accent` looks like, whichever is picked.
pub fn swatch(accent: Accent) -> Rgba {
    rgb(shade(RED, accent))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG's contrast ratio.
    fn contrast(a: u32, b: u32) -> f32 {
        let light = |v: u32| {
            let x = |shift: u32| (((v >> shift) & 0xff) as f32 / 255.0).powf(2.2);
            0.2126 * x(16) + 0.7152 * x(8) + 0.0722 * x(0) + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn red_stays_as_it_was_drawn() {
        for v in [MAIN, RED, GO, SEL, TEXT, DIM, 0x123456] {
            assert_eq!(shade(v, Accent::Red), v);
            // There and back again.
            let round = from_oklab(to_oklab(v)).unwrap();
            for shift in [0, 8, 16] {
                assert!(((round >> shift) & 0xff).abs_diff((v >> shift) & 0xff) <= 1, "{v:06x} {round:06x}");
            }
        }
    }

    #[test]
    fn every_accent_is_readable() {
        for accent in Accent::ALL {
            let on = |text, back, least: f32| {
                let ratio = contrast(shade(text, accent), shade(back, accent));
                assert!(ratio >= least, "{accent:?}: {text:06x} on {back:06x} is {ratio:.1}");
            };
            on(TEXT, GO, 4.5);
            on(TEXT, SEL, 4.5);
            on(DIM, CARD, 4.5);
            on(DIM, MAIN, 4.5);
            on(RED, MAIN, 4.5);
            on(WARN, MAIN, 4.5);
            on(DANGER, MENU, 4.5);
        }
    }

    #[test]
    fn accents_differ_and_leave_warnings_alone() {
        for (i, a) in Accent::ALL.into_iter().enumerate() {
            assert_eq!((shade(WARN, a), shade(DANGER, a), shade(CLOSE, a)), (WARN, DANGER, CLOSE));
            assert_eq!(Accent::from_key(a.key()), a);
            for b in &Accent::ALL[i + 1..] {
                assert_ne!(shade(RED, a), shade(RED, *b));
            }
        }
        let grey = shade(SEL, Accent::Grey);
        assert_eq!((grey >> 16, (grey >> 8) & 0xff), (grey & 0xff, grey & 0xff));
        assert_eq!(Accent::from_key("plaid"), Accent::Red);
    }
}
