//! "Log memory use": what the recorder really takes, in pirouette.log.

use crate::prelude::*;

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory1,
};
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::Interface;

use crate::clock::{self, SECOND};

/// Once the encoder has settled in, then now and then.
const FIRST: i64 = 30 * SECOND;
const EVERY: i64 = 5 * 60 * SECOND;

#[derive(Default)]
pub struct MemoryLog {
    due: Option<i64>,
}

impl MemoryLog {
    /// Called every couple of seconds. `buffer`: bytes the replay buffer has
    /// in memory and on disk.
    pub fn tick(&mut self, on: bool, buffer: impl FnOnce() -> (usize, u64)) {
        if self.is_due(on, clock::now()) {
            let (own, in_use) = process_bytes();
            crate::log!("{}", line(own, in_use, buffer(), graphics_bytes()));
        }
    }

    fn is_due(&mut self, on: bool, now: i64) -> bool {
        if !on {
            self.due = None;
            return false;
        }
        let due = *self.due.get_or_insert(now + FIRST);
        if now < due {
            return false;
        }
        self.due = Some(now + EVERY);
        true
    }
}

fn line(own: usize, in_use: usize, (buffer, disk): (usize, u64), graphics: Option<u64>) -> String {
    const MB: usize = 1_000_000;
    let graphics = graphics.map_or("unknown".to_string(), |b| format!("{} MB", b / MB as u64));
    let disk = if disk > 0 { format!(", replay buffer on disk {} MB", disk / MB as u64) } else { String::new() };
    format!(
        "memory: {} MB of its own ({} MB of that is the replay buffer), {} MB in RAM right now, graphics memory {graphics}{disk}",
        own / MB,
        buffer / MB,
        in_use / MB,
    )
}

/// What the process has for itself, and how much RAM it takes up right now
/// (which counts Windows' shared libraries too).
fn process_bytes() -> (usize, usize) {
    let mut m = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    unsafe {
        let counters = &mut m as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS;
        let _ = K32GetProcessMemoryInfo(GetCurrentProcess(), counters, m.cb);
    }
    (m.PrivateUsage, m.WorkingSetSize)
}

/// This process's memory on all graphics cards.
fn graphics_bytes() -> Option<u64> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut total = None;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            if let Ok(a) = adapter.cast::<IDXGIAdapter3>()
                && a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).is_ok()
            {
                *total.get_or_insert(0) += info.CurrentUsage;
            }
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_uses_it() {
        assert_eq!(
            line(210_400_000, 190_000_000, (159_000_000, 0), Some(75_000_000)),
            "memory: 210 MB of its own (159 MB of that is the replay buffer), 190 MB in RAM right now, graphics memory 75 MB"
        );
        assert!(line(0, 0, (0, 0), None).ends_with("graphics memory unknown"));
        assert!(line(0, 0, (0, 265_000_000), None).ends_with("unknown, replay buffer on disk 265 MB"));
    }

    #[test]
    fn logs_only_now_and_then() {
        let mut m = MemoryLog::default();
        assert!(!m.is_due(false, 0) && !m.is_due(true, 0) && !m.is_due(true, FIRST - 1));
        assert!(m.is_due(true, FIRST) && !m.is_due(true, FIRST + 1));
        assert!(m.is_due(true, FIRST + EVERY));
        // Off and on again: waits anew.
        assert!(!m.is_due(false, FIRST + 3 * EVERY) && !m.is_due(true, FIRST + 3 * EVERY));
    }

    #[test]
    fn reads_the_real_numbers() {
        let (own, in_use) = process_bytes();
        assert!(own > 100_000 && in_use > 100_000, "{own} {in_use}");
    }
}
