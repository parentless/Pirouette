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

/// How a video's YUV maps to RGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Yuv {
    /// BT.601 (old, small videos) instead of BT.709.
    pub bt601: bool,
    /// 0..=255 instead of 16..=235.
    pub full_range: bool,
}

/// Where the pixels of an NV12 frame sit in its buffer.
#[derive(Clone, Copy, Debug)]
pub struct Nv12Layout {
    /// Bytes per row, both planes.
    pub pitch: usize,
    /// Rows of luma before the chroma plane starts. Often a little more than
    /// the picture's height (1088 for 1080p).
    pub rows: usize,
}

/// Convert NV12 to opaque RGBA while box-filter downscaling to `dw` x `dh`.
pub fn nv12_to_rgba_scaled(
    src: &[u8],
    layout: Nv12Layout,
    (sw, sh): (u32, u32),
    (dw, dh): (u32, u32),
    yuv: Yuv,
) -> Result<Vec<u8>, String> {
    let Nv12Layout { pitch, rows } = layout;
    if dw == 0 || dh == 0 || dw > sw || dh > sh || rows < sh as usize {
        return Err(format!("bad frame geometry {sw}x{sh} ({rows} rows) -> {dw}x{dh}"));
    }
    let (sw, sh) = (sw as usize, sh as usize);
    // A chroma row holds a pair for every two pixels, so an odd width rounds up.
    let row_bytes = sw.next_multiple_of(2);
    if pitch < row_bytes {
        return Err(format!("stride {pitch} smaller than a row ({row_bytes} bytes)"));
    }
    let need = pitch * (rows + sh.div_ceil(2) - 1) + row_bytes;
    if src.len() < need {
        return Err(format!("frame buffer too small: {} < {need} bytes", src.len()));
    }
    let (r_v, g_u, g_v, b_u) =
        if yuv.bt601 { (1.402, 0.344_136, 0.714_136, 1.772) } else { (1.5748, 0.187_324, 0.468_124, 1.8556) };
    let (black, y_gain, c_gain) =
        if yuv.full_range { (0.0, 1.0, 1.0) } else { (16.0, 255.0 / 219.0, 255.0 / 224.0) };

    let span = |i: u32, from: usize, to: u32| -> (usize, usize) {
        let a = (i as u64 * from as u64 / to as u64) as usize;
        let b = ((i as u64 + 1) * from as u64 / to as u64) as usize;
        (a, b.max(a + 1))
    };
    let xs: Vec<(usize, usize)> = (0..dw).map(|x| span(x, sw, dw)).collect();
    let mut acc = vec![[0u32; 3]; dw as usize];
    let mut out = vec![0u8; dw as usize * dh as usize * 4];
    for (dy, line) in out.chunks_exact_mut(dw as usize * 4).enumerate() {
        let (y0, y1) = span(dy as u32, sh, dh);
        acc.fill([0; 3]);
        for y in y0..y1 {
            let s = &src[y * pitch..][..sw];
            for (a, &(x0, x1)) in acc.iter_mut().zip(&xs) {
                a[0] += s[x0..x1].iter().map(|&v| v as u32).sum::<u32>();
            }
        }
        let (c0, c1) = (y0 / 2, (y1 - 1) / 2 + 1);
        for y in c0..c1 {
            let s = &src[(rows + y) * pitch..][..row_bytes];
            for (a, &(x0, x1)) in acc.iter_mut().zip(&xs) {
                for uv in s[x0 / 2 * 2..((x1 - 1) / 2 + 1) * 2].chunks_exact(2) {
                    a[1] += uv[0] as u32;
                    a[2] += uv[1] as u32;
                }
            }
        }
        for ((px, a), &(x0, x1)) in line.chunks_exact_mut(4).zip(&acc).zip(&xs) {
            let n = ((y1 - y0) * (x1 - x0)) as f32;
            let cn = ((c1 - c0) * ((x1 - 1) / 2 + 1 - x0 / 2)) as f32;
            let y = (a[0] as f32 / n - black) * y_gain;
            let u = (a[1] as f32 / cn - 128.0) * c_gain;
            let v = (a[2] as f32 / cn - 128.0) * c_gain;
            // `as u8` clamps to 0..=255.
            px[0] = (y + r_v * v + 0.5) as u8;
            px[1] = (y - g_u * u - g_v * v + 0.5) as u8;
            px[2] = (y + b_u * u + 0.5) as u8;
            px[3] = 255;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Yuv = Yuv { bt601: false, full_range: false };

    /// A flat NV12 picture with junk in the padding.
    fn flat(w: usize, h: usize, layout: Nv12Layout, [y, u, v]: [u8; 3]) -> Vec<u8> {
        let mut buf = vec![0xAB; layout.pitch * (layout.rows + h.div_ceil(2))];
        for r in 0..h {
            buf[r * layout.pitch..][..w].fill(y);
        }
        for r in 0..h.div_ceil(2) {
            for uv in buf[(layout.rows + r) * layout.pitch..][..w.next_multiple_of(2)].chunks_exact_mut(2) {
                uv.copy_from_slice(&[u, v]);
            }
        }
        buf
    }

    #[test]
    fn nv12_colours_are_right_with_padding_and_any_scale() {
        // Reference values for the primaries in 8-bit limited-range BT.709.
        let colours = [
            ([16, 128, 128], [0, 0, 0]),
            ([235, 128, 128], [255, 255, 255]),
            ([63, 102, 240], [255, 0, 0]),
            ([173, 42, 26], [0, 255, 0]),
            ([32, 240, 118], [0, 0, 255]),
        ];
        let layout = Nv12Layout { pitch: 80, rows: 48 };
        for (yuv, rgb) in colours {
            for (w, h) in [(64u32, 36u32), (63, 35)] {
                let buf = flat(w as usize, h as usize, layout, yuv);
                for dst in [(w, h), (32, 18), (17, 9), (1, 1)] {
                    let out = nv12_to_rgba_scaled(&buf, layout, (w, h), dst, HD).unwrap();
                    assert_eq!(out.len(), (dst.0 * dst.1 * 4) as usize);
                    for px in out.chunks_exact(4) {
                        assert_eq!(px[3], 255);
                        for (got, want) in px.iter().zip(rgb) {
                            assert!(got.abs_diff(want) <= 2, "{yuv:?} at {dst:?}: {px:?}, not {rgb:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn nv12_keeps_the_picture_the_right_way_round() {
        // Left half black, right half white; then the same top to bottom.
        let layout = Nv12Layout { pitch: 8, rows: 8 };
        let mut buf = flat(8, 8, layout, [16, 128, 128]);
        (0..8).for_each(|r| buf[r * 8 + 4..r * 8 + 8].fill(235));
        let out = nv12_to_rgba_scaled(&buf, layout, (8, 8), (2, 1), HD).unwrap();
        assert_eq!((out[0], out[4]), (0, 255));
        let mut buf = flat(8, 8, layout, [16, 128, 128]);
        buf[32..64].fill(235);
        let out = nv12_to_rgba_scaled(&buf, layout, (8, 8), (1, 2), HD).unwrap();
        assert_eq!((out[0], out[4]), (0, 255));
    }

    #[test]
    fn nv12_rejects_short_buffers_and_bad_geometry() {
        let ok = Nv12Layout { pitch: 8, rows: 8 };
        assert!(nv12_to_rgba_scaled(&[0; 96], ok, (8, 8), (4, 4), HD).is_ok());
        assert!(nv12_to_rgba_scaled(&[0; 95], ok, (8, 8), (4, 4), HD).is_err());
        assert!(nv12_to_rgba_scaled(&[0; 96], Nv12Layout { pitch: 7, rows: 8 }, (8, 8), (4, 4), HD).is_err());
        assert!(nv12_to_rgba_scaled(&[0; 96], Nv12Layout { pitch: 8, rows: 7 }, (8, 8), (4, 4), HD).is_err());
        assert!(nv12_to_rgba_scaled(&[0; 96], ok, (8, 8), (9, 4), HD).is_err());
        assert!(nv12_to_rgba_scaled(&[0; 96], ok, (8, 8), (0, 4), HD).is_err());
    }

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
