//! Clips and screenshots in Windows' Recycle Bin. Each drive has a folder per user for it,
//! where a deleted file is two: `$RXXXXXX.mp4`, the file itself, and
//! `$IXXXXXX.mp4`, which says where it was, its size and when it was deleted.
//! Both are read and moved like any file here, so it all runs on any OS.
//! Only what came from their own folders is ever listed or touched.
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::clips::{ClipInfo, is_clip, parse_name, read_clip, unused_copy_path};
use crate::shots::is_picture;

/// A clip in the Recycle Bin.
#[derive(Clone, Debug)]
pub struct Deleted {
    /// Named as it was before. Its `path` is where the file is now.
    pub clip: ClipInfo,
    /// Where it was, and goes back to.
    pub original: PathBuf,
    pub at: SystemTime,
    /// The file that describes it, and the path it gives, word for word.
    info: PathBuf,
    was: String,
}

/// What earlier scans found, by the name of the describing file: with hundreds
/// of clips in there, only new ones are read. `None` isn't a clip of ours.
#[derive(Default)]
pub struct Known {
    of: (PathBuf, PathBuf),
    files: HashMap<OsString, Option<Deleted>>,
}

/// 1601, where Windows starts counting, to 1970, in seconds.
const EPOCHS: u64 = 11_644_473_600;

/// The original path and the time from a `$I` file.
fn parse_info(b: &[u8]) -> Option<(String, SystemTime)> {
    let u64_at = |i: usize| Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?));
    let ticks = u64_at(16)?.checked_sub(EPOCHS * 10_000_000)?;
    let at = UNIX_EPOCH + Duration::from_nanos(ticks.checked_mul(100)?);
    let path = match u64_at(0)? {
        // Up to Windows 8.1, always 260 characters.
        1 => b.get(24..)?,
        2 => {
            let chars = u32::from_le_bytes(b.get(24..28)?.try_into().ok()?) as usize;
            b.get(28..28 + chars.checked_mul(2)?)?
        }
        _ => return None,
    };
    let chars = path.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0);
    let path: String = char::decode_utf16(chars).collect::<Result<_, _>>().ok()?;
    (!path.is_empty()).then_some((path, at))
}

/// Folder and file name. Windows' own way, also where these are only tested.
fn split(path: &str) -> Option<(&str, &str)> {
    path.rsplit_once(['\\', '/'])
}

/// Paths that only differ in case or slashes are the same to Windows.
fn plain(folder: &str) -> String {
    let folder = folder.strip_prefix(r"\\?\").unwrap_or(folder).replace('/', "\\");
    folder.trim_end_matches('\\').to_lowercase()
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    plain(&a.to_string_lossy()) == plain(&b.to_string_lossy())
}

/// The clips in `bin` that were deleted from `folder`, the newest deletion
/// first.
pub fn scan(bin: &Path, folder: &Path, known: &mut Known) -> Vec<Deleted> {
    list(bin, folder, is_clip, known)
}

/// The same for screenshots. `known` has to be another one.
pub fn scan_shots(bin: &Path, folder: &Path, known: &mut Known) -> Vec<Deleted> {
    list(bin, folder, is_picture, known)
}

pub fn sort(list: &mut [Deleted]) {
    list.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.clip.file_name.cmp(&a.clip.file_name)));
}

fn list(bin: &Path, folder: &Path, wanted: fn(&Path) -> bool, known: &mut Known) -> Vec<Deleted> {
    let of = (bin.to_path_buf(), folder.to_path_buf());
    if known.of != of {
        *known = Known { of, files: HashMap::new() };
    }
    // Windows may write a folder down in another way than the settings do:
    // short names ("RUNNER~1") or a link.
    let real = std::fs::canonicalize(folder).ok();
    let homes: Vec<String> = [Some(folder), real.as_deref()].into_iter().flatten().map(|f| plain(&f.to_string_lossy())).collect();
    let mut files = HashMap::new();
    for entry in std::fs::read_dir(bin).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix("$I")) else { continue };
        if !wanted(Path::new(rest)) {
            continue;
        }
        let found = match known.files.remove(&name) {
            Some(found) => found,
            None => {
                let info = entry.path();
                // Unreadable, or the clip isn't there yet: ask again next time.
                let Some((path, at)) = std::fs::read(&info).ok().and_then(|b| parse_info(&b)) else { continue };
                match split(&path).filter(|(dir, _)| homes.contains(&plain(dir))) {
                    None => None,
                    Some((_, name)) => {
                        let original = folder.join(name);
                        let Some(mut clip) = read_clip(bin.join(format!("$R{rest}"))) else { continue };
                        (clip.game, clip.taken) = parse_name(name);
                        clip.file_name = name.to_string();
                        Some(Deleted { clip, original, at, info, was: path })
                    }
                }
            }
        };
        files.insert(name, found);
    }
    known.files = files;
    // Restored or deleted by someone else, with the description left behind.
    let mut list: Vec<Deleted> = known.files.values().flatten().filter(|d| d.clip.path.exists()).cloned().collect();
    sort(&mut list);
    list
}

impl Deleted {
    pub fn is_shot(&self) -> bool {
        is_picture(&self.original)
    }

    /// Names in the Recycle Bin are random, so they can come back for another
    /// file. Make sure it's still this one.
    fn check(&self) -> io::Result<()> {
        let gone = || io::Error::new(io::ErrorKind::NotFound, "it isn't in the Recycle Bin any more");
        let (path, at) = parse_info(&std::fs::read(&self.info).map_err(|_| gone())?).ok_or_else(gone)?;
        let same = path == self.was && at == self.at && self.clip.path.exists();
        if same { Ok(()) } else { Err(gone()) }
    }

    /// Put it back where it was, and say where that is: under another name if
    /// its own is taken by now.
    pub fn restore(&self) -> io::Result<PathBuf> {
        self.check()?;
        if let Some(folder) = self.original.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let to = if self.original.exists() { unused_copy_path(&self.original, "restored") } else { self.original.clone() };
        std::fs::rename(&self.clip.path, &to)?;
        let _ = std::fs::remove_file(&self.info);
        Ok(to)
    }

    /// Delete it for good.
    pub fn erase(&self) -> io::Result<()> {
        self.check()?;
        std::fs::remove_file(&self.clip.path)?;
        let _ = std::fs::remove_file(&self.info);
        Ok(())
    }
}

/// Move a file into `bin` as Windows would. For the demo and for tests:
/// Windows does this itself.
pub fn put(bin: &Path, path: &Path, at: SystemTime) -> io::Result<()> {
    std::fs::create_dir_all(bin)?;
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let rest = |n: u32| format!("{n:06X}.{extension}");
    let n = (0..).find(|&n| !bin.join(format!("$I{}", rest(n))).exists()).unwrap_or(0);
    let ticks = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64 / 100 + EPOCHS * 10_000_000;
    let name: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
    let mut info = Vec::new();
    info.extend(2u64.to_le_bytes());
    info.extend(std::fs::metadata(path)?.len().to_le_bytes());
    info.extend(ticks.to_le_bytes());
    info.extend((name.len() as u32).to_le_bytes());
    info.extend(name.iter().flat_map(|c| c.to_le_bytes()));
    std::fs::rename(path, bin.join(format!("$R{}", rest(n))))?;
    std::fs::write(bin.join(format!("$I{}", rest(n))), info)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clips folder and a bin of its own, deleted afterwards.
    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("pirouette-recycled-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("clips")).unwrap();
            Self(dir)
        }
        fn clips(&self) -> PathBuf {
            self.0.join("clips")
        }
        fn bin(&self) -> PathBuf {
            self.0.join("bin")
        }
        fn make(&self, name: &str) -> PathBuf {
            let path = self.clips().join(name);
            std::fs::write(&path, name).unwrap();
            path
        }
        fn delete(&self, name: &str, secs: u64) {
            put(&self.bin(), &self.make(name), UNIX_EPOCH + Duration::from_secs(1_800_000_000 + secs)).unwrap();
        }
        fn scan(&self, known: &mut Known) -> Vec<Deleted> {
            scan(&self.bin(), &self.clips(), known)
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(list: &[Deleted]) -> Vec<&str> {
        list.iter().map(|d| d.clip.file_name.as_str()).collect()
    }

    #[test]
    fn reads_what_windows_writes() {
        // 2026-12-28 21:16:50 UTC as a FILETIME.
        let unix = 1_798_492_610u64;
        let ticks = (unix + EPOCHS) * 10_000_000;
        let text = r"C:\Users\Zoë\Videos\cs2 2026-12-28 21-14-03.mp4";
        let wide: Vec<u8> = text.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect();
        let start = |version: u64| [version, 1234, ticks].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let mut new = start(2);
        new.extend((wide.len() as u32 / 2).to_le_bytes());
        new.extend(&wide);
        let mut old = start(1);
        old.extend(&wide);
        old.resize(24 + 520, 0);
        for info in [&new, &old] {
            assert_eq!(parse_info(info), Some((text.into(), UNIX_EPOCH + Duration::from_secs(unix))));
        }
        // Cut short, or something else altogether.
        for bad in [&new[..new.len() - 2], &new[..20], &[], &start(3), &start(2)] {
            assert_eq!(parse_info(bad), None);
        }
    }

    #[test]
    fn folders_are_compared_like_windows_does() {
        let same = |a: &str, b: &str| same_path(Path::new(a), Path::new(b));
        assert!(same(r"C:\Users\Me\Videos\", "c:/users/me/videos"));
        assert!(same(r"\\?\C:\Clips", r"C:\clips"));
        assert!(!same(r"C:\Clips", r"C:\Clips2"));
        assert_eq!(split(r"C:\Clips\a b.mp4"), Some((r"C:\Clips", "a b.mp4")));
    }

    #[test]
    fn lists_only_clips_from_the_folder_newest_first() {
        let place = Place::new("list");
        let mut known = Known::default();
        assert!(place.scan(&mut known).is_empty(), "no bin at all");
        place.delete("cs2 2026-10-02 21-14-03.mp4", 5);
        place.delete("Apex 2026-10-01 21-14-03.mp4", 9);
        place.delete("notes.mp4", 7);
        // From elsewhere, also from a folder inside this one.
        for folder in ["other", "clips/sub"] {
            let folder = place.0.join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("x.mp4"), "x").unwrap();
            put(&place.bin(), &folder.join("x.mp4"), SystemTime::now()).unwrap();
        }
        // Other kinds of files, a broken description, and one without a file.
        std::fs::write(place.bin().join("$IABCDEF.txt"), "x").unwrap();
        std::fs::write(place.bin().join("$IABCDEF.mp4"), "x").unwrap();
        std::fs::write(place.bin().join("desktop.ini"), "x").unwrap();
        place.delete("gone.mp4", 20);
        std::fs::remove_file(place.bin().join("$R000005.mp4")).unwrap();
        let list = place.scan(&mut known);
        assert_eq!(names(&list), ["Apex 2026-10-01 21-14-03.mp4", "notes.mp4", "cs2 2026-10-02 21-14-03.mp4"]);
        assert_eq!((list[2].clip.game.as_str(), list[2].clip.size), ("cs2", 27));
        assert_eq!(list[2].original, place.clips().join("cs2 2026-10-02 21-14-03.mp4"));
        assert!(list[2].clip.taken.is_some());
        // Again from memory, and with a new one.
        place.delete("later.mp4", 30);
        assert_eq!(names(&place.scan(&mut known))[..2], ["later.mp4", "Apex 2026-10-01 21-14-03.mp4"]);
        // Another clips folder has none of them.
        assert!(scan(&place.bin(), &place.0, &mut known).is_empty());
    }

    #[test]
    fn a_clip_that_arrives_after_its_description_is_found() {
        let place = Place::new("late");
        let mut known = Known::default();
        place.delete("a.mp4", 1);
        let (file, away) = (place.bin().join("$R000000.mp4"), place.0.join("away"));
        std::fs::rename(&file, &away).unwrap();
        assert!(place.scan(&mut known).is_empty());
        std::fs::rename(&away, &file).unwrap();
        assert_eq!(place.scan(&mut known).len(), 1);
        // And one that's restored from Windows disappears.
        std::fs::rename(&file, &away).unwrap();
        assert!(place.scan(&mut known).is_empty());
    }

    #[test]
    fn screenshots_are_found_on_their_own() {
        let place = Place::new("shots");
        let (mut clips, mut shots) = (Known::default(), Known::default());
        // Clips and screenshots may well be saved to the same folder.
        place.delete("cs2 2026-10-02 21-14-03.mp4", 1);
        place.delete("cs2 2026-10-02 21-14-05 (window).png", 2);
        place.delete("cs2 2026-10-02 21-14-07.jpg", 3);
        assert_eq!(names(&place.scan(&mut clips)), ["cs2 2026-10-02 21-14-03.mp4"]);
        for _ in 0..2 {
            let list = scan_shots(&place.bin(), &place.clips(), &mut shots);
            assert_eq!(names(&list), ["cs2 2026-10-02 21-14-07.jpg", "cs2 2026-10-02 21-14-05 (window).png"]);
            assert!(list.iter().all(|d| d.is_shot()) && list[0].clip.game == "cs2");
        }
        let list = scan_shots(&place.bin(), &place.clips(), &mut shots);
        assert_eq!(list[1].restore().unwrap(), place.clips().join("cs2 2026-10-02 21-14-05 (window).png"));
        list[0].erase().unwrap();
        assert!(scan_shots(&place.bin(), &place.clips(), &mut shots).is_empty());
        assert_eq!(place.scan(&mut clips).len(), 1);
    }

    #[test]
    fn restores_and_erases() {
        let place = Place::new("restore");
        let mut known = Known::default();
        let left = |place: &Place| std::fs::read_dir(place.bin()).unwrap().count();
        for (i, name) in ["a.mp4", "b.mp4", "b.mp4"].into_iter().enumerate() {
            place.delete(name, i as u64);
        }
        let list = place.scan(&mut known);
        assert_eq!(names(&list), ["b.mp4", "b.mp4", "a.mp4"]);
        assert_eq!(list[0].restore().unwrap(), place.clips().join("b.mp4"));
        assert_eq!(std::fs::read(place.clips().join("b.mp4")).unwrap(), b"b.mp4");
        // The name is taken now, and what has it stays.
        assert_eq!(list[1].restore().unwrap(), place.clips().join("b (restored).mp4"));
        assert_eq!((left(&place), place.scan(&mut known).len()), (2, 1));
        // Twice isn't possible.
        assert!(list[0].restore().is_err() && list[0].erase().is_err());
        assert!(place.clips().join("b.mp4").exists());
        list[2].erase().unwrap();
        assert_eq!((left(&place), place.scan(&mut known).len()), (0, 0));
        assert!(!place.clips().join("a.mp4").exists());
    }

    #[test]
    fn never_touches_another_file_with_the_same_random_name() {
        let place = Place::new("reused");
        let mut known = Known::default();
        place.delete("a.mp4", 1);
        let list = place.scan(&mut known);
        // Emptied, and Windows picks the same name again.
        std::fs::remove_dir_all(place.bin()).unwrap();
        place.delete("precious.mp4", 2);
        assert!(list[0].erase().is_err() && list[0].restore().is_err());
        assert!(place.bin().join("$R000000.mp4").exists());
    }
}
