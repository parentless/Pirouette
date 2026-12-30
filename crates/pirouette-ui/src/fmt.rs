//! Small text formatters shared by the views.
use pirouette_core::discord::MB;

/// "0:58.0": minutes, seconds and tenths.
pub fn time_tenths(secs: f64) -> String {
    let secs = secs.max(0.0);
    let tenths = (secs * 10.0).round() as u64;
    let (m, r) = (tenths / 600, tenths % 600);
    format!("{}:{:02}.{}", m, r / 10, r % 10)
}

/// "0:58": whole seconds, rounded down.
pub fn time_whole(secs: f64) -> String {
    let s = secs.max(0.0).floor() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Megabytes the way Windows and Discord count them: "142 MB", "49.6 MB",
/// "820 KB".
pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / MB as f64;
    if mb >= 100.0 {
        format!("{} MB", mb.round() as u64)
    } else if mb >= 1.0 {
        format!("{mb:.1} MB")
    } else {
        format!("{} KB", (mb * 1024.0).round() as u64)
    }
}

/// Many clips together: "820 MB", "48.4 GB".
pub fn total(bytes: u64) -> String {
    let gb = bytes as f64 / (1024 * MB) as f64;
    if gb >= 0.95 { format!("{gb:.1} GB") } else { size(bytes) }
}

/// How long ago something was: "just now", "5 min ago", "3 days ago".
pub fn ago(secs: u64) -> String {
    let (n, unit) = match secs {
        0..60 => return "just now".into(),
        60..3600 => return format!("{} min ago", secs / 60),
        3600..86_400 => (secs / 3600, "hour"),
        86_400..5_184_000 => (secs / 86_400, "day"),
        _ => (secs / 2_592_000, "month"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// "1 clip", "12 clips".
pub fn clips(n: usize) -> String {
    format!("{n} clip{}", if n == 1 { "" } else { "s" })
}

/// "1 screenshot", "12 screenshots".
pub fn shots(n: usize) -> String {
    format!("{n} screenshot{}", if n == 1 { "" } else { "s" })
}

/// "12 clips", "3 screenshots", "12 clips and 3 screenshots".
pub fn both(clip_count: usize, shot_count: usize) -> String {
    match (clip_count, shot_count) {
        (n, 0) => clips(n),
        (0, n) => shots(n),
        (a, b) => format!("{} and {}", clips(a), shots(b)),
    }
}

/// "Dec 16, 21:14" from a parsed stamp; empty when unknown.
pub fn stamp(s: Option<pirouette_core::clips::Stamp>) -> String {
    const M: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    match s {
        Some(s) if (1..=12).contains(&s.month) => {
            format!("{} {}, {:02}:{:02}", M[s.month as usize - 1], s.day, s.hour, s.minute)
        }
        _ => String::new(),
    }
}

/// A game's name for display. Clips are named after the program, which is
/// usually all lower case.
pub fn game(name: &str) -> String {
    if name.eq_ignore_ascii_case("cs2") {
        return "CS2".into();
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// File name without the ".mp4", or a picture's ".png" or ".jpg".
pub fn stem(file_name: &str) -> &str {
    let known = |x: &str| x == "mp4" || pirouette_core::shots::EXTENSIONS.contains(&x);
    file_name.rsplit_once('.').filter(|(_, x)| known(x)).map_or(file_name, |(stem, _)| stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(time_tenths(58.0), "0:58.0");
        assert_eq!(time_tenths(41.5), "0:41.5");
        assert_eq!(time_tenths(61.26), "1:01.3");
        assert_eq!(time_whole(59.9), "0:59");
    }

    #[test]
    fn game_names() {
        assert_eq!(game("cs2"), "CS2");
        assert_eq!(game("valorant"), "Valorant");
        assert_eq!(game("Apex Legends"), "Apex Legends");
        assert_eq!(game("éon"), "Éon");
        assert_eq!(game(""), "");
    }

    #[test]
    fn ages() {
        let day = 86_400;
        let ages = [0, 59, 60, 3599, 3600, 7200, day, 2 * day, 59 * day, 60 * day, 100 * day].map(ago);
        let wanted = [
            "just now", "just now", "1 min ago", "59 min ago", "1 hour ago", "2 hours ago", "1 day ago", "2 days ago",
            "59 days ago", "2 months ago", "3 months ago",
        ];
        assert_eq!(ages, wanted);
    }

    #[test]
    fn totals() {
        assert_eq!(total(820 * MB), "820 MB");
        assert_eq!(total(48 * 1024 * MB + 410 * MB), "48.4 GB");
        assert_eq!((clips(1).as_str(), clips(12).as_str()), ("1 clip", "12 clips"));
        let all = [both(2, 0), both(0, 1), both(1, 3), both(0, 0)];
        assert_eq!(all, ["2 clips", "1 screenshot", "1 clip and 3 screenshots", "0 clips"]);
    }

    #[test]
    fn stems() {
        let all = ["a 1.mp4", "a 1 (window).png", "b.jpg", "Ace v1.2", "x"].map(stem);
        assert_eq!(all, ["a 1", "a 1 (window)", "b", "Ace v1.2", "x"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(size(142 * MB), "142 MB");
        assert_eq!(size(MB * 496 / 10), "49.6 MB");
        assert_eq!(size(820 * 1024), "820 KB");
        // As Explorer shows it.
        assert_eq!(size(20_000_000), "19.1 MB");
    }
}
