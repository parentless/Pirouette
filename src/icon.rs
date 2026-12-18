//! The Pirouette mark ("Frame Trail": three offset frames with a play triangle on
//! the front one), rasterized in software. Shared by build.rs, which bakes the
//! exe icon, and the app, which draws the tray icon at runtime. Geometry is in
//! a 64x64 space and follows assets/pirouette-icon.svg.
//!
//! Two flavours:
//! * [`tile`]: the full-colour app icon (glows, gloss, rim) for the exe and
//!   large surfaces.
//! * [`tray`] / [`tray_recording`]: a plain gray tile with slightly bolder
//!   frames, which stays legible at 16-32 px.

// Self-contained (no crate imports): build.rs includes this file too.
use alloc::vec::Vec;

/// Premultiplied RGBA.
type Color = [f32; 4];
type Rgb = [f32; 3];

const fn hex(v: u32) -> Rgb {
    [((v >> 16) & 0xff) as f32 / 255.0, ((v >> 8) & 0xff) as f32 / 255.0, (v & 0xff) as f32 / 255.0]
}

const TILE_RADIUS: f32 = 15.0;
const TILE_TOP_LEFT: Rgb = hex(0x40434b);
const TILE_BOTTOM_RIGHT: Rgb = hex(0x121316);
const GLOW_GREEN: Rgb = hex(0x2fbf71);
const GLOW_VIOLET: Rgb = hex(0x7a86ff);
const WHITE: Rgb = [1.0; 3];
const BLACK: Rgb = [0.0; 3];
const RED: Rgb = hex(0xe83b3b);

/// The three frames in the group's local space: (x, y, width, height).
const FRAME_BACK: [f32; 4] = [24.0, 6.0, 34.0, 26.0];
const FRAME_MID: [f32; 4] = [15.0, 16.0, 34.0, 26.0];
const FRAME_FRONT: [f32; 4] = [6.0, 26.0, 34.0, 28.0];
const FRAME_RADIUS: f32 = 6.0;
/// The play triangle on the front frame, local space.
const TRIANGLE: [[f32; 2]; 3] = [[18.0, 34.0], [18.0, 46.0], [29.0, 40.0]];
/// Local-space point that maps to the middle of the tile.
const GROUP_CENTER: [f32; 2] = [32.0, 30.0];

/// How the frames are drawn.
struct FrameStyle {
    /// Local units to tile units.
    scale: f32,
    back: Rgb,
    mid: Rgb,
    front_top: Rgb,
    front_bottom: Rgb,
    triangle: Rgb,
    /// Grows the triangle around its middle (bolder at small sizes).
    triangle_scale: f32,
    shadow_opacity: f32,
}

const FRAMES_COLOR: FrameStyle = FrameStyle {
    scale: 0.7,
    back: hex(0x5d616a),
    mid: hex(0x9a9ea7),
    front_top: hex(0xf4f5f7),
    front_bottom: hex(0xa3a7af),
    triangle: hex(0x1e2024),
    triangle_scale: 1.0,
    shadow_opacity: 0.45,
};

const FRAMES_TRAY: FrameStyle = FrameStyle {
    scale: 0.8,
    back: hex(0x8d919b),
    mid: hex(0xc2c5cc),
    front_top: hex(0xffffff),
    front_bottom: hex(0xe3e5e9),
    triangle: hex(0x16171a),
    triangle_scale: 1.2,
    shadow_opacity: 0.35,
};

/// Samples per pixel along each axis: small icons get more, since they're
/// drawn once and every pixel matters.
fn supersample(size: u32) -> u32 {
    if size <= 64 { 8 } else { 4 }
}

/// `f32::round` needs std; values here are never negative.
fn round(x: f32) -> f32 {
    (x + 0.5) as i64 as f32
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

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

/// Source-over of a straight-alpha colour onto a premultiplied one.
fn over(dst: Color, rgb: Rgb, alpha: f32) -> Color {
    let k = 1.0 - alpha;
    [rgb[0] * alpha + dst[0] * k, rgb[1] * alpha + dst[1] * k, rgb[2] * alpha + dst[2] * k, alpha + dst[3] * k]
}

/// Signed distance to a rounded rectangle (negative inside).
fn rrect(u: f32, v: f32, [x, y, w, h]: [f32; 4], r: f32) -> f32 {
    let (hx, hy) = (w / 2.0, h / 2.0);
    let qx = (u - (x + hx)).abs() - (hx - r);
    let qy = (v - (y + hy)).abs() - (hy - r);
    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
    sqrt(ox * ox + oy * oy) + qx.max(qy).min(0.0) - r
}

fn in_triangle(p: [f32; 2], t: &[[f32; 2]; 3]) -> bool {
    let side = |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let (d1, d2, d3) = (side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0]));
    !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
}

/// Smooth 0..1 step, a good stand-in for the gaussian edge of a blur.
fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The three frames with their drop shadow and the play triangle, drawn onto
/// `c` at tile-space point (u, v).
fn frames(mut c: Color, u: f32, v: f32, s: &FrameStyle) -> Color {
    // Into the group's local space.
    let lx = (u - 32.0) / s.scale + GROUP_CENTER[0];
    let ly = (v - 32.0) / s.scale + GROUP_CENTER[1];
    let dist = |x: f32, y: f32| {
        rrect(x, y, FRAME_BACK, FRAME_RADIUS)
            .min(rrect(x, y, FRAME_MID, FRAME_RADIUS))
            .min(rrect(x, y, FRAME_FRONT, FRAME_RADIUS))
    };

    // Shadow: the frames' outline, moved down 2.5 and blurred with sigma 2.2.
    let edge = dist(lx, ly - 2.5);
    let shadow = 1.0 - smoothstep((edge + 4.4) / 8.8);
    c = over(c, BLACK, shadow * s.shadow_opacity);

    if rrect(lx, ly, FRAME_BACK, FRAME_RADIUS) <= 0.0 {
        c = over(c, s.back, 1.0);
    }
    if rrect(lx, ly, FRAME_MID, FRAME_RADIUS) <= 0.0 {
        c = over(c, s.mid, 1.0);
    }
    if rrect(lx, ly, FRAME_FRONT, FRAME_RADIUS) <= 0.0 {
        let t = (ly - FRAME_FRONT[1]) / FRAME_FRONT[3];
        c = over(c, mix(s.front_top, s.front_bottom, t), 1.0);
        // Triangle, grown around its middle.
        let mid = [(18.0 + 18.0 + 29.0) / 3.0, (34.0 + 46.0 + 40.0) / 3.0];
        let tri = TRIANGLE.map(|p| [mid[0] + (p[0] - mid[0]) * s.triangle_scale, mid[1] + (p[1] - mid[1]) * s.triangle_scale]);
        if in_triangle([lx, ly], &tri) {
            c = over(c, s.triangle, 1.0);
        }
    }
    c
}

/// A radial glow like the SVG's `radialGradient` (centre and radius as
/// fractions of the 60-unit square starting at (2, 2)).
fn glow(c: Color, u: f32, v: f32, rgb: Rgb, centre: [f32; 2], radius: f32, opacity: f32) -> Color {
    let (dx, dy) = ((u - 2.0) / 60.0 - centre[0], (v - 2.0) / 60.0 - centre[1]);
    let t = sqrt(dx * dx + dy * dy) / radius;
    if t >= 1.0 { c } else { over(c, rgb, opacity * (1.0 - t)) }
}

/// y of the gloss shape's lower edge (a cubic from (62,23) to (2,23)) at x.
fn gloss_edge(x: f32) -> f32 {
    let bx = |t: f32| {
        let k = 1.0 - t;
        k * k * k * 62.0 + 3.0 * k * k * t * 46.0 + 3.0 * k * t * t * 18.0 + t * t * t * 2.0
    };
    // x falls from 62 to 2 as t goes 0 -> 1.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..14 {
        let mid = (lo + hi) / 2.0;
        if bx(mid) > x { lo = mid } else { hi = mid }
    }
    let t = (lo + hi) / 2.0;
    let k = 1.0 - t;
    k * k * k * 23.0 + 3.0 * k * k * t * 30.0 + 3.0 * k * t * t * 30.0 + t * t * t * 23.0
}

/// Bottom of the gloss shape (its lowest point, at the middle).
const GLOSS_BOTTOM: f32 = 28.25;

/// Supersample `scene` over a `size` x `size` image covering the 64-unit
/// space. Returns straight-alpha RGBA8.
fn render(size: u32, scene: impl Fn(f32, f32) -> Color) -> Vec<u8> {
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let ss = supersample(size);
    let n = (ss * ss) as f32;
    for y in 0..size {
        for x in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..ss {
                for sx in 0..ss {
                    let fx = x as f32 + (sx as f32 + 0.5) / ss as f32;
                    let fy = y as f32 + (sy as f32 + 0.5) / ss as f32;
                    let c = scene(fx / size as f32 * 64.0, fy / size as f32 * 64.0);
                    for i in 0..4 {
                        acc[i] += c[i];
                    }
                }
            }
            let a = acc[3] / n;
            let unpremul = |v: f32| if a > 0.0 { round(v / n / a * 255.0).clamp(0.0, 255.0) as u8 } else { 0 };
            out.extend_from_slice(&[unpremul(acc[0]), unpremul(acc[1]), unpremul(acc[2]), round(a * 255.0) as u8]);
        }
    }
    out
}

/// The full-colour app icon (for the exe and anywhere it's shown large).
pub fn tile(size: u32) -> Vec<u8> {
    render(size, |u, v| {
        // Base tile, a diagonal gradient.
        if rrect(u, v, [1.5, 1.5, 61.0, 61.0], TILE_RADIUS) > 0.0 {
            return [0.0; 4];
        }
        let t = ((u - 1.5) + (v - 1.5)) / 122.0;
        let mut c = over([0.0; 4], mix(TILE_TOP_LEFT, TILE_BOTTOM_RIGHT, t.clamp(0.0, 1.0)), 1.0);

        // Soft colour glows, inset by half a unit like the artwork.
        let inner = rrect(u, v, [2.0, 2.0, 60.0, 60.0], TILE_RADIUS) <= 0.0;
        if inner {
            c = glow(c, u, v, GLOW_GREEN, [0.25, 0.95], 0.75, 0.55);
            c = glow(c, u, v, GLOW_VIOLET, [0.9, 0.05], 0.7, 0.45);
        }

        c = frames(c, u, v, &FRAMES_COLOR);

        // Top gloss.
        if inner && v < GLOSS_BOTTOM && v < gloss_edge(u) {
            c = over(c, WHITE, 0.16 * (1.0 - (v - 2.0) / (GLOSS_BOTTOM - 2.0)));
        }

        // Thin rim: bright on top, dark at the bottom.
        if rrect(u, v, [2.0, 2.0, 60.0, 60.0], TILE_RADIUS).abs() <= 0.6 {
            let t = ((v - 2.0) / 60.0).clamp(0.0, 1.0);
            c = if t < 0.5 {
                over(c, WHITE, lerp(0.35, 0.04, t / 0.5))
            } else {
                let k = (t - 0.5) / 0.5;
                over(c, mix(WHITE, BLACK, k), lerp(0.04, 0.3, k))
            };
        }
        c
    })
}

/// The tray scene: a plain gray tile and bolder frames. No glows, so nothing
/// turns to mud at 16 px.
fn tray_scene(u: f32, v: f32) -> Color {
    let bounds = [0.5, 0.5, 63.0, 63.0];
    if rrect(u, v, bounds, TILE_RADIUS) > 0.0 {
        return [0.0; 4];
    }
    let t = ((v - 0.5) / 63.0).clamp(0.0, 1.0);
    let mut c = over([0.0; 4], mix(hex(0x52555d), hex(0x34363c), t), 1.0);
    c = frames(c, u, v, &FRAMES_TRAY);
    // A thin light rim keeps the tile visible on dark taskbars.
    if rrect(u, v, bounds, TILE_RADIUS) >= -1.2 {
        c = over(c, WHITE, 0.22);
    }
    c
}

/// The tray icon. `opacity` below 1.0 fades it (used when there's an error).
pub fn tray(size: u32, opacity: f32) -> Vec<u8> {
    render(size, |u, v| tray_scene(u, v).map(|x| x * opacity))
}

/// The tray icon with a red dot in the corner, shown while recording.
pub fn tray_recording(size: u32) -> Vec<u8> {
    render(size, |u, v| {
        let (dx, dy) = (u - 47.0, v - 47.0);
        let d2 = dx * dx + dy * dy;
        // A clear ring around the dot keeps it apart from the frames.
        let c = if d2 <= 15.5 * 15.5 { [0.0; 4] } else { tray_scene(u, v) };
        if d2 <= 12.0 * 12.0 { over(c, RED, 1.0) } else { c }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    #[test]
    fn tile_is_a_rounded_square() {
        for size in [16, 32, 48, 128] {
            let img = tile(size);
            assert_eq!(img.len(), (size * size * 4) as usize);
            assert_eq!(px(&img, size, 0, 0)[3], 0, "corner is transparent at {size}");
            assert_eq!(px(&img, size, size / 2, size / 2)[3], 255, "centre is opaque at {size}");
        }
    }

    #[test]
    fn tile_shows_the_glows() {
        let size = 128;
        let img = tile(size);
        // Bottom-left is green-tinted, top-right violet-tinted.
        let [r, g, b, _] = px(&img, size, size / 8, size * 7 / 8);
        assert!(g > r && g > b, "green glow: {r} {g} {b}");
        let [r, g, b, _] = px(&img, size, size * 7 / 8, size / 8);
        assert!(b > r && b > g, "violet glow: {r} {g} {b}");
    }

    #[test]
    fn tray_icons_are_plain_and_readable() {
        for size in [16, 20, 24, 32] {
            let img = tray(size, 1.0);
            assert_eq!(px(&img, size, 0, 0)[3], 0);
            // The front frame is near white, the tile around it gray.
            let [r, g, b, a] = px(&img, size, size / 4, size * 5 / 8);
            assert!(a == 255 && r > 200 && g > 200 && b > 200, "front frame at {size}: {r} {g} {b} {a}");
            let faded = tray(size, 0.4);
            assert_eq!(px(&faded, size, size / 2, size / 2)[3] as u32, px(&img, size, size / 2, size / 2)[3] as u32 * 2 / 5);
        }
    }

    #[test]
    fn recording_tray_has_a_red_dot() {
        let size = 32;
        let img = tray_recording(size);
        let [r, g, b, a] = px(&img, size, size * 47 / 64, size * 47 / 64);
        assert!(a == 255 && r > 200 && g < 90 && b < 90, "dot: {r} {g} {b} {a}");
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
        for size in [16, 32, 48, 256] {
            write(std::format!("tile-{size}.pam"), size, tile(size));
            write(std::format!("tray-{size}.pam"), size, tray(size, 1.0));
            write(std::format!("tray-faded-{size}.pam"), size, tray(size, 0.4));
            write(std::format!("tray-rec-{size}.pam"), size, tray_recording(size));
        }
    }
}
