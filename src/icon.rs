//! The Pirouette icon: the window's pixel logo (three frames, the front one
//! with a play triangle) on a dark tile with a red glow. Drawn cell by cell in
//! software, and shared by build.rs, which bakes the exe icon, and the app,
//! which draws the tray icon at runtime.
//!
//! Cells are always whole pixels. Rather than stretching one drawing, each size
//! gets a tile of as many cells as fit, with the mark that fills it best: the
//! full logo, cell for cell as in the window (`logo_grid` in pirouette-ui), or
//! one of two simpler ones for the tray.

// Self-contained (no crate imports): build.rs includes this file too.
use alloc::{vec, vec::Vec};

type Cell = Option<u32>;

const FRONT: u32 = 0xfff6f3;
const PLAY: u32 = 0x2a0c11;
const MID: u32 = 0xf14d58;
const MID_LIGHT: u32 = 0xf7b9b8;
const BACK: u32 = 0xb23340;
const RIM: u32 = 0x50282f;
/// The tile, from the glow in its corner outwards.
const GLOW: u32 = 0x5a1b26;
const GLOW_FAR: u32 = 0x35121b;
const TILE: u32 = 0x170c0f;
const RECORDING: u32 = 0xff3242;

/// x, y, width, height in cells.
type Rect = [usize; 4];

struct Mark {
    size: (usize, usize),
    /// Back, middle, front. A gap of one cell is kept around the nearer ones.
    frames: [Rect; 3],
    triangle: &'static [Rect],
}

const LOGO: Mark = Mark {
    size: (20, 18),
    frames: [[8, 0, 12, 9], [4, 4, 12, 9], [0, 8, 12, 10]],
    triangle: &[[4, 10, 1, 6], [5, 11, 2, 4], [7, 12, 1, 2]],
};
const MEDIUM: Mark = Mark {
    size: (14, 14),
    frames: [[4, 0, 10, 8], [2, 3, 10, 8], [0, 6, 10, 8]],
    triangle: &[[4, 7, 1, 6], [5, 8, 1, 4], [6, 9, 1, 2]],
};
const SMALL: Mark = Mark {
    size: (12, 12),
    frames: [[4, 0, 8, 6], [2, 3, 8, 6], [0, 6, 8, 6]],
    triangle: &[[3, 7, 1, 4], [4, 8, 1, 2]],
};

/// How far the tile's corners are cut, row by row.
fn corner(n: usize) -> &'static [usize] {
    match n {
        0..20 => &[2, 1],
        20..24 => &[3, 1, 1],
        24..28 => &[4, 2, 1, 1],
        _ => &[5, 3, 2, 1, 1],
    }
}

/// Cells per side, and pixels per cell, of an icon `size` pixels wide.
fn grid(size: usize) -> (usize, usize) {
    let scale = match size {
        0..32 => 1,
        32..48 => 2,
        _ => (size + 14) / 28,
    };
    ((size / scale).min(32), scale)
}

/// Threshold of the 8x8 Bayer dither at a cell, strictly inside 0..1.
fn bay(x: usize, y: usize) -> f32 {
    let (mut v, mut bit) = (0, 4);
    // The finest pattern counts most: interleave x^y and y, lowest bit first.
    for i in 0..3 {
        let (x, y) = (x >> i & 1, y >> i & 1);
        v += ((x ^ y) * 2 + y) * bit * bit;
        bit /= 2;
    }
    (v as f32 + 0.5) / 64.0
}

/// `f32::sqrt` needs std: bit-trick estimate plus Newton steps.
fn sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut g = f32::from_bits((x.to_bits() >> 1) + 0x1fbd_1df5);
    for _ in 0..4 {
        g = 0.5 * (g + x / g);
    }
    g
}

/// The tile with the mark on it, `n` x `n` cells.
fn cells(n: usize) -> Vec<Cell> {
    let mut g = vec![None; n * n];
    let cut = |y: usize| corner(n).get(y.min(n - 1 - y)).copied().unwrap_or(0);
    let inside = |x: usize, y: usize| x < n && y < n && x >= cut(y) && x < n - cut(y);
    let tile = |x: usize, y: usize| {
        // Wrapping makes "left of 0" land outside too.
        let rim = [(1, 0), (usize::MAX, 0), (0, 1), (0, usize::MAX)]
            .iter()
            .any(|&(dx, dy)| !inside(x.wrapping_add(dx), y.wrapping_add(dy)));
        if rim {
            return RIM;
        }
        // Brightest just outside the bottom left corner. Dots only where one
        // tone turns into the next.
        let (u, v) = (x as f32 / (n - 1) as f32 - 0.05, y as f32 / (n - 1) as f32 - 1.05);
        let glow = 1.12 - 1.05 * sqrt(u * u + v * v) - 0.26 * (bay(x, y) - 0.5);
        if glow > 0.80 {
            GLOW
        } else if glow > 0.46 {
            GLOW_FAR
        } else {
            TILE
        }
    };
    for y in 0..n {
        for x in 0..n {
            if inside(x, y) {
                g[y * n + x] = Some(tile(x, y));
            }
        }
    }

    let mark = match n {
        0..20 => SMALL,
        20..24 => MEDIUM,
        _ => LOGO,
    };
    let (ox, oy) = ((n - mark.size.0) / 2, (n - mark.size.1) / 2);
    for (depth, [a, b, w, h]) in mark.frames.into_iter().enumerate() {
        // Back to bare tile first, one cell further out.
        if depth > 0 {
            for y in b - 1..(b + h + 1).min(mark.size.1) {
                for x in a.saturating_sub(1)..(a + w + 1).min(mark.size.0) {
                    g[(oy + y) * n + ox + x] = Some(tile(ox + x, oy + y));
                }
            }
        }
        for j in 0..h {
            for i in 0..w {
                if (i == 0 || i == w - 1) && (j == 0 || j == h - 1) {
                    continue;
                }
                let (x, y) = (a + i, b + j);
                g[(oy + y) * n + ox + x] = Some(match depth {
                    0 => BACK,
                    1 if (i as f32 / w as f32 + j as f32 / h as f32) / 2.0 > 0.36 + 0.4 * bay(x, y) => MID,
                    1 => MID_LIGHT,
                    _ => FRONT,
                });
            }
        }
    }
    for &[a, b, w, h] in mark.triangle {
        for y in b..b + h {
            for x in a..a + w {
                g[(oy + y) * n + ox + x] = Some(PLAY);
            }
        }
    }
    g
}

/// Straight-alpha RGBA8, `size` x `size`, with any pixels left over as margin.
fn paint(size: u32, opacity: f32, edit: impl Fn(&mut [Cell], usize)) -> Vec<u8> {
    let size = size.max(16) as usize;
    let (n, scale) = grid(size);
    let mut g = cells(n);
    edit(&mut g, n);
    let margin = (size - n * scale) / 2;
    let mut out = vec![0; size * size * 4];
    for (i, px) in out.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % size, i / size);
        if x < margin || y < margin {
            continue;
        }
        let (x, y) = ((x - margin) / scale, (y - margin) / scale);
        if x < n && y < n {
            if let Some(c) = g[y * n + x] {
                px.copy_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8, (255.0 * opacity) as u8]);
            }
        }
    }
    out
}

/// The app icon.
pub fn tile(size: u32) -> Vec<u8> {
    paint(size, 1.0, |_, _| {})
}

/// The tray icon. `opacity` below 1.0 fades it (used when there's an error).
pub fn tray(size: u32, opacity: f32) -> Vec<u8> {
    paint(size, opacity, |_, _| {})
}

/// The tray icon with a red dot in the corner, shown while recording.
pub fn tray_recording(size: u32) -> Vec<u8> {
    paint(size, 1.0, |g, n| {
        // In half cells, so the dot is an even number of cells wide.
        let r = (n * 3 / 8) as i32;
        let middle = 2 * n as i32 - r;
        for y in 0..n {
            for x in 0..n {
                let (dx, dy) = (2 * x as i32 + 1 - middle, 2 * y as i32 + 1 - middle);
                let d2 = dx * dx + dy * dy;
                if d2 <= r * r {
                    g[y * n + x] = Some(RECORDING);
                } else if d2 <= (r + 2) * (r + 2) {
                    // A clear ring keeps it apart from the frames.
                    g[y * n + x] = None;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    fn count(img: &[u8], colour: u32) -> usize {
        let want = [(colour >> 16) as u8, (colour >> 8) as u8, colour as u8];
        img.chunks_exact(4).filter(|p| p[3] == 255 && p[..3] == want).count()
    }

    #[test]
    fn every_size_shows_the_whole_mark() {
        for size in 16..=256 {
            let img = tile(size);
            assert_eq!(img.len(), (size * size * 4) as usize);
            assert_eq!(px(&img, size, 0, 0)[3], 0, "corner is transparent at {size}");
            assert_eq!(px(&img, size, size / 2, size / 2)[3], 255, "centre is opaque at {size}");
            // Nearly fills the image, and nothing is cut off or left out.
            let (n, scale) = grid(size as usize);
            assert!(n * scale + 1 + size as usize / 10 >= size as usize, "{n} x {scale} at {size}");
            let area = (size * size) as usize;
            assert!(count(&img, FRONT) * 12 > area, "front frame at {size}");
            for colour in [PLAY, MID, MID_LIGHT, BACK, RIM, GLOW, GLOW_FAR, TILE] {
                assert!(count(&img, colour) > 0, "{colour:06x} at {size}");
            }
        }
    }

    #[test]
    fn dither_is_the_classic_order() {
        let row = |y| -> Vec<u32> { (0..8).map(|x| (bay(x, y) * 64.0 - 0.5) as u32).collect() };
        assert_eq!(row(0), [0, 32, 8, 40, 2, 34, 10, 42]);
        assert_eq!(row(1), [48, 16, 56, 24, 50, 18, 58, 26]);
        assert_eq!(row(7), [63, 31, 55, 23, 61, 29, 53, 21]);
    }

    #[test]
    fn errors_fade_the_tray_icon() {
        for size in [16, 20, 24, 32] {
            assert_eq!(tray(size, 1.0), tile(size));
            assert_eq!(px(&tray(size, 0.4), size, size / 2, size / 2)[3], 102);
        }
    }

    #[test]
    fn recording_tray_has_a_red_dot() {
        for size in [16, 20, 24, 32, 40] {
            let img = tray_recording(size);
            let at = size * 13 / 16;
            assert_eq!(px(&img, size, at, at), [0xff, 0x32, 0x42, 255], "{size}");
            // Still recognisable, with a clear ring in between.
            assert!(count(&img, FRONT) * 10 > (size * size) as usize, "{size}");
            assert!(img.chunks_exact(4).filter(|p| p[3] == 0).count() > (size * size / 16) as usize);
        }
    }

    #[test]
    fn sqrt_is_close() {
        for x in [0.0f32, 0.25, 1.0, 2.0, 100.0, 4000.0] {
            let want = (x as f64).sqrt() as f32;
            assert!((sqrt(x) - want).abs() < 1e-3, "{x}");
        }
    }

    /// Set PIROUETTE_ICON_DUMP=<dir> to write the icons as .pam files (RGBA,
    /// `magick x.pam x.png` converts them) for looking at.
    #[test]
    fn dump_icons_for_inspection() {
        let Some(dir) = std::env::var_os("PIROUETTE_ICON_DUMP") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: String, size: u32, rgba: Vec<u8>| {
            let mut data = std::format!("P7\nWIDTH {size}\nHEIGHT {size}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n").into_bytes();
            data.extend_from_slice(&rgba);
            std::fs::write(dir.join(name), data).unwrap();
        };
        for size in [16, 20, 24, 32, 40, 48, 64, 256] {
            write(std::format!("tile-{size}.pam"), size, tile(size));
            write(std::format!("tray-faded-{size}.pam"), size, tray(size, 0.4));
            write(std::format!("tray-rec-{size}.pam"), size, tray_recording(size));
        }
    }
}
