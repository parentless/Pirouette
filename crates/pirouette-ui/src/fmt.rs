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

/// File name without the ".mp4".
pub fn stem(file_name: &str) -> &str {
    file_name.strip_suffix(".mp4").unwrap_or(file_name)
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
    fn sizes() {
        assert_eq!(size(142 * MB), "142 MB");
        assert_eq!(size(MB * 496 / 10), "49.6 MB");
        assert_eq!(size(820 * 1024), "820 KB");
        // As Explorer shows it.
        assert_eq!(size(20_000_000), "19.1 MB");
    }
}
