//! The screenshots: what's in their folder. They're listed like clips, only
//! without a length.
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::clips::{self, ClipInfo};

pub const EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

/// What was taken. The recorder writes it into the file's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Screen,
    Window,
    /// A part of the screen, picked by hand.
    Area,
}

pub fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|x| EXTENSIONS.iter().any(|e| x.eq_ignore_ascii_case(e)))
}

/// Where the word that says what was taken is: " (window)" or " (area 2)".
fn tag(name: &str) -> Option<(Kind, std::ops::Range<usize>)> {
    name.match_indices(" (").find_map(|(start, _)| {
        let inside = &name[start + 2..];
        let inside = &inside[..inside.find(')')?];
        let (word, number) = inside.split_once(' ').unwrap_or((inside, ""));
        let kind = match word {
            "window" => Kind::Window,
            "area" => Kind::Area,
            _ => return None,
        };
        number.bytes().all(|b| b.is_ascii_digit()).then_some((kind, start..start + inside.len() + 3))
    })
}

pub fn kind(file_name: &str) -> Kind {
    tag(file_name).map_or(Kind::Screen, |(kind, _)| kind)
}

/// The name without what was taken and without the extension, for where the
/// picture shows that.
pub fn title(file_name: &str) -> String {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(stem, _)| stem);
    match tag(stem) {
        Some((_, at)) => format!("{}{}", &stem[..at.start], &stem[at.end..]),
        None => stem.to_string(),
    }
}

/// Width and height, from the first bytes of a PNG or JPG.
pub(crate) fn size(path: &Path) -> io::Result<(u32, u32)> {
    size_of(BufReader::with_capacity(1024, std::fs::File::open(path)?))
}

fn size_of(mut file: impl Read + Seek) -> io::Result<(u32, u32)> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a picture");
    let mut start = [0; 2];
    file.read_exact(&mut start)?;
    if start == [0x89, b'P'] {
        let mut b = [0; 22];
        file.read_exact(&mut b)?;
        let number = |at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        return if &b[..14] == b"NG\r\n\x1a\n\0\0\0\rIHDR" { Ok((number(14), number(18))) } else { Err(bad()) };
    }
    if start != [0xff, 0xd8] {
        return Err(bad());
    }
    // A JPG is a row of blocks; the one that describes the picture has its size.
    loop {
        let mut b = [0; 4];
        file.read_exact(&mut b)?;
        let len = u16::from_be_bytes([b[2], b[3]]);
        match (b[0], b[1]) {
            (0xff, 0xc4 | 0xc8 | 0xcc) => {}
            (0xff, 0xc0..=0xcf) => {
                let mut b = [0; 5];
                file.read_exact(&mut b)?;
                let number = |at: usize| u16::from_be_bytes([b[at], b[at + 1]]) as u32;
                return Ok((number(3), number(1)));
            }
            // The picture itself starts.
            (0xff, 0xda) => return Err(bad()),
            (0xff, _) => {}
            _ => return Err(bad()),
        }
        file.seek(SeekFrom::Current(len.checked_sub(2).ok_or_else(bad)? as i64))?;
    }
}

/// Every picture in `folder` (not in folders inside it), newest first.
pub fn scan(folder: &Path) -> Vec<ClipInfo> {
    clips::list(folder, is_picture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn the_name_says_what_was_taken() {
        let is = |name: &str| (kind(name), title(name));
        assert_eq!(is("cs2 2026-12-29 21-14-03.png"), (Kind::Screen, "cs2 2026-12-29 21-14-03".into()));
        assert_eq!(is("cs2 2026-12-29 21-14-03 (2).jpg"), (Kind::Screen, "cs2 2026-12-29 21-14-03 (2)".into()));
        assert_eq!(is("cs2 2026-12-29 21-14-03 (window).png"), (Kind::Window, "cs2 2026-12-29 21-14-03".into()));
        assert_eq!(is("a b 2026-12-29 21-14-03 (area 12).png"), (Kind::Area, "a b 2026-12-29 21-14-03".into()));
        // Restored next to one that has its name.
        assert_eq!(is("a 1 (window 2) (restored).png"), (Kind::Window, "a 1 (restored)".into()));
        // Someone's own names.
        for own in ["windows.png", "my (window seat).png", "x (area", "(window).png", "é ("] {
            assert_eq!(kind(own), Kind::Screen, "{own}");
        }
        assert_eq!(title("no extension"), "no extension");
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        b.extend(w.to_be_bytes());
        b.extend(h.to_be_bytes());
        b
    }

    #[test]
    fn reads_the_size_from_the_first_bytes() {
        let of = |b: &[u8]| size_of(Cursor::new(b)).ok();
        assert_eq!(of(&png(2560, 1440)), Some((2560, 1440)));
        assert_eq!(of(&png(2560, 1440)[..20]), None);
        // JFIF, a table that looks like the block we want, then that block.
        let mut jpg = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xc4, 0, 3, 9];
        assert_eq!(of(&jpg), None);
        jpg.extend([0xff, 0xc0, 0, 17, 8, 0x05, 0xa0, 0x0a, 0x00, 3]);
        assert_eq!(of(&jpg), Some((2560, 1440)));
        for bad in [&b""[..], b"\xff", b"GIF89a", b"\x89PNX\r\n\x1a\n\0\0\0\rIHDR12345678", b"\xff\xd8\xff\xe0\0\0\xff\xc0", b"\xff\xd8\0\0\0\0\0"] {
            assert_eq!(of(bad), None);
        }
    }

    #[test]
    fn lists_only_pictures_newest_first() {
        let dir = std::env::temp_dir().join(format!("pirouette-core-shots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("folder.png")).unwrap();
        for name in ["cs2 2026-12-01 10-00-00.png", "apex 2026-12-02 10-00-00 (window).PNG", "holiday 2026-11-01 10-00-00.jpeg"] {
            std::fs::write(dir.join(name), png(800, 600)).unwrap();
        }
        for name in ["clip 2026-12-03 10-00-00.mp4", "cs2 2026-12-04 10-00-00.png.tmp", "notes.txt"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let list = scan(&dir);
        let games: Vec<&str> = list.iter().map(|c| c.game.as_str()).collect();
        assert_eq!(games, ["apex", "cs2", "holiday"]);
        assert_eq!((list[0].width, list[0].height, list[0].size, list[0].duration_secs), (800, 600, 24, 0.0));
        assert!(scan(&dir.join("nothing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
