//! The single seam between the UI and pirouette-core / pirouette-media.
//!
//! Every call the UI makes goes through here, so the demo backend
//! (`PIROUETTE_DEMO=1`, for developing on a Mac) can stand in for the real one.
//! Nothing in this file touches GPUI.
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use pirouette_core::clips::{ClipInfo, Stamp};
use pirouette_core::discord::{AIM, Plan};
use pirouette_core::recycled::{self, Deleted, Known};
use pirouette_core::shots;
use pirouette_core::mp4::{Aac, Movie, Probe, Sound, TrimRange, TrimResult};
use pirouette_core::settings::{AudioTrouble, Config, RecorderStatus};
use pirouette_core::sound::{Action, Levels};
pub use pirouette_media::{Bgra, CompressJob, Compressed, Playback, Rgba};

use crate::ink::Mark;
use crate::platform;
use crate::recorder::{Devices, Hevc, Recorder};

static DEMO: OnceLock<bool> = OnceLock::new();
static RECORDER: OnceLock<Recorder> = OnceLock::new();

pub fn init(recorder: Recorder) {
    let _ = RECORDER.set(recorder);
    let on = std::env::var("PIROUETTE_DEMO").map(|v| !v.is_empty() && v != "0").unwrap_or(false);
    let _ = DEMO.set(on);
    if on {
        demo::seed();
    }
}

/// For tests: never touch the real settings or clips.
#[cfg(test)]
pub fn use_demo() {
    let _ = DEMO.set(true);
}

pub fn is_demo() -> bool {
    *DEMO.get().unwrap_or(&false)
}

pub fn config_dir() -> PathBuf {
    if is_demo() { demo::dir().join("config") } else { pirouette_core::settings::config_dir() }
}

pub fn load_config() -> Config {
    if is_demo() {
        return Config {
            save_folder: demo::dir(),
            shot_folder: demo::dir().join("shots"),
            screenshots: std::env::var("PIROUETTE_DEMO_SHOTS").as_deref() != Ok("off"),
            microphone: true,
            low_impact: true,
            start_with_windows: true,
            accent: std::env::var("PIROUETTE_DEMO_ACCENT").unwrap_or_else(|_| "red".into()),
            ..Config::default()
        };
    }
    pirouette_core::settings::load_config(&config_dir())
}

pub fn save_keys(updates: &[(&str, String)]) -> io::Result<()> {
    if is_demo() {
        return Ok(());
    }
    pirouette_core::settings::save_keys(&config_dir(), updates)
}

fn recorder() -> Recorder {
    RECORDER.get().copied().unwrap_or_default()
}

/// Start the recorder with Windows, or stop doing so.
pub fn set_autostart(on: bool) -> bool {
    is_demo() || (recorder().set_autostart)(on)
}

/// Takes as long as the user does to answer Windows.
pub fn set_admin_games(on: bool) -> Result<(), String> {
    if is_demo() { Ok(()) } else { (recorder().set_admin_games)(on) }
}

pub fn devices() -> Devices {
    if !is_demo() {
        return (recorder().devices)();
    }
    let named = |names: [&str; 3]| names.iter().map(|n| (n.to_lowercase(), n.to_string())).collect();
    Devices {
        displays: vec!["Display 1, 2560x1440 (main)".into(), "Display 2, 1920x1080".into()],
        outputs: named(["Speakers (Realtek Audio)", "Headphones (Arctis Nova 7)", "Voicemeeter Input (VB-Audio Voicemeeter VAIO)"]),
        microphones: named(["Microphone (Arctis Nova 7)", "Microphone (Yeti)", "Voicemeeter Out B1"]),
        app_capture: true,
        hevc_encoder: std::env::var("PIROUETTE_DEMO_HEVC").as_deref() != Ok("none"),
    }
}

/// What HEVC is good for with these devices. Takes a moment.
pub fn hevc(devices: &Devices) -> Hevc {
    let plays = || if is_demo() { std::env::var_os("PIROUETTE_DEMO_HEVC").is_none() } else { pirouette_media::can_play_hevc() };
    if !devices.hevc_encoder {
        Hevc::NoEncoder
    } else if !plays() {
        Hevc::NoDecoder
    } else {
        Hevc::Works
    }
}

pub fn apps_with_audio() -> Vec<String> {
    if is_demo() {
        return ["cs2.exe", "Discord.exe", "Spotify.exe", "firefox.exe"].map(String::from).into();
    }
    (recorder().apps_with_audio)()
}

/// Everything that's running, as lowercase exe names.
pub fn running_apps() -> HashSet<String> {
    let names = if is_demo() { vec!["Discord.exe".into(), "explorer.exe".into()] } else { (recorder().running_apps)() };
    names.into_iter().map(|n| n.to_lowercase()).collect()
}

pub fn hotkey_name(modifiers: u32, key: u32) -> String {
    (recorder().hotkey_name)(modifiers, key)
}

pub fn play_sound(file: &str) {
    (recorder().play_sound)(file)
}

pub fn read_status() -> Option<RecorderStatus> {
    if is_demo() {
        return Some(RecorderStatus {
            video: "Recording 1080p60 with NVIDIA H.264 Encoder MFT".into(),
            audio_problem: std::env::var("PIROUETTE_DEMO_AUDIO_PROBLEM").unwrap_or_default(),
            // "output 8889000A Speakers;mic 80070005 Headset"
            audio_troubles: std::env::var("PIROUETTE_DEMO_AUDIO_TROUBLE")
                .unwrap_or_default()
                .split(';')
                .filter_map(AudioTrouble::parse)
                .collect(),
            replay_seconds: 60,
            updated_unix: now_unix(),
        });
    }
    // The file stays behind if the recorder is killed.
    if !platform::recorder_running() {
        return None;
    }
    pirouette_core::settings::read_status(&config_dir())
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Files we create while working (never shown as clips).
pub const TEMP_MARK: &str = ".pirouette-tmp";

pub fn scan(folder: &Path) -> Vec<ClipInfo> {
    let mut v = if is_demo() { demo::scan(folder) } else { pirouette_core::clips::scan(folder) };
    v.retain(|c| !c.file_name.contains(TEMP_MARK));
    v
}

pub fn scan_shots(folder: &Path) -> Vec<ClipInfo> {
    shots::scan(folder)
}

/// Where clips and screenshots are saved.
#[derive(Clone, PartialEq, Eq)]
pub struct Folders {
    pub clips: PathBuf,
    pub shots: PathBuf,
}

/// What was deleted from those folders.
#[derive(Default)]
pub struct Bin {
    /// Where that is, and when something last came or went. Every drive has a
    /// place of its own.
    pub places: Vec<(PathBuf, Option<SystemTime>)>,
    /// Screenshots too. The newest deletion first.
    pub clips: Vec<Deleted>,
}

pub fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

pub fn deleted(folders: &Folders) -> Bin {
    type Scan = fn(&Path, &Path, &mut Known) -> Vec<Deleted>;
    static KNOWN: Mutex<[Option<Known>; 2]> = Mutex::new([None, None]);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let kinds: [(&Path, Scan); 2] = [(&folders.clips, recycled::scan), (&folders.shots, recycled::scan_shots)];
    let mut bin = Bin::default();
    for ((folder, scan), known) in kinds.into_iter().zip(known.iter_mut()) {
        let Some(dir) = (if is_demo() { Some(demo::bin(folder)) } else { platform::recycle_bin(folder) }) else { continue };
        if !bin.places.iter().any(|(there, _)| *there == dir) {
            // Before looking: what changes from here on is found the next time.
            bin.places.push((dir.clone(), modified(&dir)));
        }
        bin.clips.extend(scan(&dir, folder, known.get_or_insert_default()));
    }
    recycled::sort(&mut bin.clips);
    bin.clips.retain(|d| !d.clip.file_name.contains(TEMP_MARK));
    if is_demo() {
        bin.clips.iter_mut().filter(|d| !d.is_shot()).for_each(|d| d.clip.duration_secs = demo::duration(&d.original));
    }
    bin
}

/// Ok(true) = moved to the Recycle Bin, Ok(false) = deleted for good.
pub fn trash(path: &Path) -> Result<bool, String> {
    if !is_demo() {
        return platform::trash(path);
    }
    let bin = demo::bin(path.parent().unwrap_or(path));
    recycled::put(&bin, path, SystemTime::now()).map(|_| true).map_err(|e| e.to_string())
}

/// Put a deleted clip back; says where it is then.
pub fn restore(d: &Deleted) -> io::Result<PathBuf> {
    let result = d.restore();
    bin_changed(std::slice::from_ref(d));
    result
}

/// Delete for good. Says how many bytes that freed, and what's in the way of
/// the rest. One that's gone already is fine.
pub fn erase(list: &[Deleted]) -> (u64, Vec<io::Error>) {
    let (mut freed, mut errors) = (0, Vec::new());
    for d in list {
        match d.erase() {
            Ok(()) => freed += d.clip.size,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => errors.push(e),
        }
    }
    bin_changed(list);
    (freed, errors)
}

fn bin_changed(list: &[Deleted]) {
    if let Some(dir) = list.first().and_then(|d| d.clip.path.parent()).filter(|_| !is_demo()) {
        platform::recycle_bin_changed(dir);
    }
}

pub fn games(clips: &[ClipInfo]) -> Vec<(String, usize)> {
    pirouette_core::clips::games(clips)
}

pub fn unused_copy_path(original: &Path, suffix: &str) -> PathBuf {
    pirouette_core::clips::unused_copy_path(original, suffix)
}

/// A scratch path in the clip's folder that scan() hides.
pub fn temp_path(original: &Path) -> PathBuf {
    let stem = original.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    original.with_file_name(format!("{stem}{TEMP_MARK}.mp4"))
}

pub fn plan(duration_secs: f64, audio_bps: u32, limit: u64) -> Option<Plan> {
    pirouette_core::discord::plan(duration_secs, audio_bps, limit, AIM)
}

pub fn probe(path: &Path) -> io::Result<Probe> {
    if is_demo() { demo::probe(path) } else { pirouette_core::mp4::probe(path) }
}

/// `sounds`: what happens to each audio track.
pub fn estimate_size(path: &Path, range: TrimRange, sounds: &[Action]) -> io::Result<u64> {
    if is_demo() {
        let p = demo::probe(path)?;
        return Ok((p.file_size as f64 * (range.end - range.start) / p.duration_secs) as u64);
    }
    Movie::open(path)?.estimate_size_with(range, sounds)
}

/// Lossless, except for sounds whose volume was changed.
pub fn trim(input: &Path, output: &Path, range: TrimRange, levels: &Levels) -> Result<TrimResult, String> {
    let text = |e: io::Error| e.to_string();
    if is_demo() {
        return demo::trim(input, output, range).map_err(text);
    }
    let movie = Movie::open(input).map_err(text)?;
    let kept = movie.kept(range).map_err(text)?;
    let sound = |action| match action {
        Action::Copy => Ok(Sound::Copy),
        Action::Drop => Ok(Sound::Drop),
        Action::Mix(gains) => pirouette_media::mix(input, &gains, kept).map(Sound::New),
    };
    let sounds = levels.actions().into_iter().map(sound).collect::<Result<Vec<_>, String>>()?;
    movie.trim_with(output, range, &sounds).map_err(text)
}

/// The clip's sound, for playing along with the preview.
pub fn playback(path: &Path, tracks: Vec<usize>, length: f64, failed: impl Fn(String) + Send + 'static) -> Option<Playback> {
    (!is_demo() && !tracks.is_empty()).then(|| Playback::open(path, tracks, length, failed))
}

/// How loud an audio track is over the clip (see `pirouette_media::peaks`).
pub fn peaks(path: &Path, track: usize, duration: f64, n: usize, progress: &mut dyn FnMut(&[f32]) -> bool) -> Result<Vec<f32>, String> {
    if is_demo() { Ok(demo::peaks(track, n)) } else { pirouette_media::peaks(path, track, duration, n, progress) }
}

/// `name`: what the clip is called, or was before it was deleted. The demo goes
/// by that.
pub fn thumbnail(path: &Path, name: &Path, max_width: u32) -> pirouette_media::Result<Rgba> {
    if shots::is_picture(name) {
        return small_picture(path, max_width);
    }
    if is_demo() { demo::thumbnail(name, max_width) } else { pirouette_media::thumbnail(path, max_width) }
}

/// Whatever its extension says it is.
fn open_picture(path: &Path) -> Result<image::DynamicImage, String> {
    let reader = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(|e| e.to_string())?;
    reader.decode().map_err(|e| e.to_string())
}

/// A picture to go in a 16:9 frame this wide, in its own shape.
fn small_picture(path: &Path, max_width: u32) -> Result<Rgba, String> {
    let mut img = open_picture(path)?;
    let max_height = max_width * 9 / 16;
    if img.width() > max_width || img.height() > max_height {
        img = img.thumbnail(max_width, max_height);
    }
    let img = img.into_rgba8();
    Ok(Rgba { width: img.width(), height: img.height(), pixels: img.into_raw() })
}

/// A picture in exactly this size. One that's smaller stays as it is.
pub fn fitted_picture(path: &Path, (w, h): (u32, u32)) -> Result<Rgba, String> {
    let mut img = open_picture(path)?;
    if img.width() > w || img.height() > h {
        img = img.resize_exact(w, h, image::imageops::FilterType::Triangle);
    }
    let img = img.into_rgba8();
    Ok(Rgba { width: img.width(), height: img.height(), pixels: img.into_raw() })
}

/// Write the picture with what was drawn on it to `output`, as the kind of file
/// it was.
pub fn save_drawing(input: &Path, output: &Path, marks: &[Arc<Mark>]) -> Result<(), String> {
    let text = |e: image::ImageError| e.to_string();
    let reader = image::ImageReader::open(input).and_then(|r| r.with_guessed_format()).map_err(|e| e.to_string())?;
    let jpg = reader.format() == Some(image::ImageFormat::Jpeg);
    let img = reader.decode().map_err(text)?;
    let solid = !img.color().has_alpha();
    let mut img = img.into_rgba8();
    let (w, h) = img.dimensions();
    crate::ink::draw(&mut img, w, h, marks);
    let img = image::DynamicImage::from(img);
    let img = if solid || jpg { img.into_rgb8().into() } else { img };
    let mut file = std::io::BufWriter::new(std::fs::File::create(output).map_err(|e| e.to_string())?);
    if jpg {
        // As good as the recorder makes them.
        img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 93)).map_err(text)?;
    } else {
        img.write_with_encoder(image::codecs::png::PngEncoder::new(&mut file)).map_err(text)?;
    }
    io::Write::flush(&mut file).map_err(|e| e.to_string())
}

/// Put a screenshot on the clipboard as a picture, to paste anywhere.
pub fn copy_picture(path: &Path) -> Result<(), String> {
    let img = open_picture(path)?.into_rgba8();
    let (width, height) = img.dimensions();
    let mut pixels = img.into_raw();
    pixels.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    let file = std::fs::read(path).ok().filter(|b| b.starts_with(b"\x89PNG"));
    (recorder().copy_picture)(width, height, &pixels, file.as_deref())
}

pub fn compress(job: &CompressJob, progress: &dyn Fn(f32), cancel: &AtomicBool) -> pirouette_media::Result<Compressed> {
    if is_demo() { demo::compress(job, progress, cancel) } else { pirouette_media::compress(job, progress, cancel) }
}

/// A copy without the extra tracks ("Separate tracks"), if that alone gets it
/// under `limit`. The first track has all the sounds, so nothing is lost.
pub fn fit_without_extras(input: &Path, output: &Path, duration: f64, limit: u64) -> Option<u64> {
    if is_demo() {
        return None;
    }
    let movie = Movie::open(input).ok()?;
    // Compressed clips are for sharing, and HEVC doesn't play everywhere.
    if movie.is_hevc() {
        return None;
    }
    let tracks = movie.probe().ok()?.audio_tracks;
    let all = TrimRange { start: 0.0, end: duration };
    let mut actions = vec![Action::Drop; tracks];
    *actions.first_mut().filter(|_| tracks > 1)? = Action::Copy;
    // The estimate leaves out the tables, well under 1 %.
    if movie.estimate_size_with(all, &actions).ok()? > limit / 100 * 99 {
        return None;
    }
    let mut sounds = vec![Sound::Drop; tracks];
    sounds[0] = Sound::Copy;
    match movie.trim_with(output, all, &sounds) {
        Ok(r) if r.size <= limit => Some(r.size),
        Ok(_) => {
            let _ = std::fs::remove_file(output);
            None
        }
        Err(_) => None,
    }
}

/// The clip's sound and its bitrate, if it can go into another file as it is.
pub fn whole_sound(path: &Path) -> Option<(Aac, u32)> {
    if is_demo() {
        return None;
    }
    let mut track = Movie::open(path).ok()?.sound(0).ok()?;
    let aac = track.whole().ok()??;
    Some((aac, track.bitrate()))
}

/// Frame source for the editor (lives on one worker thread).
pub enum PreviewHandle {
    Real(pirouette_media::Preview),
    Demo { path: PathBuf, duration: f64, next: f64, w: u32 },
}

impl PreviewHandle {
    /// `best`: use the graphics card, for more and larger pictures.
    pub fn open(path: &Path, max_width: u32, best: bool) -> Result<Self, String> {
        if is_demo() {
            let d = demo::probe(path).map_err(|e| e.to_string())?.duration_secs;
            return Ok(Self::Demo { path: path.into(), duration: d, next: 0.0, w: max_width });
        }
        let open = if best { pirouette_media::Preview::open_on_card } else { pirouette_media::Preview::open };
        open(path, max_width).map(Self::Real)
    }

    /// Whether the graphics card does the work, or else why not.
    pub fn how(&self) -> Result<(), &str> {
        match self {
            Self::Real(p) => p.how(),
            Self::Demo { .. } => Err("demo"),
        }
    }

    pub fn set_max_width(&mut self, max_width: u32) {
        match self {
            Self::Real(p) => p.set_max_width(max_width),
            Self::Demo { w, .. } => *w = max_width,
        }
    }

    pub fn frame_at(&mut self, secs: f64) -> Result<Bgra, String> {
        match self {
            Self::Real(p) => p.frame_at(secs),
            Self::Demo { path, duration, next, w } => {
                std::thread::sleep(Duration::from_millis(15));
                *next = secs + 1.0 / 60.0;
                Ok(demo::frame(path, secs, *duration, *w).into())
            }
        }
    }

    pub fn next_frame(&mut self, want: impl FnOnce(f64) -> bool) -> Result<Option<(f64, Option<Bgra>)>, String> {
        match self {
            Self::Real(p) => p.next_frame(want),
            Self::Demo { path, duration, next, w } => {
                if *next >= *duration {
                    return Ok(None);
                }
                let t = *next;
                *next += 1.0 / 60.0;
                Ok(Some((t, want(t).then(|| demo::frame(path, t, *duration, *w).into()))))
            }
        }
    }
}

/// Demo backend: sparse fake clips in a temp folder, gradient pictures and
/// fake progress, so every flow can be driven without Windows.
mod demo {
    use super::*;
    use std::fs::File;

    pub fn dir() -> PathBuf {
        std::env::temp_dir().join("pirouette-demo")
    }

    /// Stands in for the Recycle Bin.
    pub fn bin(folder: &Path) -> PathBuf {
        folder.join("bin")
    }

    const CLIPS: [(&str, u64); 9] = [
        ("cs2 2026-12-16 21-14-03", 142),
        ("valorant 2026-12-16 20-31-44", 98),
        ("apex 2026-12-16 19-02-10", 151),
        ("cs2 2026-12-15 22-47-31", 44),
        ("desktop 2026-12-15 18-20-09", 21),
        ("fortnite 2026-12-14 23-05-55", 133),
        ("valorant 2026-12-14 20-10-02", 76),
        ("cs2 2026-12-13 19-58-40", 118),
        ("apex 2026-12-12 21-33-17", 64),
    ];

    pub fn seed() {
        let d = dir();
        let _ = std::fs::create_dir_all(&d);
        let _ = std::fs::create_dir_all(d.join("config"));
        seed_shots(&d.join("shots"));
        let empty = std::fs::read_dir(&d)
            .map(|r| !r.flatten().any(|e| e.path().extension().is_some_and(|x| x == "mp4")))
            .unwrap_or(true);
        if !empty {
            return;
        }
        let n: usize = std::env::var("PIROUETTE_DEMO_COUNT").ok().and_then(|v| v.parse().ok()).unwrap_or(CLIPS.len());
        for i in 0..n {
            let (name, size) = CLIPS[i % CLIPS.len()];
            let name = if i < CLIPS.len() { name.to_string() } else { format!("{name} ({i})") };
            if let Ok(f) = File::create(d.join(format!("{name}.mp4"))) {
                let _ = f.set_len(size * pirouette_core::discord::MB);
            }
        }
    }

    /// Real pictures: whole screens, a window and a part.
    fn seed_shots(folder: &Path) {
        if folder.exists() || std::fs::create_dir_all(folder).is_err() {
            return;
        }
        let shots = [
            ("cs2 2026-12-16 21-15-20", 1920, 1080),
            ("desktop 2026-12-16 19-02-11 (window)", 900, 700),
            ("valorant 2026-12-15 20-12-58 (area)", 640, 200),
            ("apex 2026-12-14 23-01-37", 1920, 1080),
        ];
        for (name, w, h) in shots {
            let g = hash(name);
            let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba(rgb_at(g, x as f32 / w as f32, y as f32 / h as f32, 0.5)));
            let _ = img.save(folder.join(format!("{name}.png")));
        }
    }

    fn hash(s: &str) -> u32 {
        let mut h: u32 = 2166136261;
        for b in s.bytes() {
            h = (h ^ b as u32).wrapping_mul(16777619);
        }
        h
    }

    fn stem(p: &Path) -> String {
        p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// 15..=60 s, stable per name; "(20 MB)" copies keep their parent's length.
    pub fn duration(p: &Path) -> f64 {
        let s = stem(p);
        let base = s.split(" (").next().unwrap_or(&s).to_string();
        15.0 + (hash(&base) % 46) as f64
    }

    fn stamp(stem: &str) -> Option<Stamp> {
        let mut it = stem.split(' ').skip(1);
        let d: Vec<u16> = it.next()?.split('-').filter_map(|x| x.parse().ok()).collect();
        let t: Vec<u8> = it.next()?.split('-').filter_map(|x| x.parse().ok()).collect();
        (d.len() == 3 && t.len() == 3).then(|| Stamp {
            year: d[0],
            month: d[1] as u8,
            day: d[2] as u8,
            hour: t[0],
            minute: t[1],
            second: t[2],
        })
    }

    pub fn scan(folder: &Path) -> Vec<ClipInfo> {
        let mut v: Vec<ClipInfo> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "mp4"))
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                let path = e.path();
                let s = stem(&path);
                let game = s.split(' ').next().unwrap_or("Other").to_string();
                Some(ClipInfo {
                    file_name: e.file_name().to_string_lossy().into_owned(),
                    game,
                    taken: stamp(&s),
                    modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    size: meta.len(),
                    duration_secs: duration(&path),
                    width: 1920,
                    height: 1080,
                    fps: 60.0,
                    audio_tracks: 1,
                    path,
                })
            })
            .collect();
        v.sort_by(|a, b| (b.taken, b.modified).cmp(&(a.taken, a.modified)));
        v
    }

    pub fn probe(path: &Path) -> io::Result<Probe> {
        let meta = std::fs::metadata(path)?;
        let d = duration(path);
        let names: Vec<String> = ["All audio", "Microphone", "Voice chat", "Game"].map(String::from).into();
        Ok(Probe {
            duration_secs: d,
            width: 1920,
            height: 1080,
            fps: 60.0,
            keyframes: (0..d.floor() as usize).map(|i| i as f64).collect(),
            audio_tracks: names.len(),
            audio_names: names,
            file_size: meta.len(),
            hevc: false,
        })
    }

    pub fn trim(input: &Path, output: &Path, r: TrimRange) -> io::Result<TrimResult> {
        std::thread::sleep(Duration::from_millis(350));
        let p = probe(input)?;
        let start = r.start.floor();
        let size = (p.file_size as f64 * (r.end - start) / p.duration_secs) as u64;
        File::create(output)?.set_len(size)?;
        Ok(TrimResult { start, end: r.end, size })
    }

    /// Bursts for the game, phrases with silence between for the voices.
    pub fn peaks(track: usize, n: usize) -> Vec<f32> {
        let noise = |i: usize| {
            let x = ((i + track * 900) as f32 * 127.1 + 311.7).sin() * 43758.547;
            x - x.floor()
        };
        let bump = |t: f32, at: f32, w: f32| (-((t - at) / w).powi(2)).exp();
        let phrases: &[(f32, f32)] = match track {
            1 => &[(0.11, 0.15), (0.26, 0.33), (0.49, 0.58), (0.69, 0.73), (0.84, 0.89)],
            _ => &[(0.04, 0.1), (0.16, 0.25), (0.34, 0.47), (0.6, 0.68), (0.74, 0.83), (0.9, 0.96)],
        };
        let level = |i: usize| {
            let (t, r) = (i as f32 / n as f32, noise(i));
            if track == 3 {
                let bursts = 0.75 * bump(t, 0.3, 0.035) + 0.55 * bump(t, 0.44, 0.02) + 0.85 * bump(t, 0.63, 0.05);
                return (0.16 + 0.12 * r + bursts * (0.45 + 0.55 * r)).min(1.0);
            }
            phrases.iter().find(|p| t > p.0 && t < p.1).map_or(0.004, |p| {
                let edge = ((t - p.0) / 0.01).min((p.1 - t) / 0.015).min(1.0);
                edge * (0.2 + 0.6 * r * (0.55 + 0.45 * (t * 170.0).sin()))
            })
        };
        (0..n).map(level).collect()
    }

    fn rgb_at(g: u32, u: f32, v: f32, shift: f32) -> [u8; 4] {
        let a = ((g >> 3) & 0xff) as f32 / 255.0;
        let r = 0.10 + 0.35 * u * (0.5 + a) + 0.1 * shift;
        let gr = 0.14 + 0.30 * v + 0.1 * (1.0 - u);
        let b = 0.22 + 0.35 * (1.0 - v) * (0.5 + 0.5 * a) + 0.2 * shift;
        [(r.min(1.0) * 255.0) as u8, (gr.min(1.0) * 255.0) as u8, (b.min(1.0) * 255.0) as u8, 255]
    }

    /// A picture from the folder in `PIROUETTE_DEMO_ART`: `<clip name>.png`, or
    /// `<clip name>-00.png` and up for one that changes over the clip.
    fn art(path: &Path, at: f64, max_w: u32) -> Option<Rgba> {
        let (dir, stem) = (PathBuf::from(std::env::var_os("PIROUETTE_DEMO_ART")?), stem(path));
        let numbered = |i: usize| dir.join(format!("{stem}-{i:02}.png"));
        let n = (0..).take_while(|&i| numbered(i).exists()).count();
        let file = if n > 0 { numbered(((at * n as f64) as usize).min(n - 1)) } else { dir.join(format!("{stem}.png")) };
        let img = image::open(file).ok()?;
        let w = max_w.clamp(16, img.width());
        let img = img.resize_exact(w, w * 9 / 16, image::imageops::FilterType::Triangle).into_rgba8();
        Some(Rgba { width: img.width(), height: img.height(), pixels: img.into_raw() })
    }

    /// Demo clips aren't real files, so none have a thumbnail, unless
    /// `PIROUETTE_DEMO_ART` is a folder of pictures, or 1 for gradients.
    pub fn thumbnail(path: &Path, max_w: u32) -> pirouette_media::Result<Rgba> {
        let h = hash(&stem(path));
        std::thread::sleep(Duration::from_millis(40 + (h % 200) as u64));
        if let Some(img) = art(path, 0.0, max_w) {
            return Ok(img);
        }
        if std::env::var_os("PIROUETTE_DEMO_ART").is_none_or(|v| v != "1") {
            return Err("demo: no thumbnail".into());
        }
        let (w, height) = (max_w.clamp(16, 960), max_w.clamp(16, 960) * 9 / 16);
        let shift = (h % 100) as f32 / 100.0;
        let mut px = Vec::with_capacity((w * height * 4) as usize);
        for y in 0..height {
            for x in 0..w {
                px.extend_from_slice(&rgb_at(h, x as f32 / w as f32, y as f32 / height as f32, shift));
            }
        }
        Ok(Rgba { width: w, height, pixels: px })
    }

    /// A gradient that drifts with time (demo only; real clips show real frames).
    pub fn frame(path: &Path, t: f64, dur: f64, max_w: u32) -> Rgba {
        if let Some(img) = art(path, t / dur.max(1.0), max_w) {
            return img;
        }
        let (w, h) = (max_w.min(480), max_w.min(480) * 9 / 16);
        let shift = (t / dur.max(1.0)) as f32;
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                px.extend_from_slice(&rgb_at(0x5a, x as f32 / w as f32, y as f32 / h as f32, shift));
            }
        }
        Rgba { width: w, height: h, pixels: px }
    }

    pub fn compress(job: &CompressJob, progress: &dyn Fn(f32), cancel: &AtomicBool) -> pirouette_media::Result<Compressed> {
        for i in 0..=40 {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            progress(i as f32 / 40.0);
            std::thread::sleep(Duration::from_millis(40));
        }
        let secs = (job.end - job.start).max(1.0);
        // It misses the bitrate by a bit, like real encoders.
        let size = ((job.video_bps as f64 * 0.9 + job.audio_bps as f64) / 8.0 * secs) as u64;
        File::create(&job.output).and_then(|f| f.set_len(size)).map_err(|e| e.to_string())?;
        Ok(Compressed { size, how: "demo".into() })
    }
}
