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

/// The playhead stays inside the trim. Not `clamp`, which panics if the ends
/// ever cross.
pub fn within(t: f64, start: f64, end: f64) -> f64 {
    t.max(start).min(end)
}

/// What a press at `x` (pixels from the timeline's left edge) grabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Start,
    End,
    Playhead,
}

/// Width of a handle. It sits inside the selection: the start handle right of
/// its edge, the end handle left of its edge.
pub const HANDLE_W: f32 = 9.0;
/// How far a handle can be grabbed outside and inside its edge.
pub const GRAB_OUT: f32 = 6.0;
pub const GRAB_IN: f32 = 15.0;

/// What a press at `x` grabs. When both handles are within reach, the half
/// of the selection that was pressed decides.
pub fn hit_test(x: f32, start_x: f32, end_x: f32) -> Grab {
    let in_start = x >= start_x - GRAB_OUT && x <= start_x + GRAB_IN;
    let in_end = x >= end_x - GRAB_IN && x <= end_x + GRAB_OUT;
    match (in_start, in_end) {
        (true, true) => {
            if x < (start_x + end_x) / 2.0 { Grab::Start } else { Grab::End }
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
    fn playhead_stays_in_the_trim() {
        assert_eq!(within(1.0, 3.0, 9.0), 3.0);
        assert_eq!(within(5.0, 3.0, 9.0), 5.0);
        assert_eq!(within(12.0, 3.0, 9.0), 9.0);
        assert_eq!(within(5.0, 9.0, 3.0), 3.0);
    }

    #[test]
    fn hit_testing() {
        // start edge at 100, end edge at 300
        assert_eq!(hit_test(104.0, 100.0, 300.0), Grab::Start);
        assert_eq!(hit_test(296.0, 100.0, 300.0), Grab::End);
        assert_eq!(hit_test(200.0, 100.0, 300.0), Grab::Playhead);
        assert_eq!(hit_test(120.0, 100.0, 300.0), Grab::Playhead);
        assert_eq!(hit_test(280.0, 100.0, 300.0), Grab::Playhead);
    }

    #[test]
    fn handles_can_be_grabbed_at_the_ends() {
        // Selection covering a whole 626 px strip.
        for x in [-6.0, 0.0, 4.0, 9.0, 15.0] {
            assert_eq!(hit_test(x, 0.0, 626.0), Grab::Start, "{x}");
        }
        for x in [611.0, 617.0, 626.0, 632.0] {
            assert_eq!(hit_test(x, 0.0, 626.0), Grab::End, "{x}");
        }
    }

    #[test]
    fn close_handles_split_at_the_middle() {
        // One second of a long clip: 10 px between the edges.
        assert_eq!(hit_test(101.0, 100.0, 110.0), Grab::Start);
        assert_eq!(hit_test(109.0, 100.0, 110.0), Grab::End);
        assert_eq!(hit_test(96.0, 100.0, 110.0), Grab::Start);
        assert_eq!(hit_test(114.0, 100.0, 110.0), Grab::End);
        // Even on top of each other both can be had.
        assert_eq!(hit_test(98.0, 100.0, 100.0), Grab::Start);
        assert_eq!(hit_test(102.0, 100.0, 100.0), Grab::End);
    }

    #[test]
    fn strip_and_estimate() {
        let t = strip_times(10.0, 5);
        assert_eq!(t.len(), 5);
        assert!((t[0] - 1.0).abs() < 1e-9 && (t[4] - 9.0).abs() < 1e-9);
        assert_eq!(proportional_size(142_000_000, 0.0, 29.0, 58.0), 71_000_000);
    }
}
