//! The clip index: what's in the clips folder.
use std::path::{Path, PathBuf};

/// Local time parsed from a file name like "cs2 2026-10-02 21-14-03.mp4".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stamp {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl Stamp {
    /// Seconds since 1970 treating the stamp as UTC. Only useful for ordering
    /// and comparing with other stamps (the real zone is unknown).
    pub fn pseudo_unix(&self) -> i64 {
        let (y, m, d) = (self.year as i64, self.month as i64, self.day as i64);
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        days * 86_400 + self.hour as i64 * 3600 + self.minute as i64 * 60 + self.second as i64
    }
}

#[derive(Clone, Debug)]
pub struct ClipInfo {
    pub path: PathBuf,
    /// File name without the folder, e.g. "cs2 2026-10-02 21-14-03.mp4".
    pub file_name: String,
    /// "cs2" from the name; "Other" if the name doesn't follow the pattern.
    pub game: String,
    pub taken: Option<Stamp>,
    pub modified: std::time::SystemTime,
    pub size: u64,
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub audio_tracks: usize,
}

const OTHER: &str = "Other";

fn digits(b: &[u8]) -> Option<u32> {
    if b.is_empty() || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(b.iter().fold(0u32, |a, d| a * 10 + (d - b'0') as u32))
}

/// Parse "YYYY-MM-DD HH-MM-SS" at the start of `b`.
fn stamp_at(b: &[u8]) -> Option<Stamp> {
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b' ' || b[13] != b'-' || b[16] != b'-' {
        return None;
    }
    let (year, month, day) = (digits(&b[0..4])?, digits(&b[5..7])?, digits(&b[8..10])?);
    let (hour, minute, second) = (digits(&b[11..13])?, digits(&b[14..16])?, digits(&b[17..19])?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(Stamp { year: year as u16, month: month as u8, day: day as u8, hour: hour as u8, minute: minute as u8, second: second as u8 })
}

/// Split "<game> YYYY-MM-DD HH-MM-SS[ (n)] [(trim)...]" into game and stamp.
pub fn parse_name(stem: &str) -> (String, Option<Stamp>) {
    let stem = match stem.len().checked_sub(4).and_then(|i| stem.get(i..)) {
        Some(ext) if ext.eq_ignore_ascii_case(".mp4") => &stem[..stem.len() - 4],
        _ => stem,
    };
    let b = stem.as_bytes();
    for i in 0..b.len() {
        if i != 0 && b[i - 1] != b' ' {
            continue;
        }
        if let Some(stamp) = stamp_at(&b[i..]) {
            let game = stem[..i].trim();
            return (if game.is_empty() { OTHER.to_string() } else { game.to_string() }, Some(stamp));
        }
    }
    (OTHER.to_string(), None)
}

pub(crate) fn read_clip(path: PathBuf) -> Option<ClipInfo> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let (game, taken) = parse_name(&file_name);
    let mut clip = ClipInfo {
        file_name,
        game,
        taken,
        modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
        size: meta.len(),
        duration_secs: 0.0,
        width: 0,
        height: 0,
        fps: 0.0,
        audio_tracks: 0,
        path,
    };
    if crate::shots::is_picture(&clip.path) {
        (clip.width, clip.height) = crate::shots::size(&clip.path).unwrap_or_default();
    } else if let Ok(p) = crate::mp4::probe(&clip.path) {
        clip.duration_secs = p.duration_secs;
        clip.width = p.width;
        clip.height = p.height;
        clip.fps = p.fps;
        clip.audio_tracks = p.audio_tracks;
    }
    Some(clip)
}

fn sort_key(c: &ClipInfo) -> i64 {
    match c.taken {
        Some(t) => t.pseudo_unix(),
        None => c.modified.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64),
    }
}

/// Every .mp4 in `folder` (not recursive), newest first (by `taken`, else
/// modified time). Files whose header can't be read are still listed, with
/// zeroed media fields. Must be fast: header parsing only, no decoding.
///
/// Ordering note: names carry local time, modified times are UTC; a clip
/// without a stamp is placed as if its UTC modified time were local time.
pub fn scan(folder: &Path) -> Vec<ClipInfo> {
    list(folder, is_clip)
}

pub(crate) fn is_clip(path: &Path) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4"))
}

/// The order they're listed in, newest first.
pub fn newest_first(a: &ClipInfo, b: &ClipInfo) -> std::cmp::Ordering {
    sort_key(b).cmp(&sort_key(a)).then_with(|| b.file_name.cmp(&a.file_name))
}

/// The files of one kind in `folder`, newest first.
pub(crate) fn list(folder: &Path, wanted: fn(&Path) -> bool) -> Vec<ClipInfo> {
    let Ok(rd) = std::fs::read_dir(folder) else { return Vec::new() };
    let paths = rd.filter_map(|e| e.ok()).map(|e| e.path());
    let mut clips: Vec<ClipInfo> = paths.filter(|p| wanted(p)).filter_map(read_clip).collect();
    clips.sort_by(newest_first);
    clips
}

/// Distinct games with clip counts, most clips first; names are shown as the
/// user's own capitalisation of the first clip seen, matched case-insensitively.
pub fn games(clips: &[ClipInfo]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for c in clips {
        match out.iter_mut().find(|(n, _)| n.to_lowercase() == c.game.to_lowercase()) {
            Some((_, count)) => *count += 1,
            None => out.push((c.game.clone(), 1)),
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    out
}

/// A path next to `original` that doesn't exist yet: "<stem> (trim).mp4",
/// then "<stem> (trim 2).mp4", ... `suffix` is "trim" or "discord".
pub fn unused_copy_path(original: &Path, suffix: &str) -> PathBuf {
    let stem = original.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    let ext = original.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp4".into());
    let dir = original.parent().unwrap_or(Path::new(""));
    let mut n = 1u32;
    loop {
        let tag = if n == 1 { suffix.to_string() } else { format!("{suffix} {n}") };
        let candidate = dir.join(format!("{stem} ({tag}).{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> Stamp {
        Stamp { year: y, month: mo, day: d, hour: h, minute: mi, second: s }
    }

    #[test]
    fn parses_plain_names() {
        assert_eq!(parse_name("cs2 2026-10-02 21-14-03"), ("cs2".into(), Some(st(2026, 10, 2, 21, 14, 3))));
        assert_eq!(parse_name("cs2 2026-10-02 21-14-03.mp4").0, "cs2");
    }

    #[test]
    fn parses_suffixes_and_spaces_in_game() {
        assert_eq!(parse_name("cs2 2026-12-16 21-14-03 (trim)"), ("cs2".into(), Some(st(2026, 12, 16, 21, 14, 3))));
        assert_eq!(parse_name("cs2 2026-12-16 21-14-03 (2)").0, "cs2");
        assert_eq!(parse_name("Dark Souls III 2026-01-02 03-04-05 (discord 2)").0, "Dark Souls III");
    }

    #[test]
    fn unmatched_names_are_other() {
        assert_eq!(parse_name("holiday"), ("Other".into(), None));
        assert_eq!(parse_name("x 2026-13-02 21-14-03").1, None);
        assert_eq!(parse_name("x 2026-10-02 25-14-03").1, None);
        assert_eq!(parse_name("2026-10-02 21-14-03").0, "Other");
        assert_eq!(parse_name("é 2026-10-02 21-14-03").0, "é");
        assert_eq!(parse_name(""), ("Other".into(), None));
    }

    #[test]
    fn stamps_order_and_convert() {
        assert!(st(2026, 10, 2, 21, 0, 0).pseudo_unix() < st(2026, 10, 2, 21, 0, 1).pseudo_unix());
        assert_eq!(st(1970, 1, 1, 0, 0, 0).pseudo_unix(), 0);
        assert_eq!(st(2000, 3, 1, 0, 0, 0).pseudo_unix(), 951_868_800);
    }

    fn clip(game: &str) -> ClipInfo {
        ClipInfo {
            path: PathBuf::new(),
            file_name: String::new(),
            game: game.into(),
            taken: None,
            modified: std::time::UNIX_EPOCH,
            size: 0,
            duration_secs: 0.0,
            width: 0,
            height: 0,
            fps: 0.0,
            audio_tracks: 0,
        }
    }

    #[test]
    fn games_group_case_insensitively() {
        let v = [clip("CS2"), clip("valorant"), clip("cs2"), clip("Cs2"), clip("Valorant")];
        assert_eq!(games(&v), vec![("CS2".to_string(), 3), ("valorant".to_string(), 2)]);
    }

    #[test]
    fn copy_paths_skip_existing() {
        let dir = std::env::temp_dir().join(format!("pirouette-core-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let orig = dir.join("cs2 2026-10-02 21-14-03.mp4");
        assert_eq!(unused_copy_path(&orig, "trim"), dir.join("cs2 2026-10-02 21-14-03 (trim).mp4"));
        std::fs::write(dir.join("cs2 2026-10-02 21-14-03 (trim).mp4"), b"x").unwrap();
        assert_eq!(unused_copy_path(&orig, "trim"), dir.join("cs2 2026-10-02 21-14-03 (trim 2).mp4"));
        std::fs::write(dir.join("cs2 2026-10-02 21-14-03 (trim 2).mp4"), b"x").unwrap();
        assert_eq!(unused_copy_path(&orig, "trim"), dir.join("cs2 2026-10-02 21-14-03 (trim 3).mp4"));
        assert_eq!(unused_copy_path(&orig, "discord"), dir.join("cs2 2026-10-02 21-14-03 (discord).mp4"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_lists_unreadable_files_newest_first() {
        let dir = std::env::temp_dir().join(format!("pirouette-core-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cs2 2026-10-02 21-14-03.mp4"), b"not an mp4").unwrap();
        std::fs::write(dir.join("cs2 2026-12-01 10-00-00 (trim).MP4"), b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        std::fs::create_dir_all(dir.join("sub.mp4")).unwrap();
        let v = scan(&dir);
        let names: Vec<&str> = v.iter().map(|c| c.file_name.as_str()).collect();
        assert_eq!(names, ["cs2 2026-12-01 10-00-00 (trim).MP4", "cs2 2026-10-02 21-14-03.mp4"]);
        assert_eq!(v[0].game, "cs2");
        assert_eq!(v[1].duration_secs, 0.0);
        assert_eq!(v[1].size, 10);
        assert!(scan(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
