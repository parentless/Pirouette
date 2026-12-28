//! Long replays: moves the oldest video from memory to disk, so memory use
//! stays where the settings put it. Short replays never get here.
//!
//! Capture isn't involved. When the app looks after its status it also checks
//! whether there's a file's worth too much in memory, and if so a thread writes
//! it out, behind everything else that wants the disk. The files delete
//! themselves when closed.

use crate::prelude::*;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::rt::fs::{self, TempFile};
use crate::rt::{self, Mutex, error, path, thread};

use crate::clock::{self, SECOND};
use crate::log;
use crate::ring::{Ring, SPILL_BYTES, ToSpill};

/// Never fill the disk further than this.
const LEAVE_FREE: u64 = 2_000_000_000;
/// After an error the video stays in memory, and this long later it's tried
/// again.
const RETRY: i64 = 60 * SECOND;

#[derive(Default)]
struct Shared {
    busy: AtomicBool,
    failed: AtomicBool,
}

#[derive(Default)]
pub struct Spill {
    shared: Arc<Shared>,
    /// Not before this, after an error.
    wait_until: i64,
}

fn folder() -> String {
    path::join(&fs::temp_dir(), "pirouette-replay")
}

/// Files outlive the app only when the PC lost power.
pub fn clean_up() {
    fs::empty_dir(&folder());
}

impl Spill {
    /// Called every couple of seconds. Hardly takes any time itself.
    pub fn tick(&mut self, ring: &Arc<Mutex<Ring>>) {
        if self.shared.busy.load(Ordering::Acquire) {
            return;
        }
        let now = clock::now();
        if self.shared.failed.swap(false, Ordering::Relaxed) {
            self.wait_until = now + RETRY;
        }
        let write = now >= self.wait_until;
        let due = {
            let ring = ring.lock();
            ring.has_old_files() || write && ring.to_spill().is_some()
        };
        if !due {
            return;
        }
        self.shared.busy.store(true, Ordering::Release);
        let (ring, shared) = (ring.clone(), self.shared.clone());
        thread::spawn("spill", move || {
            drop(take_old_files(&ring));
            if write && let Err(e) = flush(&ring, &folder()) {
                log!("replay: couldn't move video to disk, keeping it in memory: {e}");
                shared.failed.store(true, Ordering::Relaxed);
            }
            shared.busy.store(false, Ordering::Release);
        });
    }
}

fn take_old_files(ring: &Mutex<Ring>) -> Vec<Arc<TempFile>> {
    ring.lock().take_old_files()
}

/// Write files until memory use is where it should be.
fn flush(ring: &Mutex<Ring>, folder: &str) -> rt::Result<()> {
    loop {
        // On its own line, so the lock isn't held while writing.
        let batch = ring.lock().to_spill();
        let Some(batch) = batch else { return Ok(()) };
        let (file, sizes) = write(&batch, folder)?;
        ring.lock().spilled(&batch, Arc::new(file), &sizes);
    }
}

fn write(batch: &ToSpill, folder: &str) -> rt::Result<(TempFile, Vec<u32>)> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    const CHUNK: usize = 1 << 20;

    fs::create_dir_all(folder)?;
    if fs::free_space(folder).is_some_and(|free| free < LEAVE_FREE + SPILL_BYTES as u64) {
        return Err(error("the disk is almost full"));
    }
    let name = format!("{}.tmp", COUNT.fetch_add(1, Ordering::Relaxed));
    let mut file = TempFile::create(&path::join(folder, &name))?;
    let mut sizes = Vec::with_capacity(batch.packets.len());
    let mut buf = Vec::with_capacity(2 * CHUNK);
    for p in &batch.packets {
        let mut size = 0;
        batch.codec.sample(&p.data, |bytes| {
            size += bytes.len() as u32;
            buf.extend_from_slice(bytes);
            Ok(())
        })?;
        sizes.push(size);
        if buf.len() >= CHUNK {
            thread::in_background(|| file.write_all(&buf))?;
            buf.clear();
        }
    }
    thread::in_background(|| file.write_all(&buf))?;
    Ok((file, sizes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mux::{Codec, write_mp4};
    use crate::ring::{Data, Packet, VideoFormat};

    const FPS: i64 = 10;

    /// A keyframe every second, each frame of `size` bytes and different from
    /// the others.
    fn push(ring: &Mutex<Ring>, from: i64, secs: i64, size: usize) {
        for i in from * FPS..(from + secs) * FPS {
            let key = i % FPS == 0;
            let mut data = Vec::new();
            if key {
                data.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x64, 0, 40, 0xac, 0, 0, 0, 1, 0x68, 0xeb, 0xe3]);
            }
            data.extend_from_slice(&[0, 0, 0, 1, if key { 0x65 } else { 0x41 }]);
            data.extend((0..size).map(|n| (n as i64 * 7 + i) as u8 | 1));
            let mut ring = ring.lock();
            ring.push_video(Packet { pts: i * SECOND / FPS, key, data });
            ring.push_audio(0, Packet { pts: i * SECOND / FPS, key: true, data: vec![i as u8; 100] }, true);
        }
    }

    /// 60 s replay, with this much of it in memory.
    fn ring(limit: usize) -> Mutex<Ring> {
        let mut ring = Ring::new(60, 3);
        ring.set_audio_tracks(vec!["Audio".into()]);
        ring.set_memory_limit(Some(limit));
        ring.set_format(VideoFormat { codec: Codec::H264, width: 1280, height: 720, fps: 10, seq_header: Vec::new() });
        Mutex::new(ring)
    }

    fn folder(name: &str) -> String {
        std::env::temp_dir().join(format!("pirouette-spill-{}-{name}", std::process::id())).to_str().unwrap().into()
    }

    fn files(folder: &str) -> usize {
        std::fs::read_dir(folder).map_or(0, |d| d.count())
    }

    #[test]
    fn a_clip_is_the_same_with_and_without_the_disk() {
        let folder = folder("same");
        let (spilling, memory) = (ring(50_000_000), ring(usize::MAX));
        let mut most = 0;
        // 2 MB a second: 126 MB when full.
        for s in 0..100 {
            for ring in [&spilling, &memory] {
                push(ring, s, 1, 200_000);
            }
            drop(take_old_files(&spilling));
            flush(&spilling, &folder).unwrap();
            most = most.max(spilling.lock().bytes());
        }
        assert!(most < 53_000_000, "{most} bytes in memory");
        {
            let (a, b) = (spilling.lock(), memory.lock());
            assert_eq!((a.seconds(), b.disk_bytes()), (b.seconds(), 0));
            let total = a.bytes() as u64 + a.disk_bytes();
            assert!(total.abs_diff(b.bytes() as u64) < 5_000, "{total} instead of {}", b.bytes());
        }
        // Not more files than the footage on disk needs.
        assert!((2..=4).contains(&files(&folder)), "{} files", files(&folder));

        let end = 99 * SECOND;
        let clips = [&spilling, &memory].map(|r| r.lock().snapshot(60, end).unwrap());
        assert!(matches!(clips[0].video[0].data, Data::Disk { .. }));
        let saved: Vec<Vec<u8>> = clips
            .iter()
            .enumerate()
            .map(|(i, clip)| {
                let path = std::env::temp_dir().join(format!("pirouette-spill-{}-{i}.mp4", std::process::id()));
                write_mp4(path.to_str().unwrap(), clip).unwrap();
                let data = std::fs::read(&path).unwrap();
                std::fs::remove_file(path).unwrap();
                data
            })
            .collect();
        assert!(saved[0].len() > 120_000_000);
        assert!(saved[0] == saved[1], "the files differ");

        // A clip that's being saved keeps its files, whatever happens to the buffer.
        spilling.lock().clear();
        assert!(!spilling.lock().has_old_files());
        assert!(files(&folder) > 0);
        drop(clips);
        assert_eq!(spilling.lock().disk_bytes(), 0);
        drop(take_old_files(&spilling));
        assert_eq!(files(&folder), 0);
        std::fs::remove_dir(&folder).unwrap();
    }

    #[test]
    fn what_left_the_buffer_while_writing_is_skipped() {
        let folder = folder("late");
        let ring = ring(20_000_000);
        push(&ring, 0, 30, 200_000);
        let batch = ring.lock().to_spill().unwrap();
        let (file, sizes) = write(&batch, &folder).unwrap();
        // Meanwhile the replay got shorter, so half of these frames are gone.
        ring.lock().set_keep(20, 2);
        let before = ring.lock().seconds();
        ring.lock().spilled(&batch, Arc::new(file), &sizes);
        assert_eq!(ring.lock().seconds(), before);
        let clip = ring.lock().snapshot(60, i64::MAX).unwrap();
        for f in &clip.video {
            // The byte after the NAL's type tells them apart.
            let first = (f.pts * FPS / SECOND) as u8 | 1;
            match &f.data {
                Data::Disk { file, at, len } => {
                    let mut data = vec![0; *len as usize];
                    file.read_at(*at, &mut data).unwrap();
                    assert_eq!(data[5], first);
                }
                Data::Memory(p) => assert_eq!(p.data[p.data.len() - 200_000], first),
            }
        }
        assert!(ring.lock().disk_bytes() > 0);
        drop(clip);

        // And again, with the whole buffer gone and refilled.
        push(&ring, 30, 20, 200_000);
        let batch = ring.lock().to_spill().unwrap();
        let (file, sizes) = write(&batch, &folder).unwrap();
        ring.lock().clear();
        push(&ring, 50, 5, 200_000);
        let bytes = ring.lock().bytes();
        ring.lock().spilled(&batch, Arc::new(file), &sizes);
        assert_eq!(ring.lock().bytes(), bytes);
        assert_eq!(ring.lock().disk_bytes(), 0);
        drop(batch);
        drop(take_old_files(&ring));
        assert_eq!(files(&folder), 0);
        std::fs::remove_dir(&folder).unwrap();
    }

    #[test]
    fn a_recording_starts_from_memory() {
        let folder = folder("record");
        // Next to nothing may stay.
        let ring = ring(0);
        push(&ring, 0, 30, 200_000);
        flush(&ring, &folder).unwrap();
        assert!(ring.lock().disk_bytes() > 0);
        ring.lock().start_recording();
        let recorded = ring.lock().take_recorded();
        assert_eq!(recorded.video.len(), FPS as usize);
        assert!(recorded.video[0].key);
        drop(ring);
        assert_eq!(files(&folder), 0);
        std::fs::remove_dir(&folder).unwrap();
    }

    #[test]
    fn short_replays_stay_in_memory() {
        let ring = ring(200_000_000);
        push(&ring, 0, 80, 200_000);
        assert!(ring.lock().to_spill().is_none());
    }
}
