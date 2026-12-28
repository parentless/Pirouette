//! A tiny diagnostic log (`ui.log` next to the config) for problems with
//! playing and compressing. It only writes while a clip is playing, a line per
//! compressed one and one when the window opens, so it costs nothing the rest
//! of the time.
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

static START: OnceLock<Instant> = OnceLock::new();

/// Milliseconds (since start) of the last refresh of the playing window.
pub static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
pub static PLAYING: AtomicBool = AtomicBool::new(false);
/// Pictures put on screen, and ones that were ready but came too late.
pub static SHOWN: AtomicU64 = AtomicU64::new(0);
pub static SKIPPED: AtomicU64 = AtomicU64::new(0);
/// Slowest decode+convert of a frame since the last log line, ms.
pub static MAX_DECODE_MS: AtomicU64 = AtomicU64::new(0);
/// Times playback slowed down because decoding couldn't keep up.
pub static SLIPS: AtomicU64 = AtomicU64::new(0);

pub fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub fn log(msg: &str) {
    let path = crate::backend::config_dir().join("ui.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{:>8} ms] {msg}", now_ms());
    }
}

/// Start of a run: keep the previous log's tail out of the way.
pub fn init() {
    let _ = std::fs::remove_file(crate::backend::config_dir().join("ui.log"));
    now_ms();
    log("window process started");
}

/// Runs while an editor is open. While a clip plays it logs a line a second
/// and reports if the window stops refreshing.
pub fn watchdog(stop: std::sync::Arc<AtomicBool>) {
    let _ = std::thread::Builder::new().name("watchdog".into()).spawn(move || {
        let mut stalled = false;
        let mut last_line = Instant::now();
        while !stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(500));
            if !PLAYING.load(Relaxed) {
                stalled = false;
                continue;
            }
            let quiet = now_ms().saturating_sub(HEARTBEAT.load(Relaxed));
            if quiet > 1500 && !stalled {
                stalled = true;
                log(&format!("window has not refreshed for {quiet} ms while playing"));
            } else if quiet <= 1500 && stalled {
                stalled = false;
                log("window is refreshing again");
            }
            if last_line.elapsed() >= Duration::from_secs(1) {
                last_line = Instant::now();
                log(&format!(
                    "playing: shown {} skipped {}, slowest decode {} ms, waited for the decoder {} times",
                    SHOWN.swap(0, Relaxed),
                    SKIPPED.swap(0, Relaxed),
                    MAX_DECODE_MS.swap(0, Relaxed),
                    SLIPS.swap(0, Relaxed)
                ));
            }
        }
    });
}
