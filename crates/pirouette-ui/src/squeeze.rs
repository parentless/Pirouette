//! Pure maths for "Compress": retry bitrates and overall progress.

use pirouette_core::mp4::Probe;

/// Audio bitrate assumed for the mixed AAC track when planning.
pub const AUDIO_BPS: u32 = 160_000;
/// First try plus three more.
pub const MAX_ATTEMPTS: usize = 4;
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

/// How big a copy should get. Encoders treat a bitrate as the most they may
/// use, and take a lot less for calm footage. So a copy is made to fill its
/// limit, but never beyond what the clip has to give.
pub fn goal(limit: u64, clip: Option<&Probe>) -> u64 {
    clip.map_or(limit, |c| limit.min(c.file_size * if c.hevc { 2 } else { 1 }))
}

/// A copy is close enough to its goal from here on.
const CLOSE: f64 = 0.97;

/// The video bitrate for one more try at `goal`. None if the last one is close
/// enough, or as close as it gets.
/// `tries`: the video bitrate and the file's size of each one so far.
/// `rest`: how much of a file isn't picture, in bytes.
pub fn closer(tries: &[(u32, u64)], rest: u64, goal: u64, limit: u64) -> Option<u32> {
    let &(bps, size) = tries.last()?;
    if tries.len() >= MAX_ATTEMPTS || (size <= limit && size as f64 >= goal as f64 * CLOSE) {
        return None;
    }
    let target = goal as f64 * 0.985;
    let under = tries.iter().filter(|t| t.1 <= limit).max_by_key(|t| t.0);
    let over = tries.iter().filter(|t| t.1 > limit).min_by_key(|t| t.0);
    let next = match (under, over) {
        // It's somewhere in between.
        (Some(&(low, small)), Some(&(high, big))) if low < high => {
            low as f64 + (high - low) as f64 * (target - small as f64) / (big - small) as f64
        }
        // Nothing has fit yet and this is the last try: play it safe.
        (None, _) if tries.len() + 1 == MAX_ATTEMPTS => retry_video_bps(bps, limit, size) as f64,
        _ => {
            // A clip where little happens can't use more than so much.
            if let [.., (bps_before, before), _] = *tries
                && bps > bps_before
                && (size as f64) < before as f64 * (1.0 + (bps as f64 / bps_before as f64 - 1.0) / 10.0)
            {
                return None;
            }
            let picture = |bytes: f64| (bytes - rest as f64).max(1.0);
            // Twice the bits rarely make it exactly twice as big. The last two
            // show how much they do.
            let bend = match *tries {
                [.., (b, s), _] => (picture(size as f64) / picture(s as f64)).ln() / (bps as f64 / b as f64).ln(),
                _ => 1.0,
            };
            let more = (picture(target) / picture(size as f64)).powf(1.0 / bend.clamp(0.2, 2.0));
            bps as f64 * more.clamp(0.2, 5.0)
        }
    };
    Some((next as u32).max(MIN_VIDEO_BPS)).filter(|&n| tries.iter().all(|t| t.0 != n))
}

/// One monotone 0..1 bar across all attempts: the first pass is most of it.
pub fn overall_progress(attempt: usize, p: f32) -> f32 {
    const SPAN: [(f32, f32); MAX_ATTEMPTS] = [(0.0, 0.7), (0.7, 0.87), (0.87, 0.95), (0.95, 1.0)];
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

    /// Tries until there's nothing more to try. `size`: what an encoder makes
    /// of a bitrate.
    fn settle(first: u32, rest: u64, goal: u64, limit: u64, size: impl Fn(u32) -> u64) -> Vec<(u32, u64)> {
        let mut tries = vec![(first, size(first))];
        while let Some(next) = closer(&tries, rest, goal, limit) {
            tries.push((next, size(next)));
        }
        tries
    }

    const LIMIT: u64 = 20 << 20;
    const REST: u64 = 1_000_000;

    #[test]
    fn a_copy_fills_its_size() {
        // Encoders that miss the bitrate by this much, on a 60 s clip. The
        // first is 50 MB that became 7 when 20 were allowed.
        for off in [0.3, 0.5, 0.8, 0.93, 1.0, 1.04, 1.1, 1.4] {
            let tries = settle(2_640_000, REST, LIMIT, LIMIT, |bps| REST + (bps as f64 * off * 60.0 / 8.0) as u64);
            let last = tries.last().unwrap().1;
            assert!(last <= LIMIT && last as f64 >= LIMIT as f64 * CLOSE, "{off}: {tries:?}");
            assert!(tries.len() <= 2, "{off}: {tries:?}");
        }
        // One that gives less and less for more bits, and one that gives more
        // and more.
        for bend in [0.6, 1.5] {
            let tries = settle(2_640_000, REST, LIMIT, LIMIT, |bps| REST + (7e6 * (bps as f64 / 2_640_000.0).powf(bend)) as u64);
            let best = tries.iter().map(|t| t.1).filter(|&s| s <= LIMIT).max().unwrap();
            assert!(best as f64 >= LIMIT as f64 * CLOSE, "{bend}: {tries:?}");
        }
    }

    #[test]
    fn a_copy_that_does_not_get_bigger_is_left_alone() {
        let tries = settle(2_640_000, REST, LIMIT, LIMIT, |bps| 4_000_000 + bps as u64 / 100);
        assert_eq!(tries.len(), 2, "{tries:?}");
        // Always too big: the last try is a careful one.
        let tries = settle(2_640_000, REST, LIMIT, LIMIT, |bps| 30_000_000 + bps as u64);
        assert_eq!(tries.len(), MAX_ATTEMPTS);
        assert!(tries.windows(2).all(|t| t[1].0 < t[0].0), "{tries:?}");
        // It's fine as it is.
        assert_eq!(settle(1_000_000, REST, 9_000_000, LIMIT, |_| 12_000_000).len(), 1);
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
        // And it isn't blown up to fill the limit either.
        assert_eq!(goal(LIMIT, Some(&clip(true, 5_000_000))), 10_000_000);
        assert_eq!(goal(LIMIT, Some(&clip(false, 5_000_000))), 5_000_000);
        assert_eq!(goal(LIMIT, Some(&clip(false, 50_000_000))), LIMIT);
        assert_eq!(goal(LIMIT, None), LIMIT);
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
