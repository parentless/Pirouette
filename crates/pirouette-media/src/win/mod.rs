//! Media Foundation plumbing shared by the reader and the compressor:
//! process-wide MF startup, per-thread COM init, HRESULT formatting.

pub mod compress;
mod gpu;
pub mod reader;
pub mod sound;

use std::cell::Cell;
use std::sync::Mutex;

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// "what failed: message (0xHRESULT)".
pub fn hr(what: &str, e: windows::core::Error) -> String {
    let msg = e.message();
    let msg = msg.trim();
    if msg.is_empty() {
        format!("{what} failed (0x{:08X})", e.code().0 as u32)
    } else {
        format!("{what} failed: {msg} (0x{:08X})", e.code().0 as u32)
    }
}

/// `.map_err(ctx("IMFSourceReader::ReadSample"))`
pub fn ctx(what: &'static str) -> impl FnOnce(windows::core::Error) -> String {
    move |e| hr(what, e)
}

static MF_USERS: Mutex<u32> = Mutex::new(0);

/// Keeps Media Foundation started while alive. Start/stop is counted across
/// the whole process, so overlapping uses on several threads are safe.
pub struct MfGuard(());

impl MfGuard {
    pub fn acquire() -> Result<Self, String> {
        let mut users = MF_USERS.lock().unwrap_or_else(|p| p.into_inner());
        if *users == 0 {
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(ctx("MFStartup"))?;
        }
        *users += 1;
        Ok(Self(()))
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        let mut users = MF_USERS.lock().unwrap_or_else(|p| p.into_inner());
        *users = users.saturating_sub(1);
        if *users == 0 {
            let _ = unsafe { MFShutdown() };
        }
    }
}

struct ComThread;

impl Drop for ComThread {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

thread_local! {
    static COM_READY: Cell<bool> = const { Cell::new(false) };
    static COM_OWNED: Cell<Option<ComThread>> = const { Cell::new(None) };
}

/// Initialise COM (MTA) on the calling thread once. A thread that is already
/// in another apartment mode (e.g. the UI's STA) is fine: Media Foundation
/// works there too.
pub fn ensure_com() {
    if COM_READY.with(|r| r.get()) {
        return;
    }
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_ok() {
        // S_OK or S_FALSE: both need a matching CoUninitialize at thread exit.
        COM_OWNED.with(|c| c.set(Some(ComThread)));
    } else {
        debug_assert!(hr == RPC_E_CHANGED_MODE || hr.is_err());
    }
    COM_READY.with(|r| r.set(true));
}

/// Null-terminated UTF-16 for a path.
pub fn wide(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

pub fn pack(hi: u32, lo: u32) -> u64 {
    (hi as u64) << 32 | lo as u64
}

pub fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}
