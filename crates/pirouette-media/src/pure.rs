//! Platform-independent helpers: time math, pixel conversion and scaling,
//! bitrate clamping. Kept free of Media Foundation so they are unit tested on
//! any host.

/// Media Foundation time unit: 100 ns ticks.
pub const HNS_PER_SEC: i64 = 10_000_000;

pub fn secs_to_hns(secs: f64) -> i64 {
    if !secs.is_finite() {
        return 0;
    }
    (secs * HNS_PER_SEC as f64).round().clamp(0.0, i64::MAX as f64 / 2.0) as i64
}

pub fn hns_to_secs(hns: i64) -> f64 {
    hns as f64 / HNS_PER_SEC as f64
}

/// Where a sample sits relative to the kept range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    /// Entirely before `start`: drop and keep reading.
    Before,
    /// Keep; the value is the new timestamp (output starts at 0).
    Keep(i64),
    /// At or after `end`: the stream is finished.
    After,
}

/// Decide what to do with a video frame at `t` lasting `dur` (0 = unknown).
/// A frame that is still on screen at `start` is kept (shown from 0).
pub fn video_window(t: i64, dur: i64, start: i64, end: i64) -> Window {
    if t >= end {
        Window::After
    } else if t < start && t.saturating_add(dur.max(0)) <= start {
        Window::Before
    } else {
        Window::Keep((t - start).max(0))
    }
}

/// Which part of a PCM sample to keep: (frames to skip, frames to keep, new
/// timestamp). None when the whole sample is outside [start, end).
pub fn audio_window(t: i64, frames: u64, rate: u32, start: i64, end: i64) -> Option<(u64, u64, i64)> {
    if rate == 0 || frames == 0 {
        return None;
    }
    let rate = rate as i128;
    let hns = HNS_PER_SEC as i128;
    // First frame index (ceil) at or after `start`, last (exclusive) before `end`.
    let skip = if t < start { ((start - t) as i128 * rate + hns - 1) / hns } else { 0 };
    let limit = if end > t { ((end - t) as i128 * rate) / hns } else { 0 };
    let limit = limit.min(frames as i128);
    if skip >= limit {
        return None;
    }
    let new_t = t as i128 + skip * hns / rate;
    Some((skip as u64, (limit - skip) as u64, (new_t - start as i128).max(0) as i64))
}

/// Progress through the kept range, clamped to 0..=1.
pub fn progress(sample_time: i64, start: i64, end: i64) -> f32 {
    if end <= start {
        return 1.0;
    }
    (((sample_time - start) as f64) / ((end - start) as f64)).clamp(0.0, 1.0) as f32
}

/// Video bitrate the encoders accept sensibly.
pub fn clamp_video_bps(bps: u32) -> u32 {
    bps.clamp(100_000, 200_000_000)
}

/// The AAC encoder MFT only takes 96/128/160/192 kbit/s for 48 kHz stereo;
/// pick the nearest.
pub fn snap_audio_bps(bps: u32) -> u32 {
    const OK: [u32; 4] = [96_000, 128_000, 160_000, 192_000];
    let mut best = OK[0];
    for v in OK {
        if bps.abs_diff(v) < bps.abs_diff(best) {
            best = v;
        }
    }
    best
}

/// Keyframe interval in frames for roughly two seconds.
pub fn gop_frames(fps_num: u32, fps_den: u32) -> u32 {
    if fps_den == 0 {
        return 60;
    }
    ((2.0 * fps_num as f64 / fps_den as f64).round() as u32).clamp(1, 600)
}

/// Even dimensions an NV12 H.264 encoder can take (odd sizes are rejected).
pub fn is_encodable(w: u32, h: u32) -> bool {
    w >= 16 && h >= 16 && w % 2 == 0 && h % 2 == 0
}

/// Output size for a thumbnail/preview: never upscales, keeps aspect ratio.
/// `max_width == 0` means "no limit".
pub fn target_size(sw: u32, sh: u32, max_width: u32) -> (u32, u32) {
    if sw == 0 || sh == 0 {
        return (0, 0);
    }
    if max_width == 0 || max_width >= sw {
        return (sw, sh);
    }
    let h = ((sh as u64 * max_width as u64 + sw as u64 / 2) / sw as u64).max(1) as u32;
    (max_width, h)
}

/// Convert BGRA/BGRX (alpha ignored, output opaque) to straight RGBA while
/// box-filter downscaling to `dw` x `dh`.
///
/// `stride` is in bytes. Negative means bottom-up: the first row in `src` is
/// the bottom row of the picture and rows are `-stride` apart.
pub fn bgra_to_rgba_scaled(src: &[u8], stride: i32, sw: u32, sh: u32, dw: u32, dh: u32) -> Result<Vec<u8>, String> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || dw > sw || dh > sh {
        return Err(format!("bad frame geometry {sw}x{sh} -> {dw}x{dh}"));
    }
    let pitch = stride.unsigned_abs() as usize;
    let row_bytes = sw as usize * 4;
    if pitch < row_bytes {
        return Err(format!("stride {stride} smaller than a row ({row_bytes} bytes)"));
    }
    let need = pitch * (sh as usize - 1) + row_bytes;
    if src.len() < need {
        return Err(format!("frame buffer too small: {} < {need} bytes", src.len()));
    }
    let row = |y: u32| -> &[u8] {
        let r = if stride < 0 { sh - 1 - y } else { y } as usize;
        &src[r * pitch..r * pitch + row_bytes]
    };
    let mut out = vec![0u8; dw as usize * dh as usize * 4];
    if dw == sw && dh == sh {
        for y in 0..sh {
            let s = row(y);
            let d = &mut out[y as usize * row_bytes..(y as usize + 1) * row_bytes];
            for (dp, sp) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                dp.copy_from_slice(&[sp[2], sp[1], sp[0], 255]);
            }
        }
        return Ok(out);
    }
    // Source column ranges are the same for every row: compute once.
    let xs: Vec<(usize, usize)> = (0..dw as u64)
        .map(|dx| {
            let x0 = (dx * sw as u64 / dw as u64) as usize;
            let x1 = (((dx + 1) * sw as u64 / dw as u64) as usize).max(x0 + 1).min(sw as usize);
            (x0, x1)
        })
        .collect();
    let mut acc = vec![[0u32; 3]; dw as usize];
    for dy in 0..dh as u64 {
        let y0 = (dy * sh as u64 / dh as u64) as u32;
        let y1 = (((dy + 1) * sh as u64 / dh as u64) as u32).max(y0 + 1).min(sh);
        acc.iter_mut().for_each(|a| *a = [0; 3]);
        for y in y0..y1 {
            let s = row(y);
            for (a, &(x0, x1)) in acc.iter_mut().zip(&xs) {
                for px in s[x0 * 4..x1 * 4].chunks_exact(4) {
                    a[0] += px[2] as u32;
                    a[1] += px[1] as u32;
                    a[2] += px[0] as u32;
                }
            }
        }
        let d = &mut out[dy as usize * dw as usize * 4..(dy as usize + 1) * dw as usize * 4];
        for ((dp, a), &(x0, x1)) in d.chunks_exact_mut(4).zip(&acc).zip(&xs) {
            let n = ((y1 - y0) as usize * (x1 - x0)) as u32;
            dp[0] = ((a[0] + n / 2) / n) as u8;
            dp[1] = ((a[1] + n / 2) / n) as u8;
            dp[2] = ((a[2] + n / 2) / n) as u8;
            dp[3] = 255;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_conversion_round_trips() {
        assert_eq!(secs_to_hns(1.5), 15_000_000);
        assert_eq!(secs_to_hns(-3.0), 0);
        assert_eq!(secs_to_hns(f64::NAN), 0);
        assert!((hns_to_secs(15_000_000) - 1.5).abs() < 1e-12);
    }

    #[test]
    fn progress_is_clamped() {
        assert_eq!(progress(50, 0, 100), 0.5);
        assert_eq!(progress(-5, 0, 100), 0.0);
        assert_eq!(progress(500, 0, 100), 1.0);
        assert_eq!(progress(150, 100, 200), 0.5);
        assert_eq!(progress(10, 100, 100), 1.0);
    }

    #[test]
    fn video_window_shifts_and_drops() {
        let s = 10 * HNS_PER_SEC;
        let e = 20 * HNS_PER_SEC;
        let f = HNS_PER_SEC / 60;
        assert_eq!(video_window(s - 5 * f, f, s, e), Window::Before);
        // Frame that straddles `start` is kept and shown from 0.
        assert_eq!(video_window(s - f / 2, f, s, e), Window::Keep(0));
        assert_eq!(video_window(s, f, s, e), Window::Keep(0));
        assert_eq!(video_window(s + 3 * f, f, s, e), Window::Keep(3 * f));
        assert_eq!(video_window(e, f, s, e), Window::After);
        // Unknown duration: strictly earlier frames are dropped.
        assert_eq!(video_window(s - 1, 0, s, e), Window::Before);
    }

    #[test]
    fn audio_window_trims_both_ends() {
        let rate = 48_000u32;
        let hns = HNS_PER_SEC;
        // Sample covers 9.99 s .. 10.01 s (960 frames); start at 10 s.
        let t = 99_900_000i64; // 9.99 s
        let (skip, keep, nt) = audio_window(t, 960, rate, 10 * hns, 20 * hns).unwrap();
        assert_eq!(skip, 480);
        assert_eq!(keep, 480);
        assert_eq!(nt, 0);
        // Entirely before.
        assert_eq!(audio_window(0, 960, rate, 10 * hns, 20 * hns), None);
        // Entirely after.
        assert_eq!(audio_window(20 * hns, 960, rate, 10 * hns, 20 * hns), None);
        // Straddles the end: keep the first half only.
        let (skip, keep, nt) = audio_window(20 * hns - hns / 100, 960, rate, 10 * hns, 20 * hns).unwrap();
        assert_eq!((skip, keep), (0, 480));
        assert_eq!(nt, 10 * hns - hns / 100);
        // Fully inside, untouched.
        let (skip, keep, nt) = audio_window(12 * hns, 960, rate, 10 * hns, 20 * hns).unwrap();
        assert_eq!((skip, keep, nt), (0, 960, 2 * hns));
    }

    #[test]
    fn bitrates_clamp_and_snap() {
        assert_eq!(clamp_video_bps(0), 100_000);
        assert_eq!(clamp_video_bps(8_000_000), 8_000_000);
        assert_eq!(clamp_video_bps(u32::MAX), 200_000_000);
        assert_eq!(snap_audio_bps(0), 96_000);
        assert_eq!(snap_audio_bps(128_000), 128_000);
        assert_eq!(snap_audio_bps(150_000), 160_000);
        assert_eq!(snap_audio_bps(1_000_000), 192_000);
    }

    #[test]
    fn gop_is_about_two_seconds() {
        assert_eq!(gop_frames(60, 1), 120);
        assert_eq!(gop_frames(30000, 1001), 60);
        assert_eq!(gop_frames(0, 1), 1);
        assert_eq!(gop_frames(60, 0), 60);
    }

    #[test]
    fn encodable_sizes() {
        assert!(is_encodable(1920, 1080));
        assert!(!is_encodable(1921, 1080));
        assert!(!is_encodable(8, 8));
    }

    #[test]
    fn target_size_keeps_aspect_and_never_upscales() {
        assert_eq!(target_size(1920, 1080, 480), (480, 270));
        assert_eq!(target_size(1920, 1080, 4000), (1920, 1080));
        assert_eq!(target_size(1920, 1080, 0), (1920, 1080));
        assert_eq!(target_size(10, 1000, 1), (1, 100));
        assert_eq!(target_size(1000, 1, 10), (10, 1));
        assert_eq!(target_size(0, 5, 10), (0, 0));
    }

    fn pic() -> Vec<u8> {
        // 2x2, rows: top = [red, green], bottom = [blue, white] as BGRA.
        vec![
            0, 0, 255, 7, /**/ 0, 255, 0, 7, //
            255, 0, 0, 7, /**/ 255, 255, 255, 7,
        ]
    }

    #[test]
    fn swizzles_top_down() {
        let out = bgra_to_rgba_scaled(&pic(), 8, 2, 2, 2, 2).unwrap();
        assert_eq!(out, vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn flips_bottom_up() {
        // Same picture stored bottom row first.
        let p = pic();
        let mut flipped = p[8..].to_vec();
        flipped.extend_from_slice(&p[..8]);
        let a = bgra_to_rgba_scaled(&flipped, -8, 2, 2, 2, 2).unwrap();
        let b = bgra_to_rgba_scaled(&p, 8, 2, 2, 2, 2).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn honours_row_padding() {
        // stride 12 for 2 pixels (8 bytes) per row: 4 padding bytes.
        let mut buf = vec![99u8; 12 + 8];
        buf[..8].copy_from_slice(&[0, 0, 255, 0, 0, 0, 255, 0]);
        buf[12..20].copy_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0]);
        let out = bgra_to_rgba_scaled(&buf, 12, 2, 2, 2, 2).unwrap();
        assert_eq!(out, vec![255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn downscale_averages_blocks() {
        // 2x2 -> 1x1 averages the four pixels.
        let out = bgra_to_rgba_scaled(&pic(), 8, 2, 2, 1, 1).unwrap();
        // R: (255+0+0+255)/4=127.5->128, G: (0+255+0+255)/4=128, B: (0+0+255+255)/4=128
        assert_eq!(out, vec![128, 128, 128, 255]);
    }

    #[test]
    fn rejects_short_buffers_and_bad_geometry() {
        assert!(bgra_to_rgba_scaled(&[0; 8], 8, 2, 2, 2, 2).is_err());
        assert!(bgra_to_rgba_scaled(&pic(), 4, 2, 2, 2, 2).is_err());
        assert!(bgra_to_rgba_scaled(&pic(), 8, 2, 2, 3, 3).is_err());
        assert!(bgra_to_rgba_scaled(&pic(), 8, 0, 2, 1, 1).is_err());
    }
}
