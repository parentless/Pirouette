//! Owns the capture threads. Stopping joins them, so a restart with new
//! settings never has two encoders fighting over the GPU.

use crate::prelude::*;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::rt::Mutex;
use crate::rt::thread::{self, JoinHandle};

use crate::audio;
use crate::capture::{self, VideoConfig};
use crate::config::Config;
use crate::ring::Ring;
use crate::still::Tap;
use crate::trouble::Trouble;

pub struct Pipeline {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle>,
    pub status: Arc<Mutex<String>>,
    /// What's wrong with audio right now, or empty. Kept apart from `status`
    /// because video and audio fail independently.
    audio_problem: Arc<Mutex<Vec<Trouble>>>,
    /// For screenshots of the display that's captured.
    pub tap: Tap,
}

impl Pipeline {
    pub fn start(cfg: &Config, ring: Arc<Mutex<Ring>>) -> Self {
        let audio = cfg.audio_config();
        let audio_tracks = audio.track_names();
        {
            let mut ring = ring.lock();
            ring.set_keep(cfg.replay_seconds, cfg.spare_seconds());
            ring.set_memory_limit(cfg.memory_limit());
            ring.set_audio_tracks(audio_tracks.clone());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new("Starting...".to_string()));
        let audio_problem = Arc::new(Mutex::new(Vec::new()));
        let mut threads = Vec::new();
        let tap = Tap::new();

        let video = VideoConfig {
            monitor: cfg.monitor as usize,
            fps: cfg.fps,
            codec: cfg.video_format,
            bitrate: cfg.bitrate_mbps * 1_000_000,
            steady_bitrate: cfg.steady_bitrate,
            height: cfg.resolution,
            cursor: cfg.capture_cursor,
            keep_stretched: cfg.keep_stretched,
            gpu_priority: cfg.effective_gpu_priority().thread_priority(),
            low_impact: cfg.low_impact,
            hold_frames: cfg.hold_frames,
            capture_stats: cfg.capture_stats,
            few_surfaces: cfg.less_video_memory,
        };
        {
            let (ring, tap, stop, status) = (ring.clone(), tap.clone(), stop.clone(), status.clone());
            threads.push(thread::spawn("video", move || capture::run(video, ring, tap, stop, status)));
        }

        if !audio_tracks.is_empty() {
            let (ring, stop, problem) = (ring.clone(), stop.clone(), audio_problem.clone());
            threads.push(thread::spawn("audio", move || audio::run(audio, ring, stop, problem)));
        }

        Self { stop, threads, status, audio_problem, tap }
    }

    pub fn status(&self) -> String {
        self.status.lock().clone()
    }

    pub fn audio_problem(&self) -> Vec<Trouble> {
        self.audio_problem.lock().clone()
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let name = t.name();
            t.join();
            crate::log!("pipeline: {name} thread stopped");
        }
    }
}
