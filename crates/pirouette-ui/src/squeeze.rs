//! Pure maths for "Compress for Discord": retry bitrates and overall progress.

use pirouette_core::mp4::Probe;

/// Audio bitrate assumed for the mixed AAC track when planning.
pub const AUDIO_BPS: u32 = 160_000;
/// First try plus two retries.
pub const MAX_ATTEMPTS: usize = 3;
/// Never aim below this video bitrate (bits per second).
pub const MIN_VIDEO_BPS: u32 = 150_000;

/// `planned`, but for an HEVC clip that would have fit as it is, only what
/// H.264 needs to look the same.
pub fn enough(planned: u32, clip: &Probe) -> u32 {
    if !clip.hevc {
        return planned;
    }
    let bps = clip.file_size as f64 * 8.0 / clip.duration_secs.max(0.1);
    planned.min((bps * 2.0) as u32).max(MIN_VIDEO_BPS)
}

/// Next video bitrate after an attempt produced `actual` bytes for a `limit`:
/// scale by limit/actual and take 10 % off for headroom.
pub fn retry_video_bps(video_bps: u32, limit: u64, actual: u64) -> u32 {
    if actual == 0 {
        return video_bps;
    }
    let next = video_bps as f64 * 0.9 * limit as f64 / actual as f64;
    (next as u32).clamp(MIN_VIDEO_BPS, video_bps)
}

/// One monotone 0..1 bar across all attempts: the first pass is most of it.
pub fn overall_progress(attempt: usize, p: f32) -> f32 {
    const SPAN: [(f32, f32); MAX_ATTEMPTS] = [(0.0, 0.8), (0.8, 0.9), (0.9, 1.0)];
    let (a, b) = SPAN[attempt.min(MAX_ATTEMPTS - 1)];
    a + (b - a) * p.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_shrinks_bitrate_with_headroom() {
        // 10 % over the limit: 0.9 * 50/55 = 0.818
        let n = retry_video_bps(10_000_000, 50_000_000, 55_000_000);
        assert!((8_170_000..8_190_000).contains(&n), "{n}");
        // never goes up, never below the floor
        assert!(retry_video_bps(1_000_000, 50_000_000, 40_000_000) <= 1_000_000);
        assert_eq!(retry_video_bps(200_000, 50_000_000, 500_000_000), MIN_VIDEO_BPS);
        assert_eq!(retry_video_bps(5_000_000, 50_000_000, 0), 5_000_000);
    }

    #[test]
    fn a_small_hevc_clip_does_not_grow_to_the_limit() {
        let clip = |hevc, file_size| Probe {
            duration_secs: 10.0,
            width: 1920,
            height: 1080,
            fps: 60.0,
            keyframes: vec![0.0],
            audio_tracks: 1,
            audio_names: vec!["Audio".into()],
            file_size,
            hevc,
        };
        // 10 MB in 10 s is 8 Mbps.
        assert_eq!(enough(37_000_000, &clip(true, 10_000_000)), 16_000_000);
        assert_eq!(enough(5_000_000, &clip(true, 10_000_000)), 5_000_000);
        assert_eq!(enough(37_000_000, &clip(false, 10_000_000)), 37_000_000);
        assert_eq!(enough(37_000_000, &clip(true, 0)), MIN_VIDEO_BPS);
    }

    #[test]
    fn progress_is_monotone_across_attempts() {
        let mut prev = 0.0;
        for a in 0..MAX_ATTEMPTS {
            for i in 0..=10 {
                let v = overall_progress(a, i as f32 / 10.0);
                assert!(v >= prev - 1e-6);
                prev = v;
            }
        }
        assert!((prev - 1.0).abs() < 1e-6);
    }
}
