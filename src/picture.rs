//! Still pictures for screenshots, and rectangles on them. No Windows in here.

use crate::prelude::*;

/// Left and top are in it, right and bottom aren't.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Area {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    pub fn contains(self, (x, y): (i32, i32)) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// The part both have. Can be empty.
    pub fn and(self, other: Area) -> Area {
        Area {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    /// The smallest one around both.
    pub fn around(self, other: Area) -> Area {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Area {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// Bigger by `n` on every side.
    pub fn grown(self, n: i32) -> Area {
        Area { left: self.left - n, top: self.top - n, right: self.right + n, bottom: self.bottom + n }
    }

    pub fn moved(self, dx: i32, dy: i32) -> Area {
        Area { left: self.left + dx, top: self.top + dy, right: self.right + dx, bottom: self.bottom + dy }
    }

    /// The same place when everything `from` wide and high is `to` wide and high.
    pub fn scaled(self, from: (i32, i32), to: (i32, i32)) -> Area {
        let (left, top) = scale_point((self.left, self.top), from, to);
        let (right, bottom) = scale_point((self.right, self.bottom), from, to);
        Area { left, top, right, bottom }
    }
}

pub fn scale_point((x, y): (i32, i32), from: (i32, i32), to: (i32, i32)) -> (i32, i32) {
    if from == to {
        return (x, y);
    }
    let scale = |v: i32, from: i32, to: i32| {
        let from = from.max(1) as i64;
        ((v as i64 * to as i64 * 2 + from).div_euclid(from * 2)) as i32
    };
    (scale(x, from.0, to.0), scale(y, from.1, to.1))
}

/// Rows from the top, without gaps. Each pixel is 0xffRRGGBB, which in memory
/// is blue, green, red, 255: what the screen, GDI and the clipboard use.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

pub const OPAQUE: u32 = 0xff00_0000;

impl Picture {
    pub fn size(&self) -> (i32, i32) {
        (self.width as i32, self.height as i32)
    }

    pub fn area(&self) -> Area {
        Area::new(0, 0, self.width as i32, self.height as i32)
    }

    /// From rows that are `pitch` bytes apart.
    pub fn from_rows(width: u32, height: u32, pitch: usize, bytes: &[u8]) -> Self {
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        for row in bytes.chunks(pitch.max(1)).take(height as usize) {
            let row = row.chunks_exact(4).take(width as usize);
            pixels.extend(row.map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0xff])));
        }
        pixels.resize(width as usize * height as usize, OPAQUE);
        Self { width, height, pixels }
    }

    pub fn row(&self, y: i32) -> &[u32] {
        let w = self.width as usize;
        &self.pixels[y as usize * w..][..w]
    }

    /// The part in `area`, or None if there's nothing of it in the picture.
    pub fn cut(&self, area: Area) -> Option<Picture> {
        let area = area.and(self.area());
        if area.is_empty() {
            return None;
        }
        let columns = area.left as usize..area.right as usize;
        let pixels = (area.top..area.bottom).flat_map(|y| &self.row(y)[columns.clone()]).copied().collect();
        Some(Picture { width: area.width() as u32, height: area.height() as u32, pixels })
    }

    /// Turned clockwise, a quarter at a time. A screen that stands on its side
    /// is captured lying down.
    pub fn turned(self, quarters: u32) -> Picture {
        let (w, h) = (self.width as usize, self.height as usize);
        let at = |x: usize, y: usize| self.pixels[y * w + x];
        let (width, height, pixels) = match quarters % 4 {
            0 => return self,
            1 => (h, w, (0..w).flat_map(|y| (0..h).map(move |x| (y, h - 1 - x))).map(|(x, y)| at(x, y)).collect()),
            2 => (w, h, self.pixels.iter().rev().copied().collect()),
            _ => (h, w, (0..w).flat_map(|y| (0..h).map(move |x| (w - 1 - y, x))).map(|(x, y)| at(x, y)).collect()),
        };
        Picture { width: width as u32, height: height as u32, pixels }
    }

    /// Nearest pixels: only for showing a picture at another size for a moment.
    pub fn resized(&self, (width, height): (i32, i32)) -> Picture {
        let (width, height) = (width.max(1) as usize, height.max(1) as usize);
        if (width as u32, height as u32) == (self.width, self.height) || self.pixels.is_empty() {
            return self.clone();
        }
        let columns: Vec<usize> = (0..width).map(|x| x * self.width as usize / width).collect();
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            let row = self.row((y * self.height as usize / height) as i32);
            pixels.extend(columns.iter().map(|&x| row[x]));
        }
        Picture { width: width as u32, height: height as u32, pixels }
    }

    /// Three bytes per pixel (blue, green, red), for the PNG and JPG writers.
    pub fn bgr(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 3);
        for p in &self.pixels {
            out.extend_from_slice(&p.to_le_bytes()[..3]);
        }
        out
    }

    /// What the clipboard calls a "device independent bitmap": a 40 byte header,
    /// then the rows, the bottom one first.
    pub fn dib(&self) -> Vec<u8> {
        let size = self.pixels.len() * 4;
        let mut out = Vec::with_capacity(40 + size);
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&0u32.to_le_bytes()); // not compressed
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&[0; 16]); // resolution and palette
        for y in (0..self.height as i32).rev() {
            for p in self.row(y) {
                out.extend_from_slice(&p.to_le_bytes());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pixels numbered from 0, row by row.
    fn numbered(width: u32, height: u32) -> Picture {
        Picture { width, height, pixels: (0..width * height).collect() }
    }

    #[test]
    fn rows_can_have_gaps() {
        let bytes: Vec<u8> = (0..32).collect();
        let p = Picture::from_rows(2, 2, 16, &bytes);
        assert_eq!(p.pixels, [0xff020100, 0xff060504, 0xff121110, 0xff161514]);
        // The last row may stop where its pixels do.
        assert_eq!(Picture::from_rows(2, 2, 16, &bytes[..24]), p);
    }

    #[test]
    fn cuts_out_a_part() {
        let p = numbered(4, 3);
        assert_eq!(p.cut(Area::new(1, 1, 3, 3)), Some(Picture { width: 2, height: 2, pixels: vec![5, 6, 9, 10] }));
        // Only what's there: a window can hang over the edge.
        assert_eq!(p.cut(Area::new(-5, -5, 1, 1)).unwrap().pixels, [0]);
        assert_eq!(p.cut(Area::new(4, 0, 9, 9)), None);
        assert_eq!(p.cut(p.area()), Some(p));
    }

    #[test]
    fn turns_clockwise() {
        // 0 1 2    3 0
        // 3 4 5 -> 4 1
        //          5 2
        let p = numbered(3, 2);
        assert_eq!(p.clone().turned(1), Picture { width: 2, height: 3, pixels: vec![3, 0, 4, 1, 5, 2] });
        assert_eq!(p.clone().turned(2).pixels, [5, 4, 3, 2, 1, 0]);
        assert_eq!(p.clone().turned(3), Picture { width: 2, height: 3, pixels: vec![2, 5, 1, 4, 0, 3] });
        assert_eq!(p.clone().turned(1).turned(3), p);
        assert_eq!(p.clone().turned(0), p);
    }

    #[test]
    fn scales_there_and_back() {
        let (screen, view) = ((1280, 960), (1920, 1080));
        let a = Area::new(0, 0, 1280, 960);
        assert_eq!(a.scaled(screen, view), Area::new(0, 0, 1920, 1080));
        for x in [0, 1, 333, 1279, 1280] {
            let (there, _) = scale_point((x, 0), screen, view);
            assert_eq!(scale_point((there, 0), view, screen).0, x);
        }
        assert_eq!(numbered(2, 1).resized((4, 2)).pixels, [0, 0, 1, 1, 0, 0, 1, 1]);
    }

    #[test]
    fn a_dib_is_upside_down() {
        let d = numbered(1, 2).dib();
        assert_eq!(d.len(), 48);
        assert_eq!((d[0], d[4], d[8], d[14]), (40, 1, 2, 32));
        assert_eq!((d[40], d[44]), (1, 0));
        assert_eq!(numbered(1, 2).bgr(), [0, 0, 0, 1, 0, 0]);
    }

    #[test]
    fn areas_combine() {
        let (a, b) = (Area::new(0, 0, 10, 10), Area::new(5, 5, 20, 8));
        assert_eq!(a.and(b), Area::new(5, 5, 10, 8));
        assert_eq!(a.around(b), Area::new(0, 0, 20, 10));
        assert_eq!(a.around(Area::default()), a);
        assert!(a.and(Area::new(10, 0, 20, 10)).is_empty());
        assert!(a.contains((9, 9)) && !a.contains((10, 9)));
    }
}
