//! What's drawn on a screenshot: lines, arrows, boxes and words. A mark is
//! turned into plain shapes once, and both the window and the saved picture are
//! made of those, so what's saved is what was on screen.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Stroke, Transform};

/// A place in the picture, in its own pixels.
pub type Spot = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(Spot),
    Line(Spot),
    Quad(Spot, Spot),
    Cubic(Spot, Spot, Spot),
    Close,
}

/// A line this wide with round ends, or filled.
pub struct Shape {
    pub segs: Vec<Seg>,
    pub width: Option<f32>,
    /// 0xRRGGBB, as it is: these don't follow the window's colour.
    pub color: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Pen(Vec<Spot>),
    /// To the second one, where its head is.
    Arrow(Spot, Spot),
    Box(Spot, Spot),
    /// Starts at the spot, which is halfway up its letters.
    Text(Spot, String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub kind: Kind,
    pub color: u32,
    /// How wide the line is, or how large the letters.
    pub size: f32,
}

/// The dots of one shape at most. A very long line is several of them, as the
/// window can't draw one with that many corners.
const PIECE: usize = 200;

/// How high a line of words is, and its letters, for a size of 1.
const LINE_H: f32 = 1.3;
const CAP_H: f32 = 0.727;
/// The edge around letters, so they can be read on anything.
const EDGE: f32 = 0.13;

impl Mark {
    pub fn shapes(&self) -> Vec<Shape> {
        let color = self.color;
        let line = |segs| Shape { segs, width: Some(self.size), color };
        match &self.kind {
            Kind::Pen(dots) => pen(dots, self.size, color),
            Kind::Arrow(from, to) => {
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                let len = dx.hypot(dy);
                if len < 1.0 {
                    return Vec::new();
                }
                let (ux, uy) = (dx / len, dy / len);
                // The head is part of a short arrow, not longer than it.
                let head = (self.size * 4.5).min(len);
                let half = head * 0.42;
                let neck = (to.0 - ux * head, to.1 - uy * head);
                let tip = [
                    Seg::Move(*to),
                    Seg::Line((neck.0 - uy * half, neck.1 + ux * half)),
                    Seg::Line((neck.0 + uy * half, neck.1 - ux * half)),
                    Seg::Close,
                ];
                let mut shapes = vec![Shape { segs: tip.to_vec(), width: None, color }];
                if len > head {
                    // A little into the head, so there's no gap.
                    let end = (neck.0 + ux * head * 0.2, neck.1 + uy * head * 0.2);
                    shapes.push(line(vec![Seg::Move(*from), Seg::Line(end)]));
                }
                shapes
            }
            Kind::Box(a, b) => {
                vec![line(vec![Seg::Move(*a), Seg::Line((b.0, a.1)), Seg::Line(*b), Seg::Line((a.0, b.1)), Seg::Close])]
            }
            Kind::Text(at, text) => {
                let (mut x, y) = (at.0, at.1 + self.size * CAP_H / 2.0);
                let mut segs = Vec::new();
                for glyph in text.chars().map(glyph) {
                    let put = |p: Spot| (x + p.0 * self.size, y + p.1 * self.size);
                    segs.extend(glyph.segs.iter().map(|s| s.map(put)));
                    x += glyph.advance * self.size;
                }
                if segs.is_empty() {
                    return Vec::new();
                }
                let edge = if color == 0 { 0xffffff } else { 0 };
                vec![Shape { segs: segs.clone(), width: Some(self.size * EDGE), color: edge }, Shape { segs, width: None, color }]
            }
        }
    }

    /// Something can be seen of it.
    pub fn shows(&self) -> bool {
        match &self.kind {
            Kind::Pen(dots) => !dots.is_empty(),
            Kind::Arrow(a, b) => (b.0 - a.0).hypot(b.1 - a.1) >= self.size,
            Kind::Box(a, b) => (b.0 - a.0).abs().max((b.1 - a.1).abs()) >= self.size,
            Kind::Text(_, text) => !text.trim().is_empty(),
        }
    }

    /// Where its words are: left, top, right, bottom.
    pub fn words(&self) -> Option<[f32; 4]> {
        let Kind::Text(at, text) = &self.kind else { return None };
        let half = self.size * LINE_H / 2.0;
        Some([at.0, at.1 - half, at.0 + text_width(text, self.size), at.1 + half])
    }
}

impl Seg {
    pub fn map(&self, f: impl Fn(Spot) -> Spot) -> Seg {
        match *self {
            Seg::Move(p) => Seg::Move(f(p)),
            Seg::Line(p) => Seg::Line(f(p)),
            Seg::Quad(a, p) => Seg::Quad(f(a), f(p)),
            Seg::Cubic(a, b, p) => Seg::Cubic(f(a), f(b), f(p)),
            Seg::Close => Seg::Close,
        }
    }
}

/// A smooth line through the dots.
fn pen(dots: &[Spot], width: f32, color: u32) -> Vec<Shape> {
    let line = |segs| Shape { segs, width: Some(width), color };
    let mid = |a: Spot, b: Spot| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    match dots {
        [] => Vec::new(),
        [dot] => vec![Shape { segs: disc(*dot, width / 2.0), width: None, color }],
        [first, .., last] => {
            let (mut shapes, mut segs) = (Vec::new(), vec![Seg::Move(*first)]);
            for pair in dots[1..].windows(2) {
                let end = mid(pair[0], pair[1]);
                segs.push(Seg::Quad(pair[0], end));
                if segs.len() > PIECE {
                    // Round ends on the same spot don't show.
                    shapes.push(line(std::mem::replace(&mut segs, vec![Seg::Move(end)])));
                }
            }
            segs.push(Seg::Line(*last));
            shapes.push(line(segs));
            shapes
        }
    }
}

fn disc((x, y): Spot, r: f32) -> Vec<Seg> {
    let k = r * 0.5523;
    vec![
        Seg::Move((x + r, y)),
        Seg::Cubic((x + r, y + k), (x + k, y + r), (x, y + r)),
        Seg::Cubic((x - k, y + r), (x - r, y + k), (x - r, y)),
        Seg::Cubic((x - r, y - k), (x - k, y - r), (x, y - r)),
        Seg::Cubic((x + k, y - r), (x + r, y - k), (x + r, y)),
        Seg::Close,
    ]
}

// ----------------------------------------------------------------- letters

/// A letter of size 1, standing on 0.
#[derive(Default)]
struct Glyph {
    advance: f32,
    segs: Vec<Seg>,
}

/// Fonts to look in for what Inter doesn't have: Chinese, Korean, Japanese, and
/// signs. Read only when there's such a letter.
const MORE_FONTS: &[&str] = if cfg!(windows) {
    &["segoeuib.ttf", "msyhbd.ttc", "msyh.ttc", "malgunbd.ttf", "YuGothB.ttc", "seguisym.ttf"]
} else {
    &["/System/Library/Fonts/Supplemental/Arial Unicode.ttf"]
};

fn glyph(ch: char) -> Arc<Glyph> {
    static KNOWN: Mutex<Option<HashMap<char, Arc<Glyph>>>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known.get_or_insert_default().entry(ch).or_insert_with(|| Arc::new(find(ch))).clone()
}

fn find(ch: char) -> Glyph {
    let inter = crate::FONTS[2];
    if let Some(found) = outline(inter, ch) {
        return found;
    }
    if ch.is_control() {
        return Glyph::default();
    }
    let folder = std::env::var_os("SystemRoot").map(|w| std::path::Path::new(&w).join("Fonts")).unwrap_or_default();
    let more = MORE_FONTS.iter().filter_map(|name| outline(&std::fs::read(folder.join(name)).ok()?, ch));
    // Or the box that stands for a letter nobody has.
    more.into_iter().next().or_else(|| outline(inter, '\u{25a1}')).unwrap_or(Glyph { advance: 0.6, segs: Vec::new() })
}

fn outline(font: &[u8], ch: char) -> Option<Glyph> {
    struct Pen(Vec<Seg>, f32);
    impl Pen {
        fn at(&self, x: f32, y: f32) -> Spot {
            (x * self.1, -y * self.1)
        }
    }
    impl ttf_parser::OutlineBuilder for Pen {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push(Seg::Move(self.at(x, y)));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push(Seg::Line(self.at(x, y)));
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.push(Seg::Quad(self.at(x1, y1), self.at(x, y)));
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0.push(Seg::Cubic(self.at(x1, y1), self.at(x2, y2), self.at(x, y)));
        }
        fn close(&mut self) {
            self.0.push(Seg::Close);
        }
    }
    let face = ttf_parser::Face::parse(font, 0).ok()?;
    let id = face.glyph_index(ch)?;
    let scale = 1.0 / face.units_per_em() as f32;
    let mut pen = Pen(Vec::new(), scale);
    face.outline_glyph(id, &mut pen);
    Some(Glyph { advance: face.glyph_hor_advance(id)? as f32 * scale, segs: pen.0 })
}

pub fn text_width(text: &str, size: f32) -> f32 {
    text.chars().map(|ch| glyph(ch).advance).sum::<f32>() * size
}

// ------------------------------------------------------------- the picture

/// Draw the marks into a picture of RGBA pixels.
pub fn draw(pixels: &mut [u8], width: u32, height: u32, marks: &[Arc<Mark>]) {
    // The drawing needs colours that are already multiplied with how solid
    // they are. Screenshots are solid, so there's mostly nothing to do.
    let solid = pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
    if !solid {
        for p in pixels.as_chunks_mut::<4>().0 {
            let a = p[3] as u32;
            p[..3].iter_mut().for_each(|v| *v = ((*v as u32 * a + 127) / 255) as u8);
        }
    }
    if let Some(mut map) = PixmapMut::from_bytes(pixels, width, height) {
        for mark in marks {
            let mut paint = Paint { anti_alias: true, ..Paint::default() };
            for shape in mark.shapes() {
                let [_, r, g, b] = shape.color.to_be_bytes();
                paint.set_color_rgba8(r, g, b, 255);
                let Some(path) = path(&shape.segs) else { continue };
                match shape.width {
                    Some(width) => {
                        let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                        map.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                    }
                    None => map.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None),
                }
            }
        }
    }
    if !solid {
        for p in pixels.as_chunks_mut::<4>().0.iter_mut().filter(|p| p[3] > 0) {
            let a = p[3] as u32;
            p[..3].iter_mut().for_each(|v| *v = ((*v as u32 * 255 + a / 2) / a).min(255) as u8);
        }
    }
}

fn path(segs: &[Seg]) -> Option<tiny_skia::Path> {
    let mut b = PathBuilder::new();
    for seg in segs {
        match *seg {
            Seg::Move((x, y)) => b.move_to(x, y),
            Seg::Line((x, y)) => b.line_to(x, y),
            Seg::Quad((x1, y1), (x, y)) => b.quad_to(x1, y1, x, y),
            Seg::Cubic((x1, y1), (x2, y2), (x, y)) => b.cubic_to(x1, y1, x2, y2, x, y),
            Seg::Close => b.close(),
        }
    }
    b.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: u32 = 0xff3b30;

    fn drawn(kind: Kind, size: f32) -> impl Fn(u32, u32) -> [u8; 4] {
        let mut pixels = [20, 30, 40, 255].repeat(200 * 100);
        draw(&mut pixels, 200, 100, &[Arc::new(Mark { kind, color: RED, size })]);
        move |x, y| *pixels.as_chunks::<4>().0.get((y * 200 + x) as usize).unwrap()
    }

    const INK: [u8; 4] = [0xff, 0x3b, 0x30, 255];
    const PAPER: [u8; 4] = [20, 30, 40, 255];

    #[test]
    fn every_mark_is_where_it_was_drawn() {
        let at = drawn(Kind::Pen(vec![(20., 50.), (60., 50.), (120., 50.)]), 10.0);
        assert_eq!((at(20, 50), at(70, 50), at(119, 53)), (INK, INK, INK));
        assert_eq!((at(70, 58), at(140, 50)), (PAPER, PAPER));
        let dot = drawn(Kind::Pen(vec![(50., 50.)]), 10.0);
        assert_eq!((dot(50, 50), dot(50, 57)), (INK, PAPER));
        // The shaft, the head that's wider, and nothing past the tip.
        let at = drawn(Kind::Arrow((20., 50.), (150., 50.)), 6.0);
        assert_eq!((at(40, 50), at(40, 58), at(127, 57), at(147, 50), at(154, 50)), (INK, PAPER, INK, INK, PAPER));
        // Drawn from any corner, only its edge.
        let at = drawn(Kind::Box((150., 80.), (30., 20.)), 4.0);
        assert_eq!((at(30, 50), at(150, 50), at(90, 20), at(90, 80), at(90, 50)), (INK, INK, INK, INK, PAPER));
    }

    #[test]
    fn words_are_as_wide_as_they_say() {
        let mark = |text: &str| Mark { kind: Kind::Text((10., 50.), text.into()), color: RED, size: 40.0 };
        let [left, top, right, bottom] = mark("Hi there").words().unwrap();
        assert_eq!((left, top, bottom), (10., 24., 76.));
        assert!((120.0..190.0).contains(&right), "{right}");
        let at = drawn(mark("Hi there").kind, 40.0);
        let (mut inside, mut outside) = (0, 0);
        for (x, y) in (0..100).flat_map(|y| (0..200).map(move |x| (x, y))) {
            if at(x, y) == INK {
                let within = (left..right).contains(&(x as f32)) && (top..bottom).contains(&(y as f32));
                *if within { &mut inside } else { &mut outside } += 1;
            }
        }
        assert!(inside > 500 && outside == 0, "{inside} {outside}");
        assert_eq!(text_width("", 40.0), 0.0);
        // Other letters than ours are at least something.
        for text in ["é", "Ж", "漢", "한", "\u{fffff}"] {
            assert!(text_width(text, 40.0) > 5.0, "{text}");
        }
        assert!(!mark("  ").shows() && mark("漢").shows());
    }

    #[test]
    fn a_long_line_is_in_pieces_without_a_gap() {
        let dots: Vec<Spot> = (0..1000).map(|i| (10.0 + i as f32 * 0.18, 50.0)).collect();
        let shapes = pen(&dots, 4.0, RED);
        assert!(shapes.len() == 5 && shapes.iter().all(|s| s.segs.len() <= PIECE + 1));
        let at = drawn(Kind::Pen(dots), 4.0);
        assert!((10..189).all(|x| at(x, 50) == INK));
    }

    #[test]
    fn see_through_parts_stay_that_way() {
        let mut pixels = [200, 100, 50, 128].repeat(40 * 40);
        draw(&mut pixels, 40, 40, &[Arc::new(Mark { kind: Kind::Pen(vec![(20., 20.)]), color: RED, size: 10.0 })]);
        let p = pixels.as_chunks::<4>().0;
        assert_eq!(p[20 * 40 + 20], INK);
        assert!(p[0].iter().zip([200u8, 100, 50, 128]).all(|(a, b)| a.abs_diff(b) <= 1), "{:?}", p[0]);
    }
}
