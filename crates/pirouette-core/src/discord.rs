//! Sizing for "fits in Discord".

/// 1 MB the way Windows and Discord count it.
pub const MB: u64 = 1 << 20;

/// A size limit from the settings, in bytes.
pub fn limit_bytes(mb: u32) -> u64 {
    mb as u64 * MB
}

/// Fraction of `limit` we aim for. If it's missed, there's another try.
pub const AIM: f32 = 0.99;
/// MP4 container overhead (moov, headers) we allow for.
const OVERHEAD: f64 = 0.01;
/// Audio above this share of the budget gets capped.
const AUDIO_SHARE: f64 = 0.20;
const AUDIO_CAP_BPS: u32 = 96_000;
/// Below this video bitrate the result isn't worth making.
pub const MIN_VIDEO_BPS: u32 = 300_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// Video bitrate to aim for, bits per second.
    pub video_bps: u32,
    /// Audio is kept as-is (copied) unless it alone would blow the budget.
    pub audio_bps: u32,
    /// Fraction of the budget we aim for (leaves room for container overhead
    /// and encoder rate error).
    pub safety: f32,
}

/// Bitrates that should land a clip of `duration_secs` at or under `limit`.
/// Accounts for MP4 overhead and keeps a safety margin. None if even a
/// minimum-quality video can't fit (clip too long).
///
/// Arithmetic, with a `safety` of 0.93: budget = limit * 0.93 / 1.01 bytes for the elementary streams.
/// If audio (audio_bps * duration / 8 bytes) is more than 20% of that budget,
/// audio is capped at 96 kb/s. video_bps = budget * 8 / duration - audio_bps,
/// rounded down; None if under 300 kb/s.
pub fn plan(duration_secs: f64, audio_bps: u32, limit: u64, safety: f32) -> Option<Plan> {
    if !duration_secs.is_finite() || duration_secs <= 0.0 || limit == 0 {
        return None;
    }
    let budget_bytes = limit as f64 * safety as f64 / (1.0 + OVERHEAD);
    let audio_bytes = audio_bps as f64 * duration_secs / 8.0;
    let audio = if audio_bytes > budget_bytes * AUDIO_SHARE { audio_bps.min(AUDIO_CAP_BPS) } else { audio_bps };
    let video = (budget_bytes * 8.0 / duration_secs - audio as f64).floor();
    if video < MIN_VIDEO_BPS as f64 {
        return None;
    }
    Some(Plan { video_bps: video.min(u32::MAX as f64) as u32, audio_bps: audio, safety })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAFETY: f32 = 0.93;

    fn plan(duration_secs: f64, audio_bps: u32, limit: u64) -> Option<Plan> {
        super::plan(duration_secs, audio_bps, limit, SAFETY)
    }

    // Budget for 50 MB: 50_000_000 * 0.93 / 1.01 = 46_039_603.96 bytes
    // = 368_316_831.7 bits.
    const BITS_50MB: f64 = 50_000_000.0 * 0.93 / 1.01 * 8.0;

    #[test]
    fn a_minute_fits_every_size_on_offer() {
        for mb in crate::settings::COMPRESS_SIZES {
            let p = plan(60.0, 160_000, limit_bytes(mb)).unwrap();
            let bytes = (p.video_bps + p.audio_bps) as f64 * 60.0 / 8.0;
            assert!(bytes < limit_bytes(mb) as f64 * 0.95, "{mb} MB: {bytes}");
            let p = super::plan(60.0, 160_000, limit_bytes(mb), AIM).unwrap();
            let part = (p.video_bps + p.audio_bps) as f64 * 60.0 / 8.0 / limit_bytes(mb) as f64;
            assert!((0.97..0.99).contains(&part), "{mb} MB: {part}");
        }
    }

    #[test]
    fn normal_clip_keeps_audio() {
        // 60 s: total = 368_316_831.7 / 60 = 6_138_613 b/s.
        // audio = 192_000 b/s * 60 / 8 = 1_440_000 B, far below 20% of 46 MB.
        // video = 6_138_613.86 - 192_000 = 5_946_613 (floored).
        let p = plan(60.0, 192_000, 50_000_000).unwrap();
        assert_eq!(p.audio_bps, 192_000);
        assert_eq!(p.video_bps, (BITS_50MB / 60.0 - 192_000.0).floor() as u32);
        assert_eq!(p.video_bps, 5_946_613);
        assert_eq!(p.safety, 0.93);
    }

    #[test]
    fn long_clip_caps_audio() {
        // 3600 s: total = 368_316_831.7 / 3600 = 102_310 b/s.
        // audio = 192_000 * 3600 / 8 = 86_400_000 B > 20% of 46 MB (9.2 MB)
        // so audio -> 96_000. video = 102_310 - 96_000 < 300_000 -> None.
        assert_eq!(plan(3600.0, 192_000, 50_000_000), None);
    }

    #[test]
    fn audio_cap_applies_when_over_a_fifth() {
        // 600 s: total = 613_861.4 b/s. audio = 192_000 * 600 / 8 = 14_400_000 B
        // > 9_207_920.8 B (20% of budget), so audio -> 96_000.
        // video = 613_861.38 - 96_000 = 517_861 (floored).
        let p = plan(600.0, 192_000, 50_000_000).unwrap();
        assert_eq!(p.audio_bps, 96_000);
        assert_eq!(p.video_bps, 517_861);
    }

    #[test]
    fn low_audio_is_never_raised() {
        // Cap only lowers: 64 kb/s stays 64 kb/s even when over 20%.
        // 3000 s: budget 46_039_604 B, 20% = 9_207_921 B, audio = 64_000*3000/8 = 24_000_000 B.
        // total = 122_772 b/s -> video negative -> None.
        assert_eq!(plan(3000.0, 64_000, 50_000_000), None);
        // 400 s with 64k audio: 3_200_000 B < 9.2 MB: kept. total = 920_792 b/s, video = 856_792.
        let p = plan(400.0, 64_000, 50_000_000).unwrap();
        assert_eq!((p.audio_bps, p.video_bps), (64_000, 856_792));
    }

    #[test]
    fn minimum_video_bitrate_boundary() {
        // Find a duration where video lands just above/below 300 kb/s with 0 audio:
        // total = 368_316_831.7 / d. d = 1227 -> 300_177 (ok); d = 1228 -> 299_932 (None).
        assert!(plan(1227.0, 0, 50_000_000).is_some());
        assert_eq!(plan(1228.0, 0, 50_000_000), None);
    }

    #[test]
    fn bad_input_is_none() {
        assert_eq!(plan(0.0, 1, 50_000_000), None);
        assert_eq!(plan(-1.0, 1, 50_000_000), None);
        assert_eq!(plan(f64::NAN, 1, 50_000_000), None);
        assert_eq!(plan(10.0, 1, 0), None);
    }

    #[test]
    fn other_limits() {
        // 10 MB tier, 30 s: budget = 10_000_000 * 0.93 / 1.01 = 9_207_920.8 B
        // = 73_663_366 bits; /30 = 2_455_445 b/s; audio 128k: 480_000 B < 20%.
        // video = 2_455_445.5 - 128_000 = 2_327_445.
        let p = plan(30.0, 128_000, 10_000_000).unwrap();
        assert_eq!(p.video_bps, 2_327_445);
    }
}
