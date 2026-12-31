//! Pure logic for the clips tab: filtering, grid geometry, cache keys.
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use pirouette_core::clips::{ClipInfo, newest_first};
use pirouette_core::recycled::Deleted;

pub const ALL: &str = "All";
pub const CARD_MIN_W: f32 = 190.0;
pub const GAP_X: f32 = 14.0;
pub const GAP_Y: f32 = 18.0;
/// Everything under a card's picture: gap, bar, gap, title, details.
pub const META_H: f32 = 48.0;

/// Whether a search for `query` finds this clip: by its file name or its game.
pub fn matches(clip: &ClipInfo, query: &str) -> bool {
    query.is_empty() || format!("{} {}", crate::fmt::stem(&clip.file_name), clip.game).to_lowercase().contains(&query.to_lowercase())
}

/// Whether a clip is one of `filter`: "All" or a game, case-insensitive.
pub fn is_in(clip: &ClipInfo, filter: &str) -> bool {
    filter == ALL || clip.game.eq_ignore_ascii_case(filter)
}

/// A place in a grid: one that's there, or a deleted one that's still shown.
/// The numbers are places in the list of clips and of what was deleted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cell {
    Live(usize),
    Gone(usize),
}

/// The `gone` ones back where they were between the `visible` ones.
pub fn weave(clips: &[ClipInfo], visible: &[usize], bin: &[Deleted], gone: Vec<usize>) -> Vec<Cell> {
    let mut cells: Vec<Cell> = visible.iter().map(|&i| Cell::Live(i)).collect();
    if !gone.is_empty() {
        cells.extend(gone.into_iter().map(Cell::Gone));
        let clip = |cell: &Cell| match *cell {
            Cell::Live(i) => &clips[i],
            Cell::Gone(i) => &bin[i].clip,
        };
        cells.sort_by(|a, b| newest_first(clip(a), clip(b)));
    }
    cells
}

/// Indices of the clips shown for `filter` ("All" or a game, case-insensitive)
/// whose file name or game contains `query`.
pub fn visible(clips: &[ClipInfo], filter: &str, query: &str) -> Vec<usize> {
    clips
        .iter()
        .enumerate()
        .filter(|(_, c)| is_in(c, filter))
        .filter(|(_, c)| matches(c, query))
        .map(|(i, _)| i)
        .collect()
}

/// How many columns fit with the usual clip names ("valorant 2026-12-26 20-31-44") uncut.
pub fn columns(avail_w: f32) -> usize {
    (((avail_w + GAP_X) / (CARD_MIN_W + GAP_X)).floor() as usize).max(1)
}

pub fn card_width(avail_w: f32, cols: usize) -> f32 {
    ((avail_w - GAP_X * (cols as f32 - 1.0)) / cols as f32).max(1.0)
}

/// Height of one card: 16:9 picture + caption.
pub fn card_height(card_w: f32) -> f32 {
    (card_w * 9.0 / 16.0).round() + META_H
}

/// Next focused index when moving by arrow key inside `n` cards.
pub fn move_focus(cur: Option<usize>, n: usize, cols: usize, dx: i32, dy: i32) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let Some(i) = cur else { return Some(0) };
    let step = dx as i64 + dy as i64 * cols as i64;
    let j = (i as i64 + step).clamp(0, n as i64 - 1) as usize;
    Some(j)
}

/// Stable (across runs) cache key for a thumbnail: path + mtime + size.
pub fn thumb_key(path: &Path, modified: SystemTime, size: u64) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
        }
    };
    feed(path.to_string_lossy().as_bytes());
    let ns = modified.duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    feed(&ns.to_le_bytes());
    feed(&size.to_le_bytes());
    format!("{h:016x}")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::path::PathBuf;

    pub fn clip(game: &str) -> ClipInfo {
        ClipInfo {
            path: PathBuf::from(format!("{game}.mp4")),
            file_name: format!("{game}.mp4"),
            game: game.into(),
            taken: None,
            modified: UNIX_EPOCH,
            size: 1,
            duration_secs: 1.0,
            width: 0,
            height: 0,
            fps: 0.0,
            audio_tracks: 0,
        }
    }

    #[test]
    fn filter_is_case_insensitive() {
        let v = [clip("cs2"), clip("Valorant"), clip("CS2")];
        assert_eq!(visible(&v, ALL, ""), vec![0, 1, 2]);
        assert_eq!(visible(&v, "CS2", ""), vec![0, 2]);
        assert!(visible(&v, "apex", "").is_empty());
    }

    #[test]
    fn search_matches_name_and_game_within_the_filter() {
        let mut v = [clip("cs2"), clip("Valorant"), clip("CS2")];
        v[2].file_name = "Ace on B site.mp4".into();
        assert_eq!(visible(&v, ALL, "ACE"), vec![2]);
        assert_eq!(visible(&v, ALL, "valo"), vec![1]);
        assert_eq!(visible(&v, ALL, "cs2"), vec![0, 2]);
        assert_eq!(visible(&v, "Valorant", "ace"), Vec::<usize>::new());
        // The extension is not part of the name.
        assert!(visible(&v, ALL, "mp4").is_empty());
    }

    #[test]
    fn grid_columns() {
        // The default window leaves 626 px of grid.
        // A new window (1120 wide), and the 860 it used to be.
        assert_eq!(columns(886.0), 4);
        assert_eq!(columns(626.0), 3);
        assert_eq!(columns(100.0), 1);
        let w = card_width(626.0, 3);
        assert!((w - 199.333).abs() < 0.01);
        assert_eq!(card_height(240.0), 135.0 + META_H);
    }

    #[test]
    fn arrow_focus() {
        assert_eq!(move_focus(None, 5, 3, 1, 0), Some(0));
        assert_eq!(move_focus(Some(1), 5, 3, 0, 1), Some(4));
        assert_eq!(move_focus(Some(4), 5, 3, 0, 1), Some(4));
        assert_eq!(move_focus(Some(0), 5, 3, -1, 0), Some(0));
        assert_eq!(move_focus(Some(0), 0, 3, 1, 0), None);
    }

    #[test]
    fn thumb_key_changes_with_inputs() {
        let p = Path::new("a.mp4");
        let k1 = thumb_key(p, UNIX_EPOCH, 10);
        assert_eq!(k1, thumb_key(p, UNIX_EPOCH, 10));
        assert_ne!(k1, thumb_key(p, UNIX_EPOCH, 11));
        assert_ne!(k1, thumb_key(Path::new("b.mp4"), UNIX_EPOCH, 10));
        assert_ne!(k1, thumb_key(p, UNIX_EPOCH + std::time::Duration::from_secs(1), 10));
    }
}
