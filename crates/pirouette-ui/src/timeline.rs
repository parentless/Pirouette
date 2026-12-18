//! Pure timeline maths for the trim editor: pixel/time mapping, snapping,
//! handle limits and nudging. No GPUI types so it is unit-tested.

/// A trim can never be shorter than this (seconds).
pub const MIN_LEN: f64 = 1.0;
/// The end handle snaps to this grid (seconds).
pub const END_GRID: f64 = 0.1;

pub fn x_to_time(x: f32, width: f32, duration: f64) -> f64 {
    if width <= 0.0 {
        return 0.0;
    }
    ((x / width) as f64 * duration).clamp(0.0, duration)
}

pub fn time_to_frac(t: f64, duration: f64) -> f32 {
    if duration <= 0.0 { 0.0 } else { (t / duration).clamp(0.0, 1.0) as f32 }
}

/// Latest keyframe at or before `t`; whole seconds when the list is empty
/// (Pirouette writes a keyframe every second).
pub fn keyframe_at_or_before(keyframes: &[f64], t: f64) -> f64 {
    if keyframes.is_empty() {
        return t.floor().max(0.0);
    }
    // partition_point: first index with kf > t (+epsilon for float noise)
    let i = keyframes.partition_point(|&k| k <= t + 1e-6);
    if i == 0 { keyframes[0] } else { keyframes[i - 1] }
}

/// Start handle: snap back to a keyframe, but stay at least MIN_LEN before `end`.
pub fn snap_start(keyframes: &[f64], t: f64, end: f64) -> f64 {
    let limit = (end - MIN_LEN).max(0.0);
    keyframe_at_or_before(keyframes, t.min(limit).max(0.0))
}

/// End handle: 0.1 s grid, at least MIN_LEN after `start`, at most `duration`.
pub fn snap_end(t: f64, start: f64, duration: f64) -> f64 {
    let t = (t / END_GRID).round() * END_GRID;
    let lo = (start + MIN_LEN).min(duration);
    // round to avoid 41.50000000001 style noise
    ((t.clamp(lo, duration)) * 10.0).round() / 10.0
}

/// Playhead nudge: 0.1 s, or 1 s with Shift. Kept inside the whole clip.
pub fn nudge(t: f64, dir: i32, shift: bool, duration: f64) -> f64 {
    let step = if shift { 1.0 } else { 0.1 };
    (((t + dir as f64 * step) * 10.0).round() / 10.0).clamp(0.0, duration)
}

/// What a press at `x` (pixels from the timeline's left edge) grabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Start,
    End,
    Playhead,
}

/// Handles are 14 px wide: the start handle sits left of its edge, the end
/// handle right of its edge. Closest wins when they overlap.
pub fn hit_test(x: f32, start_x: f32, end_x: f32) -> Grab {
    const W: f32 = 14.0;
    let in_start = x >= start_x - W - 2.0 && x <= start_x + 2.0;
    let in_end = x >= end_x - 2.0 && x <= end_x + W + 2.0;
    match (in_start, in_end) {
        (true, true) => {
            if (x - start_x).abs() <= (x - end_x).abs() { Grab::Start } else { Grab::End }
        }
        (true, false) => Grab::Start,
        (false, true) => Grab::End,
        _ => Grab::Playhead,
    }
}

/// Evenly spaced sample times (centres of `n` equal slices) for the strip.
pub fn strip_times(duration: f64, n: usize) -> Vec<f64> {
    (0..n).map(|i| (i as f64 + 0.5) / n as f64 * duration).collect()
}

/// Rough size when the exact estimate is not in yet: share of the file by time.
pub fn proportional_size(file_size: u64, start: f64, end: f64, duration: f64) -> u64 {
    if duration <= 0.0 {
        return file_size;
    }
    (file_size as f64 * ((end - start) / duration).clamp(0.0, 1.0)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping() {
        assert_eq!(x_to_time(50.0, 100.0, 58.0), 29.0);
        assert_eq!(x_to_time(-5.0, 100.0, 58.0), 0.0);
        assert_eq!(x_to_time(500.0, 100.0, 58.0), 58.0);
        assert_eq!(time_to_frac(29.0, 58.0), 0.5);
    }

    #[test]
    fn start_snaps_back_to_keyframe() {
        let kf = [0.0, 2.0, 4.0, 6.5, 9.0];
        assert_eq!(snap_start(&kf, 6.4, 20.0), 4.0);
        assert_eq!(snap_start(&kf, 6.5, 20.0), 6.5);
        assert_eq!(snap_start(&kf, -1.0, 20.0), 0.0);
        // Not closer than MIN_LEN to the end: 9.0 is allowed only if end >= 10.
        assert_eq!(snap_start(&kf, 9.5, 9.6), 6.5);
        assert_eq!(snap_start(&kf, 9.5, 10.0), 9.0);
    }

    #[test]
    fn start_without_keyframes_uses_whole_seconds() {
        assert_eq!(snap_start(&[], 4.9, 30.0), 4.0);
    }

    #[test]
    fn end_snaps_to_tenths_and_min_length() {
        assert_eq!(snap_end(41.52, 4.0, 58.0), 41.5);
        assert_eq!(snap_end(4.2, 4.0, 58.0), 5.0);
        assert_eq!(snap_end(99.0, 4.0, 58.0), 58.0);
        assert_eq!(snap_end(0.0, 0.0, 0.5), 0.5);
    }

    #[test]
    fn nudging() {
        assert_eq!(nudge(1.0, -1, false, 58.0), 0.9);
        assert_eq!(nudge(0.0, -1, true, 58.0), 0.0);
        assert_eq!(nudge(57.5, 1, true, 58.0), 58.0);
    }

    #[test]
    fn hit_testing() {
        // start edge at 100, end edge at 300
        assert_eq!(hit_test(95.0, 100.0, 300.0), Grab::Start);
        assert_eq!(hit_test(305.0, 100.0, 300.0), Grab::End);
        assert_eq!(hit_test(200.0, 100.0, 300.0), Grab::Playhead);
        // overlapping handles: closest edge wins
        assert_eq!(hit_test(101.0, 100.0, 101.0), Grab::End);
        assert_eq!(hit_test(99.0, 100.0, 101.0), Grab::Start);
    }

    #[test]
    fn strip_and_estimate() {
        let t = strip_times(10.0, 5);
        assert_eq!(t.len(), 5);
        assert!((t[0] - 1.0).abs() < 1e-9 && (t[4] - 9.0).abs() < 1e-9);
        assert_eq!(proportional_size(142_000_000, 0.0, 29.0, 58.0), 71_000_000);
    }
}
