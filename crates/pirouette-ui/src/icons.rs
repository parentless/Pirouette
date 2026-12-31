//! The mockup's pixel icons (15 x 15 grid) and the in-window logo (20 x 18),
//! rasterised by area coverage: exact at whole-number scales, still the right
//! size at 1.25 and 1.5.
use crate::backend::Rgba;
use crate::dither::bay;

/// Side of the icon grid, and the logical size an icon is drawn at.
pub const GRID: i32 = 15;
pub const LOGO_W: i32 = 20;
pub const LOGO_H: i32 = 18;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Icon {
    Search,
    Grid,
    Cross,
    Bomb,
    Peak,
    Screen,
    Gear,
    Gauge,
    Window,
    Play,
    Pause,
    Cut,
    Shrink,
    Back,
    Folder,
    Copy,
    Trash,
    Down,
    Up,
    Right,
    Close,
    Pad,
    Voice,
    Mic,
    Loud,
    Mute,
    Warn,
    Full,
    Unfull,
    Undo,
    Redo,
    Camera,
    Move,
    Pen,
    Arrow,
    Square,
    Letter,
}

impl Icon {
    #[cfg(test)]
    pub const ALL: [Icon; 37] = [
        Icon::Search, Icon::Grid, Icon::Cross, Icon::Bomb, Icon::Peak, Icon::Screen, Icon::Gear, Icon::Gauge, Icon::Window, Icon::Play,
        Icon::Pause, Icon::Cut, Icon::Shrink, Icon::Back, Icon::Folder, Icon::Copy, Icon::Trash, Icon::Down, Icon::Up, Icon::Right, Icon::Close,
        Icon::Pad, Icon::Voice, Icon::Mic, Icon::Loud, Icon::Mute, Icon::Warn,
        Icon::Full, Icon::Unfull, Icon::Undo, Icon::Redo, Icon::Camera, Icon::Move, Icon::Pen, Icon::Arrow, Icon::Square, Icon::Letter,
    ];

    /// The sidebar tile's icon for a game.
    pub fn for_game(name: &str) -> Icon {
        let n = name.to_lowercase();
        match n.as_str() {
            "valorant" => Icon::Cross,
            "cs2" | "counter-strike" | "counter-strike 2" => Icon::Bomb,
            "desktop" => Icon::Screen,
            _ if n.starts_with("apex") || n.starts_with("r5apex") => Icon::Peak,
            _ => Icon::Play,
        }
    }

    /// f = filled rect, r = outline rect, l = line, c = circle, b = the rows as
    /// they are.
    fn recipe(self) -> &'static str {
        match self {
            Icon::Search => "c6,6,4.6 l10,10,13,13 l9,10,12,13",
            Icon::Grid => "r1,2,6,5 r8,2,6,5 r1,8,6,5 r8,8,6,5",
            Icon::Cross => "c7,7,4.6 l7,0,7,4 l7,10,7,14 l0,7,4,7 l10,7,14,7",
            Icon::Bomb => "c6,9,4.6 l9,5,11,3 l11,3,12,3 f13,1,1,1 f14,4,1,1 f11,0,1,1 f4,7,2,1 f4,7,1,2",
            Icon::Peak => "l7,1,1,13 l7,1,13,13 l1,13,4,13 l10,13,13,13 l4,13,7,8 l10,13,7,8",
            Icon::Screen => "r1,2,13,9 l7,11,7,13 l4,13,10,13",
            Icon::Gear => {
                "b......###....../......###....../..##.#####.##../..###########../...#########.../..####...####../\
                 #####.....#####/#####.....#####/#####.....#####/\
                 ..####...####../...#########.../..###########../..##.#####.##../......###....../......###......"
            }
            Icon::Gauge => {
                "b.............../.....#####...../...##.....##.../..#.........#../.#.....#.....#./.#..#......#.#./\
                 #.........##..#/#........##...#/#.#....###..#.#/#.....###.....#/#.....###.....#/\
                 .#...........#./.#...........#./..###########../..............."
            }
            Icon::Window => {
                "b.............../.#############./###############/##.#.#.########/###############/\
                 #.............#/#.............#/#.............#/#.............#/#.............#/#.............#/\
                 #.............#/#.............#/.#############./..............."
            }
            Icon::Play => "f3,1,2,13 f5,2,2,11 f7,3,2,9 f9,5,2,5 f11,6,2,3",
            Icon::Pause => "f3,2,3,11 f9,2,3,11",
            Icon::Cut => "c3,3,2 c3,11,2 l5,4,13,12 l5,10,13,2",
            Icon::Shrink => "l7,0,7,5 l5,3,7,5 l9,3,7,5 l7,14,7,9 l5,11,7,9 l9,11,7,9 l1,7,13,7",
            Icon::Back => "l2,7,13,7 l2,7,6,3 l2,7,6,11",
            Icon::Folder => "l1,3,1,12 l1,12,13,12 l13,12,13,5 l13,5,7,5 l7,5,5,3 l5,3,1,3",
            Icon::Copy => "r1,4,9,10 l4,1,13,1 l13,1,13,10 l12,10,13,10 l4,1,4,2",
            Icon::Trash => "l1,3,13,3 l5,1,9,1 l3,3,3,13 l11,3,11,13 l3,13,11,13 l6,6,6,10 l8,6,8,10",
            Icon::Down => "l3,5,7,9 l11,5,7,9",
            Icon::Up => "l3,9,7,5 l11,9,7,5",
            Icon::Right => "l5,3,9,7 l5,11,9,7",
            Icon::Close => "l3,3,11,11 l11,3,3,11",
            Icon::Pad => {
                "l3,3,11,3 l1,5,1,10 l13,5,13,10 l2,4,2,4 l12,4,12,4 l2,11,3,11 l11,11,12,11 l4,10,5,9 l10,10,9,9 \
                 l5,9,9,9 f4,5,1,3 f3,6,3,1 f10,5,1,1 f9,7,1,1"
            }
            Icon::Voice => "l4,1,10,1 l2,3,3,2 l11,2,12,3 l1,4,1,7 l13,4,13,7 f1,7,3,5 f11,7,3,5 l12,12,11,13 l8,13,11,13",
            Icon::Mic => {
                "r5,0,5,9 l3,6,3,8 l11,6,11,8 l4,9,5,10 l10,9,9,10 l5,10,9,10 l7,10,7,13 l4,13,10,13"
            }
            Icon::Loud => "f1,5,2,5 f3,4,2,7 f5,3,1,9 f6,2,1,11 l9,5,9,9 l11,3,11,11",
            Icon::Mute => "f1,5,2,5 f3,4,2,7 f5,3,1,9 f6,2,1,11 l9,5,13,9 l13,5,9,9",
            Icon::Warn => "l7,1,1,12 l7,1,13,12 l1,13,13,13 f7,5,1,4 f7,10,1,1",
            Icon::Full => "l1,1,5,1 l1,1,1,5 l9,1,13,1 l13,1,13,5 l1,13,5,13 l1,9,1,13 l9,13,13,13 l13,9,13,13",
            Icon::Unfull => "l5,1,5,5 l1,5,5,5 l9,1,9,5 l9,5,13,5 l5,9,5,13 l1,9,5,9 l9,9,9,13 l9,9,13,9",
            Icon::Undo => "l2,5,10,5 l2,5,5,2 l2,5,5,8 l11,6,12,7 l12,7,12,10 l11,11,11,11 l6,12,10,12",
            Icon::Redo => "l12,5,4,5 l12,5,9,2 l12,5,9,8 l3,6,2,7 l2,7,2,10 l3,11,3,11 l8,12,4,12",
            Icon::Move => "l7,1,7,13 l1,7,13,7 l5,3,7,1 l9,3,7,1 l5,11,7,13 l9,11,7,13 l3,5,1,7 l3,9,1,7 l11,5,13,7 l11,9,13,7",
            Icon::Pen => "l11,1,13,3 l10,2,2,10 l12,4,4,12 l2,10,1,13 l1,13,4,12 l9,3,11,5",
            Icon::Arrow => "l2,12,12,2 l6,2,12,2 l12,2,12,8",
            Icon::Square => "r2,3,11,9",
            Icon::Letter => "f3,2,9,1 f3,3,1,2 f11,3,1,2 f7,2,1,11 f5,12,5,1",
            Icon::Camera => {
                "b.............../.............../.....#####...../....#.....#..../.####.....####./#.............#/\
                 #..#..###.....#/#....#...#....#/#...#.....#...#/#...#.....#...#/#...#.....#...#/#....#...#....#/\
                 #.....###.....#/.#############./..............."
            }
        }
    }

    /// Which of the 15 x 15 cells are lit.
    pub fn cells(self) -> [bool; (GRID * GRID) as usize] {
        let mut g = [false; (GRID * GRID) as usize];
        let mut put = |x: f32, y: f32| {
            // Round half up, like JavaScript.
            let (x, y) = ((x + 0.5).floor() as i32, (y + 0.5).floor() as i32);
            if (0..GRID).contains(&x) && (0..GRID).contains(&y) {
                g[(y * GRID + x) as usize] = true;
            }
        };
        for part in self.recipe().split(' ') {
            let (kind, rest) = part.split_at(1);
            if kind == "b" {
                for (y, row) in rest.split('/').enumerate() {
                    for (x, _) in row.bytes().enumerate().filter(|(_, b)| *b == b'#') {
                        put(x as f32, y as f32);
                    }
                }
                continue;
            }
            let mut a = [0.0f32; 4];
            for (slot, v) in a.iter_mut().zip(rest.split(',')) {
                *slot = v.parse().unwrap_or(0.0);
            }
            let [x, y, w, h] = a;
            match kind {
                "f" | "r" => {
                    for j in 0..h as i32 {
                        for i in 0..w as i32 {
                            let rim = i == 0 || j == 0 || i == w as i32 - 1 || j == h as i32 - 1;
                            if kind == "f" || rim {
                                put(x + i as f32, y + j as f32);
                            }
                        }
                    }
                }
                "l" => {
                    let n = (w - x).abs().max((h - y).abs());
                    for i in 0..=n as i32 {
                        let t = i as f32 / n.max(1.0);
                        put(x + (w - x) * t, y + (h - y) * t);
                    }
                }
                _ => {
                    for i in 0..72 {
                        let a = i as f32 / 36.0 * std::f32::consts::PI;
                        put(x + w * a.cos(), y + w * a.sin());
                    }
                }
            }
        }
        g
    }
}

/// Area-average a `gw` x `gh` grid of straight RGBA cells into `w` x `h` pixels.
fn resample(grid: &[[u8; 4]], gw: i32, gh: i32, w: u32, h: u32) -> Rgba {
    let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
    let (sx, sy) = (gw as f32 / w as f32, gh as f32 / h as f32);
    for y in 0..h {
        let (y0, y1) = (y as f32 * sy, (y + 1) as f32 * sy);
        for x in 0..w {
            let (x0, x1) = (x as f32 * sx, (x + 1) as f32 * sx);
            let mut sum = [0.0f32; 4];
            for cy in y0.floor() as i32..(y1.ceil() as i32).min(gh) {
                let oy = (y1.min(cy as f32 + 1.0) - y0.max(cy as f32)).max(0.0);
                for cx in x0.floor() as i32..(x1.ceil() as i32).min(gw) {
                    let area = oy * (x1.min(cx as f32 + 1.0) - x0.max(cx as f32)).max(0.0);
                    let p = grid[(cy * gw + cx) as usize];
                    let a = p[3] as f32 / 255.0 * area;
                    for i in 0..3 {
                        sum[i] += p[i] as f32 * a;
                    }
                    sum[3] += a;
                }
            }
            let a = sum[3];
            let colour = |i: usize| if a > 1e-4 { (sum[i] / a).round() as u8 } else { 0 };
            let alpha = (a / (sx * sy) * 255.0).round().min(255.0) as u8;
            pixels.extend_from_slice(&[colour(0), colour(1), colour(2), alpha]);
        }
    }
    Rgba { width: w, height: h, pixels }
}

fn rgb(c: u32) -> [u8; 4] {
    let c = crate::theme::tint(c);
    [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]
}

/// An icon tinted `color`, `size` device pixels square.
pub fn icon(i: Icon, size: u32, color: u32) -> Rgba {
    let grid: Vec<[u8; 4]> = i.cells().iter().map(|&on| if on { rgb(color) } else { [0; 4] }).collect();
    resample(&grid, GRID, GRID, size, size)
}

/// The logo mark: three frames, the middle one dithering from pink to red.
/// The app icon (src/icon.rs) draws the same one.
fn logo_grid() -> Vec<[u8; 4]> {
    let mut g = vec![[0u8; 4]; (LOGO_W * LOGO_H) as usize];
    let at = |x: i32, y: i32| (y * LOGO_W + x) as usize;
    // A rectangle without its four corner cells.
    let frame = |g: &mut Vec<[u8; 4]>, a: i32, b: i32, w: i32, h: i32, f: &dyn Fn(f32, f32, i32, i32) -> u32| {
        for j in 0..h {
            for i in 0..w {
                if (i == 0 || i == w - 1) && (j == 0 || j == h - 1) {
                    continue;
                }
                g[at(a + i, b + j)] = rgb(f(i as f32 / w as f32, j as f32 / h as f32, a + i, b + j));
            }
        }
    };
    let clear = |g: &mut Vec<[u8; 4]>, a: i32, b: i32, w: i32, h: i32| {
        for y in b..(b + h).min(LOGO_H) {
            for x in a..(a + w).min(LOGO_W) {
                g[at(x, y)] = [0; 4];
            }
        }
    };
    frame(&mut g, 8, 0, 12, 9, &|_, _, _, _| 0xb23340);
    clear(&mut g, 3, 3, 14, 11);
    frame(&mut g, 4, 4, 12, 9, &|u, v, x, y| {
        if (u + v) / 2.0 > bay(x as u32, y as u32) * 0.4 + 0.36 { 0xf14d58 } else { 0xf7b9b8 }
    });
    clear(&mut g, 0, 7, 13, 11);
    frame(&mut g, 0, 8, 12, 10, &|_, _, _, _| 0xfff6f3);
    for [a, b, w, h] in [[4, 10, 1, 6], [5, 11, 1, 4], [6, 11, 1, 4], [7, 12, 1, 2]] {
        for y in b..b + h {
            for x in a..a + w {
                g[at(x, y)] = rgb(0x2a0c11);
            }
        }
    }
    g
}

pub fn logo(w: u32, h: u32) -> Rgba {
    resample(&logo_grid(), LOGO_W, LOGO_H, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_recipe_draws_something_inside_the_grid() {
        for i in Icon::ALL {
            let n = i.cells().iter().filter(|&&c| c).count();
            assert!(n > 8 && n < 150, "{i:?}: {n}");
        }
    }

    #[test]
    fn whole_scales_are_exact_and_others_keep_the_size() {
        let one = icon(Icon::Play, 15, 0xffffff);
        assert!(one.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0 || p[3] == 255));
        let two = icon(Icon::Play, 30, 0xffffff);
        assert!(two.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0 || p[3] == 255));
        let odd = icon(Icon::Play, 19, 0xffffff);
        assert_eq!((odd.width, odd.height, odd.pixels.len()), (19, 19, 19 * 19 * 4));
        // Coverage is preserved.
        let ink = |b: &Rgba| b.pixels.as_chunks::<4>().0.iter().map(|p| p[3] as f32).sum::<f32>() / (b.width * b.height) as f32;
        assert!((ink(&one) - ink(&odd)).abs() < 2.0);
        assert_eq!(logo(20, 18).pixels.len(), 20 * 18 * 4);
        assert_eq!(logo(25, 23).pixels.len(), 25 * 23 * 4);
        assert!(icon(Icon::Gear, 0, 0).pixels.is_empty());
    }

    #[test]
    fn games_get_their_icons() {
        assert_eq!(Icon::for_game("Valorant"), Icon::Cross);
        assert_eq!(Icon::for_game("cs2"), Icon::Bomb);
        assert_eq!(Icon::for_game("Counter-Strike"), Icon::Bomb);
        assert_eq!(Icon::for_game("Apex Legends"), Icon::Peak);
        assert_eq!(Icon::for_game("desktop"), Icon::Screen);
        assert_eq!(Icon::for_game("fortnite"), Icon::Play);
    }
}
