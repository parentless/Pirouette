//! Ordered (8x8 Bayer) dithering: pure functions that fill RGBA buffers, ported
//! from the mockup. Everything is built at exact device pixels, in cells that
//! are always a whole number of pixels, so it stays crisp at any scale.
//! No GPUI types here, so it is unit tested and can be dumped to PNGs.
use crate::backend::Rgba;
use crate::theme::{HUSHED, MAIN, RED, SEL2, TILE, TILE_DOT, TIP, TRACK, tint};

/// The classic 8x8 Bayer order, 0..64.
const ORDER: [[u8; 8]; 8] = bayer();

const fn bayer() -> [[u8; 8]; 8] {
    let mut m = [[0u8; 8]; 8];
    let mut n = 1;
    while n < 8 {
        // Grow the n x n matrix to 2n x 2n in place (top left quadrant is the source).
        let src = m;
        let mut y = 0;
        while y < 2 * n {
            let mut x = 0;
            while x < 2 * n {
                let q = [[0u8, 2], [3, 1]][y / n][x / n];
                m[y][x] = 4 * src[y % n][x % n] + q;
                x += 1;
            }
            y += 1;
        }
        n *= 2;
    }
    m
}

/// Threshold of cell (x, y), strictly inside 0..1.
pub fn bay(x: u32, y: u32) -> f32 {
    (ORDER[(y & 7) as usize][(x & 7) as usize] as f32 + 0.5) / 64.0
}

/// Size of one dither cell in device pixels.
pub fn cell_px(scale: f32) -> u32 {
    ((1.5 * scale).round() as u32).max(2)
}

type C3 = [f32; 3];

fn c3(v: u32) -> C3 {
    let v = tint(v);
    [((v >> 16) & 0xff) as f32, ((v >> 8) & 0xff) as f32, (v & 0xff) as f32]
}

fn mix(a: C3, b: C3, t: f32) -> C3 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn opaque(c: C3) -> [u8; 4] {
    [c[0].round() as u8, c[1].round() as u8, c[2].round() as u8, 255]
}

fn cl(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let x = cl((x - a) / (b - a));
    x * x * (3.0 - 2.0 * x)
}

/// Fill a `w` x `h` pixel buffer one cell at a time. `f` gets the cell's
/// position and the size of the grid in cells.
fn cells(w: u32, h: u32, cell: u32, mut f: impl FnMut(u32, u32, u32, u32) -> [u8; 4]) -> Rgba {
    let cell = cell.max(1);
    let (cw, ch) = (w.div_ceil(cell), h.div_ceil(cell));
    let mut pixels = vec![0u8; w as usize * h as usize * 4];
    let row = w as usize * 4;
    for cy in 0..ch {
        let y0 = cy * cell;
        for cx in 0..cw {
            let p = f(cx, cy, cw, ch);
            let x0 = cx * cell;
            for x in x0..(x0 + cell).min(w) {
                let i = y0 as usize * row + x as usize * 4;
                pixels[i..i + 4].copy_from_slice(&p);
            }
        }
        for y in y0 + 1..(y0 + cell).min(h) {
            pixels.copy_within(y0 as usize * row..(y0 as usize + 1) * row, y as usize * row);
        }
    }
    Rgba { width: w, height: h, pixels }
}

/// A solid colour that breaks up into dots toward the right edge.
/// `start` and `len` are fractions of the width.
#[allow(clippy::too_many_arguments)]
pub fn edge(w: u32, h: u32, cell: u32, on: u32, off: u32, far: u32, start: f32, len: f32) -> Rgba {
    let (on, off, far) = (c3(on), c3(off), c3(far));
    cells(w, h, cell, |x, y, cw, ch| {
        let t = x as f32 / cw as f32;
        let u = (t - start + 0.16 * (y as f32 / ch as f32 - 0.5)) / len;
        opaque(if 1.0 - smooth(0.0, 1.0, u) * 0.97 > bay(x, y) {
            mix(on, off, cl(u) * 0.45)
        } else {
            mix(off, far, cl(u))
        })
    })
}

/// The empty part of a bar: a checker of TRACK and nothing.
pub fn track(w: u32, h: u32, cell: u32) -> Rgba {
    let p = opaque(c3(TRACK));
    cells(w, h, cell, |x, y, _, _| if (x + y) & 1 == 1 { p } else { [0; 4] })
}

/// The dot that covers trimmed footage at density `level`.
fn cut_dot(x: u32, y: u32, level: f32) -> [u8; 4] {
    let mut p = opaque(c3(MAIN));
    if level <= bay(x, y) {
        p[3] = 0x66;
    }
    p
}

/// The part next to a trim handle: dots that get denser away from the
/// selection. `left` = it sits left of the start handle.
pub fn cut_fade(w: u32, h: u32, cell: u32, left: bool) -> Rgba {
    cells(w, h, cell, |x, y, cw, _| {
        let d = if left { cw - 1 - x } else { x };
        cut_dot(x, y, 0.62 + 0.36 * cl(d as f32 / cw as f32))
    })
}

/// Cut footage further from the handle than the fade: constant density.
pub fn cut_flat(w: u32, h: u32, cell: u32) -> Rgba {
    cells(w, h, cell, |x, y, _, _| cut_dot(x, y, 0.98))
}

/// The icon tile's background: one dot in every 2x2 block of cells.
pub fn tile(size: u32, cell: u32) -> Rgba {
    let (bg, dot) = (opaque(c3(TILE)), opaque(c3(TILE_DOT)));
    cells(size, size, cell, |x, y, _, _| if x % 2 == 0 && y % 2 == 0 { dot } else { bg })
}

/// A sound as bars around the middle: one cell wide, one cell apart, their
/// tips breaking up. `peaks` (0 to 1) covers the whole width; without any
/// there's only the thin line of silence.
pub fn wave(w: u32, h: u32, cell: u32, peaks: &[f32], gain: f32, on: bool) -> Rgba {
    let (body, tip, off) = (opaque(c3(RED)), opaque(c3(TIP)), opaque(c3(HUSHED)));
    let columns = w.div_ceil(cell.max(1)) as usize;
    let half = h.div_ceil(cell.max(1)) / 2;
    // Leaves a little room to the lines between the lanes.
    let tallest = (half as f32 * 0.8).floor().max(1.0);
    let bars: Vec<u32> = (0..columns)
        .step_by(2)
        .map(|x| {
            let at = |x: usize| x * peaks.len() / columns;
            let (from, to) = (at(x), at((x + 2).min(columns)));
            let loud = peaks[from..to.clamp((from + 1).min(peaks.len()), peaks.len())].iter().fold(0.0f32, |m, p| m.max(*p));
            // Quiet speech should still be seen next to gunfire.
            ((loud * gain).powf(0.7) * tallest).round().clamp(1.0, tallest) as u32
        })
        .collect();
    cells(w, h, cell, |x, y, _, _| {
        if x % 2 == 1 {
            return [0; 4];
        }
        let bar = bars[x as usize / 2];
        // Cells from the middle, the same above and below.
        let k = if y < half { half - 1 - y } else { y - half };
        if k >= bar {
            [0; 4]
        } else if !on {
            off
        } else if k as f32 > bar as f32 * 0.62 {
            if (k + x / 2) % 2 == 1 { [0; 4] } else { tip }
        } else {
            body
        }
    })
}

/// A single flat colour.
pub fn solid(w: u32, h: u32, color: u32) -> Rgba {
    cells(w, h, w.max(1), |_, _, _, _| opaque(c3(color)))
}

/// Cover-crop `src` into `w` x `h` with a vertical bias of a quarter, sampling
/// bilinearly.
fn cover(src: &Rgba, w: u32, h: u32) -> Option<Vec<C3>> {
    let (iw, ih) = (src.width as usize, src.height as usize);
    if iw == 0 || ih == 0 || src.pixels.len() < iw * ih * 4 || w == 0 || h == 0 {
        return None;
    }
    let s = (w as f32 / iw as f32).max(h as f32 / ih as f32);
    let (ox, oy) = ((w as f32 - iw as f32 * s) / 2.0, (h as f32 - ih as f32 * s) * 0.25);
    let axis = |i: u32, off: f32, n: usize| {
        let p = ((i as f32 + 0.5 - off) / s - 0.5).clamp(0.0, (n - 1) as f32);
        let lo = p as usize;
        (lo, (lo + 1).min(n - 1), p - lo as f32)
    };
    let xs: Vec<_> = (0..w).map(|x| axis(x, ox, iw)).collect();
    let at = |x: usize, y: usize| {
        let i = (y * iw + x) * 4;
        [src.pixels[i] as f32, src.pixels[i + 1] as f32, src.pixels[i + 2] as f32]
    };
    let mut out = Vec::with_capacity(w as usize * h as usize);
    for y in 0..h {
        let (y0, y1, ty) = axis(y, oy, ih);
        for &(x0, x1, tx) in &xs {
            out.push(mix(mix(at(x0, y0), at(x1, y0), tx), mix(at(x0, y1), at(x1, y1), tx), ty));
        }
    }
    Some(out)
}

/// The hero picture: cover-cropped, then with the bottom dither fade, the left
/// shading and the shading behind the window buttons baked in. Opaque. With no
/// source it is a dithered SEL2 to MAIN panel.
pub fn hero_compose(src: Option<&Rgba>, w: u32, h: u32, scale: f32) -> Rgba {
    let cell = cell_px(scale);
    let bg = c3(MAIN);
    let pic = src.and_then(|s| cover(s, w, h)).unwrap_or_else(|| {
        let p = cells(w, h, cell, |x, y, _, ch| {
            let v = y as f32 / ch as f32;
            opaque(if smooth(0.0, 0.9, v) > bay(x, y) { bg } else { c3(SEL2) })
        });
        p.pixels.as_chunks::<4>().0.iter().map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect()
    });
    // Logical size of one cell.
    let cs = cell as f32 / scale;
    let (cw, ch) = (w.div_ceil(cell), h.div_ceil(cell));
    let mut alpha = Vec::with_capacity(cw as usize * ch as usize);
    for y in 0..ch {
        for x in 0..cw {
            let (u, v) = (x as f32 / cw as f32, y as f32 / ch as f32);
            let level = smooth(0.46, 1.0, v + 0.12 * (1.0 - u));
            let shade = (smooth(0.3, 0.95, v) * 0.6 + 0.3 * (1.0 - smooth(0.0, 0.55, u)) * smooth(0.3, 0.8, v))
                .max(
                    0.8 * smooth(0.0, 90.0, 220.0 - (cw - x) as f32 * cs)
                        * (1.0 - smooth(18.0, 74.0, y as f32 * cs)),
                );
            alpha.push(if level > bay(x, y) { 1.0 } else { shade });
        }
    }
    let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
    for (i, p) in pic.iter().enumerate() {
        let (x, y) = ((i % w as usize) as u32, (i / w as usize) as u32);
        let a = alpha[((y / cell) * cw + x / cell) as usize];
        pixels.extend_from_slice(&opaque(mix(*p, bg, a)));
    }
    Rgba { width: w, height: h, pixels }
}

/// Dissolve frame `k` of `n` from `old` to `new` (same size): cells flip in
/// Bayer order, the right side leading. `k == 0` is `old`, `k == n` is `new`.
pub fn hero_step(old: &Rgba, new: &Rgba, cell: u32, k: u32, n: u32) -> Rgba {
    let (w, h) = (new.width, new.height);
    if k >= n || old.width != w || old.height != h {
        return Rgba { width: w, height: h, pixels: new.pixels.clone() };
    }
    let cell = cell.max(1);
    let cw = w.div_ceil(cell);
    let e = k as f32 / n as f32 * 1.5;
    let mut pixels = old.pixels.clone();
    for y in 0..h {
        let cy = y / cell;
        for cx in 0..cw {
            if e - (1.0 - cx as f32 / cw as f32) * 0.5 < bay(cx, cy) {
                continue;
            }
            let a = (y * w + cx * cell) as usize * 4;
            let b = (y * w + (cx * cell + cell).min(w)) as usize * 4;
            pixels[a..b].copy_from_slice(&new.pixels[a..b]);
        }
    }
    Rgba { width: w, height: h, pixels }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{GO, GO2, GO3, SEL, SEL3};

    fn px(b: &Rgba, x: u32, y: u32) -> [u8; 4] {
        let i = (y * b.width + x) as usize * 4;
        [b.pixels[i], b.pixels[i + 1], b.pixels[i + 2], b.pixels[i + 3]]
    }

    fn exact(b: &Rgba, w: u32, h: u32) {
        assert_eq!((b.width, b.height, b.pixels.len()), (w, h, (w * h * 4) as usize));
    }

    #[test]
    fn matrix_is_a_full_permutation() {
        let mut v: Vec<f32> = (0..8).flat_map(|y| (0..8).map(move |x| bay(x, y))).collect();
        v.sort_by(f32::total_cmp);
        v.dedup();
        assert_eq!(v.len(), 64);
        assert!(v[0] > 0.0 && v[63] < 1.0);
        // Same as the mockup's recursion: first row of the 8x8 matrix.
        assert_eq!(ORDER[0], [0, 32, 8, 40, 2, 34, 10, 42]);
    }

    #[test]
    fn cells_are_whole_pixels() {
        let got: Vec<u32> = [1.0, 1.25, 1.5, 2.0, 3.0].map(cell_px).to_vec();
        assert_eq!(got, vec![2, 2, 2, 3, 5]);
    }

    /// Share of cells showing the "on" side (red channel above `off`).
    fn density(b: &Rgba, cell: u32, from: f32, to: f32) -> f32 {
        let (cw, ch) = (b.width / cell, b.height / cell);
        let (a, z) = ((from * cw as f32) as u32, (to * cw as f32) as u32);
        let mut on = 0;
        for y in 0..ch {
            for x in a..z {
                on += (px(b, x * cell, y * cell)[0] >= 0x45) as u32;
            }
        }
        on as f32 / ((z - a) * ch) as f32
    }

    #[test]
    fn edge_is_solid_then_breaks_up() {
        let b = edge(320, 68, 2, GO, GO2, GO3, 0.64, 0.5);
        exact(&b, 320, 68);
        assert_eq!(px(&b, 0, 0), [0x9a, 0x2f, 0x3e, 255]);
        let right = (0..68).filter(|&y| px(&b, 319, y)[0] < 0x70).count();
        assert!(right > 50, "right edge should be mostly off/far, got {right}");
        let p = edge(320, 72, 2, SEL, SEL2, SEL3, 0.45, 0.6);
        let bands: Vec<f32> = (0..8).map(|i| density(&p, 2, i as f32 / 8.0, (i + 1) as f32 / 8.0)).collect();
        assert_eq!(bands[0], 1.0);
        assert!(bands.windows(2).all(|w| w[1] <= w[0]), "{bands:?}");
        assert!(bands[7] < 0.2, "{bands:?}");
    }

    #[test]
    fn track_and_cuts() {
        let t = track(8, 4, 2);
        assert_eq!(px(&t, 0, 0)[3], 0);
        assert_eq!(px(&t, 2, 0)[3], 255);
        let count = |b: &Rgba, x0: u32, x1: u32| {
            (x0..x1).flat_map(|x| (0..b.height).map(move |y| (x, y))).filter(|&(x, y)| px(b, x, y)[3] == 255).count()
        };
        let l = cut_fade(140, 124, 2, true);
        let r = cut_fade(140, 124, 2, false);
        assert!(count(&l, 0, 70) > count(&l, 70, 140));
        assert!(count(&r, 0, 70) < count(&r, 70, 140));
        let f = cut_flat(64, 64, 2);
        assert!(count(&f, 0, 64) > 64 * 64 * 9 / 10);
    }

    #[test]
    fn sizes_are_exact_and_tiny_ones_do_not_panic() {
        for (w, h) in [(0, 0), (1, 1), (0, 5), (5, 0), (1, 300), (301, 1), (7, 3)] {
            exact(&edge(w, h, 2, GO, GO2, GO3, 0.5, 0.5), w, h);
            exact(&track(w, h, 2), w, h);
            exact(&cut_fade(w, h, 2, true), w, h);
            exact(&cut_flat(w, h, 2), w, h);
            exact(&solid(w, h, MAIN), w, h);
            exact(&hero_compose(None, w, h, 1.0), w, h);
            let a = solid(w, h, MAIN);
            exact(&hero_step(&a, &a, 2, 1, 8), w, h);
            exact(&hero_compose(Some(&solid(3, 2, SEL)), w, h, 1.5), w, h);
        }
        exact(&tile(0, 2), 0, 0);
        exact(&tile(30, 2), 30, 30);
        // A broken source falls back to the panel.
        let bad = Rgba { width: 9, height: 9, pixels: vec![1, 2, 3] };
        exact(&hero_compose(Some(&bad), 40, 20, 1.0), 40, 20);
    }

    #[test]
    fn hero_dissolve_goes_from_old_to_new() {
        let a = solid(120, 60, MAIN);
        let b = solid(120, 60, GO);
        assert_eq!(hero_step(&a, &b, 2, 0, 8).pixels, a.pixels);
        assert_eq!(hero_step(&a, &b, 2, 8, 8).pixels, b.pixels);
        let new_share = |k| {
            let f = hero_step(&a, &b, 2, k, 8);
            let n = |x0: u32, x1: u32| (x0..x1).filter(|&x| (0..60).any(|y| px(&f, x, y) == px(&b, 0, 0))).count();
            let all = f.pixels.as_chunks::<4>().0.iter().filter(|p| p[0] == 0x9a).count();
            (all, n(0, 30), n(90, 120))
        };
        let steps: Vec<_> = (1..8).map(new_share).collect();
        assert!(steps.windows(2).all(|w| w[0].0 <= w[1].0), "{steps:?}");
        let (_, left, right) = new_share(2);
        assert!(right > left, "the right side leads");
    }

    #[test]
    fn waves_follow_the_sound() {
        let at = |b: &Rgba, x: u32, y: u32| {
            let i = ((y * b.width + x) * 4) as usize;
            <[u8; 4]>::try_from(&b.pixels[i..i + 4]).unwrap()
        };
        let height = |b: &Rgba, x: u32| (0..b.height).filter(|y| at(b, x, *y)[3] > 0).count() as u32;
        // Silent, then loud, on a 200 x 104 lane with 4 px cells.
        let peaks: Vec<f32> = (0..1000).map(|i| if i < 500 { 0.0 } else { 0.8 }).collect();
        let b = wave(200, 104, 4, &peaks, 1.0, true);
        assert_eq!((height(&b, 0), height(&b, 80)), (8, 8));
        assert!(height(&b, 120) > 50, "{}", height(&b, 120));
        assert_eq!((height(&b, 4), at(&b, 120, 52)), (0, opaque(c3(RED))));
        // The same above and below.
        assert!((0..52).all(|y| at(&b, 160, y) == at(&b, 160, 103 - y)));
        // Quieter, too loud, off, and with nothing known yet.
        assert!(height(&wave(200, 104, 4, &peaks, 0.4, true), 120) < height(&b, 120));
        assert!(height(&wave(200, 104, 4, &peaks, 9.0, true), 120) <= 80);
        assert_eq!(at(&wave(200, 104, 4, &peaks, 1.0, false), 120, 52), opaque(c3(HUSHED)));
        for w in [1, 3, 7, 1999] {
            assert_eq!(wave(w, 78, 3, &[], 1.0, true).pixels.len() as u32, w * 78 * 4);
            assert_eq!(wave(w, 78, 3, &peaks, 1.0, true).pixels.len() as u32, w * 78 * 4);
        }
    }

    /// `DITHER_DUMP=/some/dir cargo test -p pirouette-ui dump -- --ignored`
    #[test]
    #[ignore]
    fn dump() {
        let Some(dir) = std::env::var_os("DITHER_DUMP").map(std::path::PathBuf::from) else { return };
        std::fs::create_dir_all(&dir).unwrap();
        let save = |name: String, b: &Rgba| {
            image::save_buffer(dir.join(name), &b.pixels, b.width, b.height, image::ColorType::Rgba8).unwrap();
        };
        // A stand-in photo: sky, sun and striped ground.
        let art = {
            let (w, h) = (960u32, 540u32);
            let mut pixels = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let sun = (x as f32 - 330.0).hypot(y as f32 - 210.0) < 46.0;
                    let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
                    pixels.extend_from_slice(&if sun {
                        [255, 217, 160, 255]
                    } else if v < 0.55 {
                        opaque(mix(c3(0x2a1030), c3(0xe2603f), v / 0.55))
                    } else {
                        opaque(mix(c3(0x5a3031), c3(0x94503c), if (x / 60 + y / 30) % 2 == 0 { u } else { 0.2 }))
                    });
                }
            }
            Rgba { width: w, height: h, pixels }
        };
        for (scale, tag) in [(1.0f32, "1x"), (1.5, "15x"), (2.0, "2x")] {
            let cell = cell_px(scale);
            let d = |v: f32| (v * scale).ceil() as u32;
            save(format!("pill-{tag}.png"), &edge(d(160.0), d(36.0), cell, SEL, SEL2, SEL3, 0.45, 0.6));
            for (i, v) in [0.0f32, 0.5, 1.0].iter().enumerate() {
                save(format!("go{i}-{tag}.png"), &edge(d(100.0), d(34.0), cell, GO, GO2, GO3, 0.64 + 0.5 * v, 0.5));
            }
            save(format!("switch-{tag}.png"), &edge(d(40.0), d(22.0), cell, 0xc23a48, GO2, GO2, 0.25, 0.9));
            save(format!("seg-{tag}.png"), &edge(d(62.0), d(26.0), cell, SEL, SEL2, SEL2, 0.5, 0.8));
            save(format!("track-{tag}.png"), &track(d(150.0), d(4.0), cell));
            save(format!("cutl-{tag}.png"), &cut_fade(d(70.0), d(62.0), cell, true));
            save(format!("cutr-{tag}.png"), &cut_fade(d(70.0), d(62.0), cell, false));
            save(format!("cutf-{tag}.png"), &cut_flat(d(70.0), d(62.0), cell));
            save(format!("tile-{tag}.png"), &tile(d(24.0), cell));
            let (w, h) = (d(678.0), d(300.0));
            let hero = hero_compose(Some(&art), w, h, scale);
            save(format!("hero-{tag}.png"), &hero);
            let none = hero_compose(None, w, h, scale);
            save(format!("hero-none-{tag}.png"), &none);
            // Icons on a tile, then the logo, on one strip each.
            let n = crate::icons::Icon::ALL.len() as u32;
            let size = (15.0 * scale).round() as u32;
            let mut strip = solid(n * d(24.0), d(24.0), MAIN);
            for (i, ic) in crate::icons::Icon::ALL.into_iter().enumerate() {
                let art = crate::icons::icon(ic, size, 0xfbeeec);
                let pad = (d(24.0) - size) / 2;
                for y in 0..d(24.0) {
                    for x in 0..d(24.0) {
                        let at = ((y * strip.width + i as u32 * d(24.0) + x) * 4) as usize;
                        let base = tile(d(24.0), cell);
                        let b = ((y * base.width + x) * 4) as usize;
                        strip.pixels[at..at + 4].copy_from_slice(&base.pixels[b..b + 4]);
                        if x >= pad && y >= pad && x - pad < size && y - pad < size {
                            let j = (((y - pad) * size + x - pad) * 4) as usize;
                            let a = art.pixels[j + 3] as f32 / 255.0;
                            for c in 0..3 {
                                let v = strip.pixels[at + c] as f32 * (1.0 - a) + art.pixels[j + c] as f32 * a;
                                strip.pixels[at + c] = v.round() as u8;
                            }
                        }
                    }
                }
            }
            save(format!("icons-{tag}.png"), &strip);
            save(format!("logo-{tag}.png"), &crate::icons::logo(d(20.0), d(18.0)));
            for k in [2, 4, 6] {
                save(format!("hero-step{k}-{tag}.png"), &hero_step(&none, &hero, cell, k, 8));
            }
        }
    }
}
