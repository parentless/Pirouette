//! Audio pipeline: WASAPI system loopback, an optional microphone and, on
//! Windows 11, per-app loopback streams, mixed on the shared clock and encoded
//! to AAC-LC. Every WASAPI packet carries a QPC timestamp, which is what keeps
//! audio in sync with video.
//!
//! Track 1 is always the mix of system audio and mic, so clips sound right in
//! any player. With separate tracks on, system audio and mic each get their own
//! track too, followed by one track per configured app and a few for apps that
//! are found by the sound they make (see detect.rs).

use crate::prelude::*;

use alloc::sync::Arc;
use core::mem::ManuallyDrop;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::rt::{Mutex, OnceLock};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::{SPEAKER_FRONT_LEFT, SPEAKER_FRONT_RIGHT, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, GetCurrentThread, SetThreadPriority,
    THREAD_PRIORITY_TIME_CRITICAL, WaitForSingleObject,
};
use windows::core::{HSTRING, Interface, Result, w};

use crate::clock::{self, SECOND};
use crate::detect::{self, Detected};
use crate::follow::{self, Follow};
use crate::line::{self, Faults, Inbox, Line};
use crate::log;
use crate::mux::{AUDIO_BITRATE, AUDIO_CHANNELS, AUDIO_RATE};
use crate::ring::{Packet, Ring};
use crate::sides::Sides;
use crate::trouble::{self, Part, Trouble};

const CH: usize = AUDIO_CHANNELS as usize;
const FRAME: usize = 1024; // AAC frame size in samples per channel
/// How far behind real time the mixer runs, so late device packets still make it in.
const MIX_DELAY: i64 = AUDIO_RATE as i64 / 10;
/// The same with tracks for single apps, whose packets can be a lot later.
const APP_MIX_DELAY: i64 = AUDIO_RATE as i64 * 3 / 10;
/// WASAPI's buffer for each stream, 100ns units. Long enough that no sound is
/// lost while a busy CPU keeps us from reading. Only devices stick to it: the
/// stream of a single app holds a few packets at most, see `Reader`.
const DEVICE_BUFFER: i64 = SECOND;
/// How often the devices are drained. A packet read this late still makes its
/// block, as long as this stays well under `MIX_DELAY` (100 ms).
const POLL_MS: u32 = 40;
/// An app's stream is read when Windows says there's sound, every 10 ms. If it
/// doesn't say so, it's read this often anyway.
const APP_WAIT_MS: u32 = 10;

/// How often to look for apps that were opened, closed, or make sound now.
const APP_CHECK: i64 = 2 * SECOND;
/// An app that was found has something to hear until it's been silent this
/// long, in frames. Shorter breaks are part of the sound.
const BREAK: i64 = AUDIO_RATE as i64 / 2;

/// How long after a launch at sign-in the audio devices are left alone.
const LOGIN_DELAY: i64 = 25 * SECOND;

/// An extra track with the audio of some apps, matched by exe name.
#[derive(Clone, PartialEq, Debug)]
pub struct AppTrack {
    pub name: String,
    /// Lowercase exe file names.
    pub exes: Vec<String>,
}

impl AppTrack {
    /// "Discord: discord.exe, other.exe", or just "discord.exe" (named after
    /// the exe). ".exe" is optional.
    pub fn parse(line: &str) -> Option<Self> {
        let (name, list) = line.split_once(':').unwrap_or(("", line));
        let exes: Vec<String> = list
            .split(',')
            .map(|e| e.trim().to_lowercase())
            .filter(|e| !e.is_empty())
            .map(|e| if e.ends_with(".exe") { e } else { e + ".exe" })
            .collect();
        let first = list.split(',').map(str::trim).find(|e| !e.is_empty())?;
        let name = match name.trim() {
            "" => crate::rt::path::file_stem(first).to_string(),
            n => n.to_string(),
        };
        Some(Self { name, exes })
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct AudioConfig {
    pub system: bool,
    /// Output endpoint id, or empty for the default output.
    pub system_device: String,
    pub mic: bool,
    /// Endpoint id, or empty for the default microphone.
    pub mic_device: String,
    pub mic_volume: f32,
    /// Give each source its own track after the mix.
    pub separate: bool,
    /// With that, also one for every app that makes sound.
    pub detect: bool,
    pub apps: Vec<AppTrack>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum TrackKind {
    Mix,
    System,
    Mic,
    /// One of `AudioConfig::apps`, or after those, one for an app that's found.
    App(usize),
}

impl AudioConfig {
    /// Apps are found in the system audio, so who has that off, or records
    /// just one output, doesn't get other sounds in their clips.
    fn detects(&self) -> bool {
        self.separate && self.detect && self.system && app_capture_supported()
    }

    fn tracks(&self) -> Vec<TrackKind> {
        let found = if self.detects() { detect::SLOTS } else { 0 };
        let apps = if self.separate && app_capture_supported() { self.apps.len() + found } else { 0 };
        let mut tracks = Vec::new();
        if self.system || self.mic || apps > 0 {
            tracks.push(TrackKind::Mix);
        }
        if self.separate {
            if self.system {
                tracks.push(TrackKind::System);
            }
            if self.mic {
                tracks.push(TrackKind::Mic);
            }
            tracks.extend((0..apps).map(TrackKind::App));
        }
        tracks
    }

    /// Track names, in the order they appear in clips. Empty = no audio. The
    /// ones for apps that are found have no name yet.
    pub fn track_names(&self) -> Vec<String> {
        let tracks = self.tracks();
        tracks
            .iter()
            .map(|t| match t {
                TrackKind::Mix if tracks.len() == 1 => "SoundHandler".to_string(),
                TrackKind::Mix => "All audio".to_string(),
                TrackKind::System => "System audio".to_string(),
                TrackKind::Mic => "Microphone".to_string(),
                TrackKind::App(i) => self.apps.get(*i).map(|a| a.name.clone()).unwrap_or_default(),
            })
            .collect()
    }

    /// Whether a source is heard on a track. The mix has everything, and as
    /// system audio already includes the apps, they're only added without it.
    fn feeds(&self, track: TrackKind, source: Kind) -> bool {
        match (track, source) {
            (TrackKind::Mix, Kind::System | Kind::Elsewhere | Kind::Mic) => true,
            (TrackKind::Mix, Kind::App { .. }) => !self.system,
            (TrackKind::System, Kind::System | Kind::Elsewhere) | (TrackKind::Mic, Kind::Mic) => true,
            (TrackKind::App(t), Kind::App { track, .. }) => t == track,
            _ => false,
        }
    }
}

/// Per-app capture (process loopback) arrived in Windows 11 (build 20348).
pub fn app_capture_supported() -> bool {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(crate::util::windows_build) >= 20348
}

pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn device_id(d: &IMMDevice) -> String {
    unsafe {
        d.GetId()
            .map(|p| {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
                s
            })
            .unwrap_or_default()
    }
}

fn device_name(d: &IMMDevice) -> String {
    unsafe {
        d.OpenPropertyStore(STGM_READ)
            .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
            .map(|v| v.to_string())
            .unwrap_or_else(|_| "Unknown device".into())
    }
}

fn list_devices(flow: EDataFlow) -> Vec<DeviceInfo> {
    let mut out = Vec::new();
    unsafe {
        let Ok(e) = enumerator() else { return out };
        let Ok(list) = e.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return out };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(d) = list.Item(i) else { continue };
            out.push(DeviceInfo { id: device_id(&d), name: device_name(&d) });
        }
    }
    out
}

/// Microphones for the settings UI.
pub fn list_microphones() -> Vec<DeviceInfo> {
    list_devices(eCapture)
}

/// Speakers, headphones and virtual outputs for the settings UI.
pub fn list_outputs() -> Vec<DeviceInfo> {
    list_devices(eRender)
}

/// Exe names of the apps currently playing (or set up to play) audio on any
/// output, for the settings UI's app picker.
pub fn apps_with_audio() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let Ok(e) = enumerator() else { return out };
        let Ok(list) = e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return out };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(d) = list.Item(i) else { continue };
            for exe in apps_on(&d) {
                if !out.iter().any(|o| o.eq_ignore_ascii_case(&exe)) {
                    out.push(exe);
                }
            }
        }
    }
    out.sort_by_key(|e| e.to_lowercase());
    out
}

/// The same for one output.
fn apps_on(output: &IMMDevice) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (pid, _) in sessions_on(output) {
        let Some(exe) = crate::util::process_path(pid) else { continue };
        let exe = crate::rt::path::file_name(&exe).to_string();
        if !["pirouette.exe", "pirouette-small.exe", "pirouette-ui.exe"].iter().any(|n| exe.eq_ignore_ascii_case(n))
            && !out.iter().any(|o| o.eq_ignore_ascii_case(&exe))
        {
            out.push(exe);
        }
    }
    out
}

/// The processes with sound open on an output, and whether each plays any.
fn sessions_on(output: &IMMDevice) -> Vec<(u32, bool)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(manager) = output.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return out };
        let Ok(sessions) = manager.GetSessionEnumerator() else { return out };
        for j in 0..sessions.GetCount().unwrap_or(0) {
            let Ok(session) = sessions.GetSession(j).and_then(|s| s.cast::<IAudioSessionControl2>()) else {
                continue;
            };
            let pid = session.GetProcessId().unwrap_or(0);
            if pid != 0 && session.IsSystemSoundsSession() != windows::Win32::Foundation::S_OK {
                out.push((pid, session.GetState().is_ok_and(|s| s == AudioSessionStateActive)));
            }
        }
    }
    out
}

/// The processes that play sound on these outputs (by id) right now.
fn playing_on(outputs: &[&str]) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let Ok(e) = enumerator() else { return out };
    for id in outputs {
        let Ok(d) = (unsafe { e.GetDevice(&HSTRING::from(*id)) }) else { continue };
        for (pid, plays) in sessions_on(&d) {
            if plays && !out.contains(&pid) {
                out.push(pid);
            }
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    System,
    /// Another output, while the default one is silent (see follow.rs).
    Elsewhere,
    Mic,
    /// One app's process tree, for app track `track`.
    App { track: usize, pid: u32 },
}

impl Kind {
    fn describe(self) -> String {
        match self {
            Kind::System => "system audio".into(),
            Kind::Elsewhere => "the output that has sound".into(),
            Kind::Mic => "microphone".into(),
            Kind::App { pid, .. } => format!("app audio (pid {pid})"),
        }
    }
}

struct Source {
    kind: Kind,
    /// Device we opened, to notice when the default device changes. Empty for
    /// app streams.
    device: String,
    client: IAudioClient,
    input: Input,
    /// Packets that were read but aren't in `line` yet.
    inbox: Inbox,
    gain: f32,
    line: Line,
    /// This source's samples for the frame being mixed.
    block: Vec<f32>,
    /// Only used for the microphone.
    sides: Sides,
    /// How often that was found, so it isn't logged forever.
    one_sided: u32,
    /// The device went away; drop this source and reopen it.
    lost: bool,
    health: Health,
}

struct Event(HANDLE);

impl Event {
    fn new() -> Result<Self> {
        unsafe { CreateEventW(None, false, false, None).map(Self) }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Where a source's packets come from.
enum Input {
    /// It keeps a second of sound, so it's read in passing.
    Device(IAudioCaptureClient),
    App(Reader),
}

/// Reads the stream of a single app on a thread of its own, the moment there's
/// something, like OBS and Windows' own sample do. Windows doesn't seem to give
/// such a stream the buffer it's asked for (others got 10 ms for the second
/// they wanted). So reading it in passing like a device, between encoding and
/// listing processes, can lose packets, and then the app's track skips. The
/// test `reads_the_sound_of_an_app_in_time` measures it.
struct Reader {
    shared: Arc<Mutex<Taken>>,
    stop: Arc<AtomicBool>,
    thread: Option<crate::rt::thread::JoinHandle>,
}

/// What a `Reader` has for the mixer.
#[derive(Default)]
struct Taken {
    inbox: Inbox,
    /// Why it stopped reading.
    error: Option<windows::core::Error>,
    /// The longest it took from one read to the next, in 100 ns.
    slowest: i64,
}

/// What a `Reader`'s thread works with.
struct Reading {
    capture: IAudioCaptureClient,
    ready: Event,
    shared: Arc<Mutex<Taken>>,
    stop: Arc<AtomicBool>,
}

// WASAPI's objects may be used from any thread that has set up COM the way all
// of ours do.
unsafe impl Send for Reading {}

impl Reader {
    fn start(capture: IAudioCaptureClient, ready: Event) -> Self {
        let shared = Arc::new(Mutex::new(Taken::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let reading = Reading { capture, ready, shared: shared.clone(), stop: stop.clone() };
        let thread = Some(crate::rt::thread::spawn("app-audio", move || reading.run()));
        Self { shared, stop, thread }
    }

    /// Everything since the last time, in exchange for an empty inbox.
    fn hand_over(&self, inbox: &mut Inbox, slowest: &mut i64) -> Result<()> {
        let mut taken = self.shared.lock();
        core::mem::swap(&mut taken.inbox, inbox);
        *slowest = taken.slowest;
        taken.error.take().map_or(Ok(()), Err)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join();
        }
    }
}

impl Reading {
    fn run(self) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            // It has a few microseconds of work to do, but on time, however
            // busy the game keeps the CPU.
            let mut task = 0;
            let urgent = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task);
            if urgent.is_err() {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            }
            self.read_all();
            // The stream has to go before COM does.
            drop(self);
            if let Ok(task) = urgent {
                let _ = AvRevertMmThreadCharacteristics(task);
            }
            CoUninitialize();
        }
    }

    fn read_all(&self) {
        let mut last = clock::now();
        while !self.stop.load(Ordering::Relaxed) {
            if unsafe { WaitForSingleObject(self.ready.0, APP_WAIT_MS) } == WAIT_FAILED {
                crate::rt::thread::sleep_ms(APP_WAIT_MS);
            }
            // The mixer only ever holds this for a swap.
            let mut taken = self.shared.lock();
            let now = clock::now();
            taken.slowest = taken.slowest.max(now - last);
            last = now;
            if let Err(e) = drain(&self.capture, &mut taken.inbox) {
                taken.error = Some(e);
                return;
            }
        }
    }
}

/// Take everything WASAPI has for us.
fn drain(capture: &IAudioCaptureClient, inbox: &mut Inbox) -> Result<()> {
    unsafe {
        while capture.GetNextPacketSize()? > 0 {
            let mut data = core::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let mut qpc = 0u64;
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
            let flag = |f: _AUDCLNT_BUFFERFLAGS| flags & f.0 as u32 != 0;
            let packet = line::Packet {
                time: (qpc != 0 && !flag(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR)).then_some(qpc as i64),
                now: clock::now(),
                frames: frames as usize,
                gap: flag(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY),
            };
            let samples: &[f32] = if flag(AUDCLNT_BUFFERFLAGS_SILENT) || data.is_null() {
                &[]
            } else {
                core::slice::from_raw_parts(data as *const f32, frames as usize * CH)
            };
            inbox.push(packet, samples);
            capture.ReleaseBuffer(frames)?;
        }
    }
    Ok(())
}

/// Which step of opening a device failed, and why.
type Step<T> = core::result::Result<T, (&'static str, windows::core::Error)>;

fn step(name: &'static str) -> impl FnOnce(windows::core::Error) -> (&'static str, windows::core::Error) {
    move |e| (name, e)
}

/// Ask WASAPI to hand us 48k stereo float whatever the device runs at.
/// `ready`: for a single app's stream, which Windows' own sample and OBS only
/// ever open with an event to signal. Devices do without.
fn start_client(client: &IAudioClient, loopback: bool, ready: Option<&Event>) -> Step<IAudioCaptureClient> {
    let format = WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: CH as u16,
            nSamplesPerSec: AUDIO_RATE,
            nAvgBytesPerSec: AUDIO_RATE * 4 * CH as u32,
            nBlockAlign: 4 * CH as u16,
            wBitsPerSample: 32,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    };
    let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if loopback {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }
    if ready.is_some() {
        flags |= AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    }
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            DEVICE_BUFFER,
            0,
            &format as *const _ as *const WAVEFORMATEX,
            None,
        )
        .map_err(step("setting it up"))?;
        if let Some(e) = ready {
            client.SetEventHandle(e.0).map_err(step("giving it an event"))?;
        }
        let capture: IAudioCaptureClient = client.GetService().map_err(step("asking for its sound"))?;
        client.Start().map_err(step("starting it"))?;
        Ok(capture)
    }
}

/// How a stream is doing, for the log.
struct Health {
    opened: i64,
    packets: u32,
    /// Places where Windows lost some sound before we got it.
    gaps: u32,
    bad_times: u32,
    /// The longest a packet took to get here after its end, in frames.
    latest: i64,
    /// The longest an app's stream went without being read, in 100 ns.
    slowest: i64,
    /// Loudest sample, 0 to 1, and the same for left and right.
    peak: f32,
    sides: [f32; CH],
    /// When there was last something to hear, or when it was opened.
    heard: i64,
    reported: bool,
}

impl Health {
    fn new() -> Self {
        let now = clock::now();
        Self { opened: now, packets: 0, gaps: 0, bad_times: 0, latest: 0, slowest: 0, peak: 0.0, sides: [0.0; CH], heard: now, reported: false }
    }

    fn text(&self, faults: &Faults) -> String {
        let quiet = match (self.packets, self.peak) {
            (0, _) => ", nothing arrived",
            (_, 0.0) => ", only silence",
            _ => "",
        };
        let reads = match self.slowest * 1000 / SECOND {
            0 => String::new(),
            ms => format!(", read every {ms} ms or sooner"),
        };
        format!(
            "{} packets, loudest {}% left and {}% right{quiet}, {} gaps, {} bad timestamps, up to {} ms late{reads}{}",
            self.packets,
            (self.sides[0] * 100.0) as u32,
            (self.sides[1] * 100.0) as u32,
            self.gaps,
            self.bad_times,
            self.latest * 1000 / AUDIO_RATE as i64,
            faults.text()
        )
    }

    /// Once, a while after opening: shows whether any sound came in at all.
    fn report(&mut self, kind: Kind, faults: &Faults) {
        if !self.reported && clock::now() - self.opened > 10 * SECOND {
            self.reported = true;
            log!("audio: {}, first 10 s: {}", kind.describe(), self.text(faults));
            if kind == Kind::System && self.peak == 0.0 {
                // Maybe nothing is playing, or it's playing on another output.
                crate::rt::thread::spawn("audio-report", log_devices);
            }
        }
    }
}

/// "48000 Hz, 2 channels, 32 bit": what the device itself runs at.
fn device_format(client: &IAudioClient) -> String {
    unsafe {
        let Ok(p) = client.GetMixFormat() else { return "unknown format".into() };
        let f = p.read_unaligned();
        CoTaskMemFree(Some(p as _));
        let (rate, channels, bits) = (f.nSamplesPerSec, f.nChannels, f.wBitsPerSample);
        format!("{rate} Hz, {channels} channels, {bits} bit")
    }
}

impl Source {
    /// Fails with the device's name, if it was found.
    /// `elsewhere`: the output's id for `Kind::Elsewhere`.
    fn open(
        kind: Kind,
        cfg: &AudioConfig,
        elsewhere: &str,
    ) -> core::result::Result<Self, (String, &'static str, windows::core::Error)> {
        let mut name = String::new();
        Self::open_named(kind, cfg, elsewhere, &mut name).map_err(|(step, e)| (name, step, e))
    }

    fn open_named(kind: Kind, cfg: &AudioConfig, elsewhere: &str, name: &mut String) -> Step<Self> {
        let chosen = match kind {
            Kind::Mic => cfg.mic_device.as_str(),
            Kind::Elsewhere => elsewhere,
            _ => cfg.system_device.as_str(),
        };
        let (client, device) = match kind {
            Kind::System | Kind::Elsewhere | Kind::Mic => unsafe {
                let e = enumerator().map_err(step("asking Windows for its devices"))?;
                let flow = if kind == Kind::Mic { eCapture } else { eRender };
                let device = if chosen.is_empty() {
                    e.GetDefaultAudioEndpoint(flow, eConsole).map_err(step("finding the default device"))?
                } else {
                    e.GetDevice(&HSTRING::from(chosen)).map_err(step("finding the chosen device"))?
                };
                *name = device_name(&device);
                (device.Activate::<IAudioClient>(CLSCTX_ALL, None).map_err(step("opening it"))?, device_id(&device))
            },
            Kind::App { pid, .. } => (process_loopback::activate(pid).map_err(step("opening it"))?, String::new()),
        };
        let app = matches!(kind, Kind::App { .. });
        let ready = if app { Some(Event::new().map_err(step("making an event"))?) } else { None };
        let capture = start_client(&client, kind != Kind::Mic, ready.as_ref())?;
        if !name.is_empty() {
            let which = match kind {
                _ if chosen.is_empty() => "the default",
                Kind::Elsewhere => "as the default one is silent",
                _ => "chosen in the settings",
            };
            log!("audio: {} is \"{name}\", {which}, {}", kind.describe(), device_format(&client));
        }
        Ok(Self {
            kind,
            device,
            client,
            input: match ready {
                Some(ready) => Input::App(Reader::start(capture, ready)),
                None => Input::Device(capture),
            },
            inbox: Inbox::default(),
            gain: if kind == Kind::Mic { cfg.mic_volume } else { 1.0 },
            line: Line::new(if app { line::APP } else { line::DEVICE }),
            block: vec![0.0; FRAME * CH],
            sides: Sides::default(),
            one_sided: 0,
            lost: false,
            health: Health::new(),
        })
    }

    /// Put everything that came in since the last time on the timeline.
    fn read(&mut self, origin: i64) -> Result<()> {
        let mut inbox = core::mem::take(&mut self.inbox);
        let result = match &self.input {
            Input::Device(capture) => drain(capture, &mut inbox),
            Input::App(reader) => reader.hand_over(&mut inbox, &mut self.health.slowest),
        };
        // An error doesn't take away what came before it.
        for (packet, samples) in inbox.iter() {
            self.place(packet, samples, origin);
        }
        inbox.clear();
        self.inbox = inbox;
        result
    }

    /// `samples`: none for a silent packet.
    fn place(&mut self, packet: line::Packet, samples: &[f32], origin: i64) {
        let frames = packet.frames;
        // The very first packet always counts as a gap.
        let gap = packet.gap && self.health.packets > 0;
        self.health.packets = self.health.packets.wrapping_add(1);
        self.health.gaps += gap as u32;
        self.health.bad_times = self.health.bad_times.saturating_add(packet.time.is_none() as u32);
        let frame = |t: i64| ((t - origin) as i128 * AUDIO_RATE as i128 / SECOND as i128) as i64;
        let (at, now) = (packet.time.map(frame), frame(packet.now));
        if let Some(at) = at {
            self.health.latest = self.health.latest.max(now - at - frames as i64);
        }

        let skip = self.line.place(at, now, frames);
        if self.kind == Kind::Mic
            && self.sides.listen(samples)
            && let Some(side) = self.sides.only()
        {
            self.one_sided += 1;
            if self.one_sided <= 3 {
                log!("audio: the microphone only has sound on the {side}, putting it in both ears");
            }
        }
        let mut peak = 0f32;
        for f in skip..frames {
            let mut pair = [0, 1].map(|c| samples.get(f * CH + c).copied().unwrap_or(0.0));
            for (most, s) in self.health.sides.iter_mut().zip(pair) {
                *most = most.max(s.abs());
                peak = peak.max(s.abs());
            }
            if self.kind == Kind::Mic {
                pair = self.sides.place(pair);
            }
            self.line.listen(pair);
            self.line.push(pair.map(|s| s * self.gain));
        }
        self.health.peak = self.health.peak.max(peak);
        if peak > follow::QUIET {
            self.health.heard = clock::now();
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
        let secs = (clock::now() - self.health.opened) / SECOND;
        log!("audio: closed {} after {secs} s: {}", self.kind.describe(), self.health.text(&self.line.faults));
    }
}

/// Process loopback clients are only handed out asynchronously, through a
/// completion callback. This is a minimal hand-written COM object for it that
/// just signals an event.
mod process_loopback {
    use core::ffi::c_void;
    use core::mem::ManuallyDrop;
    use core::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::Foundation::{CloseHandle, E_NOINTERFACE, HANDLE, S_OK, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::IAgileObject;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
    use windows::Win32::System::Variant::VT_BLOB;
    use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, Result};

    #[repr(C)]
    struct Handler {
        vtable: *const IActivateAudioInterfaceCompletionHandler_Vtbl,
        refs: AtomicU32,
        done: HANDLE,
    }

    static VTABLE: IActivateAudioInterfaceCompletionHandler_Vtbl = IActivateAudioInterfaceCompletionHandler_Vtbl {
        base__: IUnknown_Vtbl { QueryInterface: query_interface, AddRef: add_ref, Release: release },
        ActivateCompleted: activate_completed,
    };

    unsafe extern "system" fn query_interface(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        unsafe {
            let iid = &*iid;
            // Agile: the callback arrives on a worker thread.
            if *iid == IUnknown::IID || *iid == IActivateAudioInterfaceCompletionHandler::IID || *iid == IAgileObject::IID
            {
                add_ref(this);
                *out = this;
                S_OK
            } else {
                *out = core::ptr::null_mut();
                E_NOINTERFACE
            }
        }
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        unsafe { (*(this as *const Handler)).refs.fetch_add(1, Ordering::Relaxed) + 1 }
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        unsafe {
            let left = (*(this as *const Handler)).refs.fetch_sub(1, Ordering::AcqRel) - 1;
            if left == 0 {
                let handler = alloc::boxed::Box::from_raw(this as *mut Handler);
                let _ = CloseHandle(handler.done);
            }
            left
        }
    }

    unsafe extern "system" fn activate_completed(this: *mut c_void, _operation: *mut c_void) -> HRESULT {
        unsafe {
            let _ = SetEvent((*(this as *const Handler)).done);
        }
        S_OK
    }

    /// An audio client capturing everything `pid` and its child processes play.
    pub fn activate(pid: u32) -> Result<IAudioClient> {
        unsafe {
            let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                        TargetProcessId: pid,
                        ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                    },
                },
            };
            // Never dropped: PROPVARIANT's Drop would hand the blob, which
            // lives on this stack, to CoTaskMemFree.
            let mut prop = ManuallyDrop::new(PROPVARIANT::default());
            let value = &mut prop.Anonymous.Anonymous;
            value.vt = VT_BLOB;
            value.Anonymous.blob.cbSize = size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32;
            value.Anonymous.blob.pBlobData = &mut params as *mut _ as *mut u8;

            // The handler owns the event, so a late callback never signals a
            // closed handle.
            let done = CreateEventW(None, true, false, None)?;
            let raw = alloc::boxed::Box::into_raw(alloc::boxed::Box::new(Handler {
                vtable: &VTABLE,
                refs: AtomicU32::new(1),
                done,
            }));
            let handler = IActivateAudioInterfaceCompletionHandler::from_raw(raw as *mut c_void);
            let operation = ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*prop),
                &handler,
            )?;
            if WaitForSingleObject(done, 2000) != WAIT_OBJECT_0 {
                return Err(crate::rt::error("process loopback activation timed out"));
            }
            let mut result = S_OK;
            let mut client = None;
            operation.GetActivateResult(&mut result, &mut client)?;
            result.ok()?;
            client.ok_or_else(|| crate::rt::error("no audio client"))?.cast()
        }
    }
}

struct AacEncoder {
    mft: IMFTransform,
    output_size: u32,
}

impl AacEncoder {
    fn new() -> Result<Self> {
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)?;
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CH as u32)?;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 2 * CH as u32)?;
            input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_RATE * 2 * CH as u32)?;

            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            output.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            output.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)?;
            output.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CH as u32)?;
            output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_BITRATE / 8)?;
            output.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?; // raw AAC frames

            mft.SetInputType(0, &input, 0)?;
            mft.SetOutputType(0, &output, 0)?;
            let output_size = mft.GetOutputStreamInfo(0)?.cbSize.max(4096);
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { mft, output_size })
        }
    }

    fn encode(&mut self, pcm: &[i16], pts: i64, on_packet: &mut impl FnMut(Packet)) -> Result<()> {
        unsafe {
            let bytes = pcm.len() * 2;
            let buffer = MFCreateMemoryBuffer(bytes as u32)?;
            let mut ptr = core::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            core::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, ptr, bytes);
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts)?;
            sample.SetSampleDuration((pcm.len() / CH) as i64 * SECOND / AUDIO_RATE as i64)?;
            self.mft.ProcessInput(0, &sample, 0)?;

            loop {
                let out_sample = MFCreateSample()?;
                out_sample.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(Some(out_sample)),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0;
                let r = self.mft.ProcessOutput(0, &mut out, &mut status);
                let sample = ManuallyDrop::take(&mut out[0].pSample);
                drop(ManuallyDrop::take(&mut out[0].pEvents));
                match r {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) => return Err(e),
                }
                let Some(sample) = sample else { continue };
                let pts = sample.GetSampleTime()?;
                let buffer = sample.ConvertToContiguousBuffer()?;
                let mut ptr = core::ptr::null_mut();
                let mut len = 0u32;
                buffer.Lock(&mut ptr, None, Some(&mut len))?;
                let data = core::slice::from_raw_parts(ptr, len as usize).to_vec();
                buffer.Unlock()?;
                if !data.is_empty() {
                    on_packet(Packet { pts, key: true, data });
                }
            }
        }
    }
}

pub fn run(cfg: AudioConfig, ring: Arc<Mutex<Ring>>, stop: Arc<AtomicBool>, problem: Arc<Mutex<Vec<Trouble>>>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    // Started by Windows at sign-in: let Voicemeeter, Discord and the audio
    // drivers settle first. Grabbing devices while they're still starting up
    // can make them fail, or get us a device that's about to change anyway.
    // Counted from the launch, so capture that starts later doesn't wait.
    let wait = || LOGIN_DELAY - clock::uptime();
    if wait() > 0 && crate::util::launched_at_login() {
        log!("audio: started at sign-in, waiting {} s for audio apps to settle", wait() / SECOND);
        while wait() > 0 && !stop.load(Ordering::Relaxed) {
            crate::rt::thread::sleep_ms(100);
        }
    }
    // The audio timeline survives session restarts: after an error we fill the
    // downtime with silence instead of leaving a hole that breaks A/V sync.
    let origin = clock::now();
    let mut pos: i64 = 0;
    // This does too: the tracks still have the sound of these apps.
    let mut detected = Detected::default();
    // Sessions that failed right away, one after the other, and the last code.
    let (mut failures, mut last) = (0, None);
    while !stop.load(Ordering::Relaxed) {
        let started = clock::now();
        match session(&cfg, &ring, &stop, &problem, &mut detected, origin, &mut pos) {
            Ok(()) => break,
            Err(e) => {
                let code = e.code().0 as u32;
                failures = if clock::now() - started < 10 * SECOND { failures + 1 } else { 0 };
                if trouble::worth_logging(last, code, failures) {
                    log!("audio: stopped, starting again in a second: {}", trouble::describe(&e));
                }
                last = Some(code);
                // No sound at all, although every device may be fine.
                let trouble = Trouble { part: Part::Encoder, code, device: String::new() };
                set_problem(&problem, if failures >= trouble::TELL_AFTER { vec![trouble] } else { Vec::new() });
                for _ in 0..10 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    crate::rt::thread::sleep_ms(100);
                }
            }
        }
    }
}

/// The id of the output that's playing the loudest right now, if any is.
fn loudest_output(except: &[&str]) -> Option<String> {
    let mut best = (follow::QUIET, None);
    unsafe {
        let list = enumerator().ok()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(d) = list.Item(i) else { continue };
            let id = device_id(&d);
            if except.contains(&id.as_str()) {
                continue;
            }
            let meter = d.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None);
            let peak = meter.and_then(|m| m.GetPeakValue()).unwrap_or(0.0);
            if peak > best.0 {
                best = (peak, Some(id));
            }
        }
    }
    best.1
}

fn default_device(kind: Kind) -> Option<String> {
    let flow = if kind == Kind::Mic { eCapture } else { eRender };
    unsafe { enumerator().ok()?.GetDefaultAudioEndpoint(flow, eConsole).ok().map(|d| device_id(&d)) }
}

/// Keeps the set of open sources in line with the config: reopens devices
/// that went away or stopped being the default, and follows apps as they
/// start and exit.
struct Sources {
    list: Vec<Source>,
    /// Apps that failed to open; they aren't tried again.
    failed: Vec<Kind>,
    /// When to try the system and mic devices again, and why they failed.
    retry: Vec<Retry>,
    follow: Follow,
}

struct Retry {
    kind: Kind,
    attempts: u32,
    next: i64,
    code: u32,
    device: String,
}

/// Wait before the next try: 1, 2, 5, 15, then every 30 seconds. Retrying
/// every second forever fights apps that are busy setting up their devices.
fn backoff(attempts: u32) -> i64 {
    const STEPS: [i64; 5] = [1, 2, 5, 15, 30];
    STEPS[(attempts as usize).min(STEPS.len() - 1)] * SECOND
}

impl Sources {
    fn open(&mut self, kind: Kind, cfg: &AudioConfig) {
        self.open_on(kind, cfg, "");
    }

    fn open_on(&mut self, kind: Kind, cfg: &AudioConfig, elsewhere: &str) {
        match Source::open(kind, cfg, elsewhere) {
            Ok(s) => {
                match self.retry.iter().find(|r| r.kind == kind) {
                    Some(r) => log!("audio: opened {} on try {}", kind.describe(), r.attempts + 2),
                    None => log!("audio: opened {}", kind.describe()),
                }
                self.failed.retain(|&k| k != kind);
                self.retry.retain(|r| r.kind != kind);
                self.list.push(s);
            }
            Err((device, step, e)) => {
                let code = e.code().0 as u32;
                let on = if device.is_empty() { String::new() } else { format!(" (\"{device}\")") };
                if matches!(kind, Kind::App { .. } | Kind::Elsewhere) {
                    // Tried once per process, or until the devices change.
                    log!("audio: couldn't open {}, {step} failed: {}", kind.describe(), trouble::describe(&e));
                    self.failed.push(kind);
                    return;
                }
                let before = self.retry.iter().position(|r| r.kind == kind).map(|i| self.retry.remove(i));
                let attempts = before.as_ref().map_or(0, |r| r.attempts + 1);
                let wait = backoff(attempts);
                if trouble::worth_logging(before.map(|r| r.code), code, attempts) {
                    log!(
                        "audio: couldn't open {}{on}, {step} failed: {}. Try {}, the next in {} s",
                        kind.describe(),
                        trouble::describe(&e),
                        attempts + 1,
                        wait / SECOND
                    );
                }
                if attempts == trouble::TELL_AFTER {
                    // Not on this thread: a stuck driver would hold up the
                    // devices that work.
                    crate::rt::thread::spawn("audio-report", log_devices);
                }
                self.retry.push(Retry { kind, attempts, next: clock::now() + wait, code, device });
            }
        }
    }

    /// The devices that keep failing to open.
    fn problem(&self) -> Vec<Trouble> {
        let mut stuck: Vec<Trouble> = Vec::new();
        for (kind, part) in [(Kind::System, Part::Output), (Kind::Mic, Part::Mic)] {
            let failing = self.retry.iter().filter(|r| r.kind == kind && r.attempts >= trouble::TELL_AFTER);
            stuck.extend(failing.map(|r| Trouble { part, code: r.code, device: r.device.clone() }));
        }
        stuck
    }

    /// `changed`: Windows reported a device change since the last call.
    /// `settled`: no change is still in flight, so it's a good time to (re)open.
    fn update_devices(&mut self, cfg: &AudioConfig, changed: bool, settled: bool) {
        let now = clock::now();
        for (kind, enabled, chosen) in
            [(Kind::System, cfg.system, &cfg.system_device), (Kind::Mic, cfg.mic, &cfg.mic_device)]
        {
            if !enabled {
                continue;
            }
            let current = self.list.iter().position(|s| s.kind == kind);
            let stale = match current {
                None => settled && self.retry.iter().all(|r| r.kind != kind || r.next <= now),
                Some(i) => {
                    let s = &self.list[i];
                    // Follow default device changes (e.g. switching to headphones).
                    (s.lost && settled)
                        || (changed && chosen.is_empty() && default_device(kind).is_some_and(|d| d != s.device))
                }
            };
            if stale {
                if let Some(i) = current {
                    log!("audio: {} changed, reopening", kind.describe());
                    self.list.remove(i);
                }
                self.open(kind, cfg);
            }
        }
    }

    /// Once a second, for "default" as the output: also record another one
    /// while the default is silent and that one isn't.
    fn update_elsewhere(&mut self, cfg: &AudioConfig, changed: bool) {
        if changed {
            self.failed.retain(|&k| k != Kind::Elsewhere);
        }
        self.list.retain(|s| s.kind != Kind::Elsewhere || !s.lost);
        if !cfg.system || !cfg.system_device.is_empty() || self.failed.contains(&Kind::Elsewhere) {
            return;
        }
        let Some(system) = self.list.iter().find(|s| s.kind == Kind::System) else { return };
        let (default, heard, peak) = (system.device.clone(), system.health.heard, system.health.peak);
        // It may have become the default.
        self.list.retain(|s| s.kind != Kind::Elsewhere || s.device != default);
        let other = self.list.iter().find(|s| s.kind == Kind::Elsewhere);
        let latest = other.map_or(heard, |s| s.health.heard.max(heard));
        let never = other.is_none() && peak <= follow::QUIET;
        let now = clock::now();
        let loudest = if Follow::should_look((now - latest) / SECOND, never) {
            loudest_output(&[&default, other.map_or("", |s| &s.device)])
        } else {
            None
        };
        let default_plays = peak > follow::QUIET && now - heard < SECOND;
        match self.follow.check(other.is_some(), default_plays, loudest) {
            follow::Step::Stay => {}
            follow::Step::Follow(id) => {
                self.list.retain(|s| s.kind != Kind::Elsewhere);
                self.open_on(Kind::Elsewhere, cfg, &id);
            }
            follow::Step::Return => {
                log!("audio: the default output has sound again");
                self.list.retain(|s| s.kind != Kind::Elsewhere);
            }
        }
    }

    fn update_apps(&mut self, cfg: &AudioConfig, tracks: &[TrackKind], detected: &mut Detected, ring: &Mutex<Ring>) {
        // Listing every process isn't free, and not everyone has app tracks.
        if !tracks.iter().any(|t| matches!(t, TrackKind::App(_))) {
            return;
        }
        let processes = crate::util::processes();
        let mut by_hand = Vec::new();
        for (track, app) in cfg.apps.iter().enumerate() {
            let exes = &app.exes;
            // One stream per process tree: skip processes started by another
            // instance of the same app (browsers and Discord run dozens).
            let matching: Vec<&crate::util::Process> =
                processes.iter().filter(|p| exes.iter().any(|e| e.eq_ignore_ascii_case(&p.exe))).collect();
            let roots: Vec<u32> = matching
                .iter()
                .filter(|p| !matching.iter().any(|q| q.pid == p.parent && q.pid != p.pid))
                .map(|p| p.pid)
                .collect();
            self.record_app(track, &roots, cfg);
            by_hand.extend(roots);
        }
        if !cfg.detects() {
            return;
        }
        let outputs: Vec<&str> = self
            .list
            .iter()
            .filter(|s| matches!(s.kind, Kind::System | Kind::Elsewhere) && !s.lost)
            .map(|s| s.device.as_str())
            .collect();
        let playing = playing_on(&outputs);
        // Which of the tracks in the ring this is.
        let index = |slot| tracks.iter().position(|&t| t == TrackKind::App(cfg.apps.len() + slot)).unwrap_or(usize::MAX);
        let is_empty = |slot| !ring.lock().needs_silence(index(slot));
        for (slot, name) in detected.update(&playing, &by_hand, &processes, is_empty) {
            log!("audio: \"{name}\" plays sound, giving it a track");
            ring.lock().name_audio_track(index(slot), name);
        }
        for slot in 0..detect::SLOTS {
            self.record_app(cfg.apps.len() + slot, detected.streams(slot), cfg);
        }
    }

    /// Have a stream open for each of `pids`, and no others, for an app track.
    fn record_app(&mut self, track: usize, pids: &[u32], cfg: &AudioConfig) {
        self.list.retain(|s| match s.kind {
            Kind::App { track: t, pid } if t == track => !s.lost && pids.contains(&pid),
            _ => true,
        });
        self.failed.retain(|k| !matches!(k, Kind::App { track: t, pid } if *t == track && !pids.contains(pid)));
        for &pid in pids {
            let kind = Kind::App { track, pid };
            if !self.list.iter().any(|s| s.kind == kind) && !self.failed.contains(&kind) {
                self.open(kind, cfg);
            }
        }
    }
}

fn session(
    cfg: &AudioConfig,
    ring: &Mutex<Ring>,
    stop: &AtomicBool,
    problem: &Mutex<Vec<Trouble>>,
    detected: &mut Detected,
    origin: i64,
    pos: &mut i64,
) -> Result<()> {
    let tracks = cfg.tracks();
    // Each track gets one once it has something to record.
    let mut encoders: Vec<Option<AacEncoder>> = tracks.iter().map(|_| None).collect();
    let mut sources = Sources { list: Vec::new(), failed: Vec::new(), retry: Vec::new(), follow: Follow::default() };
    // Windows tells us when devices come and go. If that's unavailable, fall
    // back to checking every second.
    let watch = DeviceWatch::new().map_err(|e| log!("audio: no device notifications, polling instead: {e}")).ok();
    sources.update_devices(cfg, false, true);
    sources.update_apps(cfg, &tracks, detected, ring);
    set_problem(problem, sources.problem());
    // A track gets no packets until one of its sources opens, so a clip never
    // carries a silent track. After that it runs without gaps (silence while
    // a device is away), which the muxer relies on. Only the track of an app
    // ends again: once the app is closed and no clip can have its sound. One
    // that was found by its sound only starts with that, and ends the same way
    // when it's been quiet for long, so there are no tracks with nothing on.
    log!("audio: {} track(s), {} source(s)", tracks.len(), sources.list.len());

    let mut mix = vec![0f32; FRAME * CH];
    let mut pcm = vec![0i16; FRAME * CH];
    let delay = if tracks.iter().any(|t| matches!(t, TrackKind::App(_))) { APP_MIX_DELAY } else { MIX_DELAY };
    let mut last_device_check = clock::now();
    let mut last_app_check = clock::now();
    // For each track, when there was last something to hear.
    let mut heard: Vec<Option<i64>> = vec![None; tracks.len()];

    while !stop.load(Ordering::Relaxed) {
        for s in sources.list.iter_mut() {
            if let Err(e) = s.read(origin) {
                if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                    log!("audio: {} went away: {}", s.kind.describe(), trouble::describe(&e));
                    s.lost = true;
                } else if matches!(s.kind, Kind::Elsewhere | Kind::App { .. }) {
                    // Only an extra: the others carry on. An app gets another
                    // try, unless it keeps failing.
                    log!("audio: reading {} failed: {}", s.kind.describe(), trouble::describe(&e));
                    s.lost = true;
                    if s.kind == Kind::Elsewhere || broke_early(s.health.opened) {
                        sources.failed.push(s.kind);
                    }
                } else {
                    log!("audio: reading {} failed", s.kind.describe());
                    return Err(e);
                }
            }
            s.health.report(s.kind, &s.line.faults);
        }

        let now = clock::now();
        if now - last_device_check > SECOND {
            last_device_check = now;
            let (changed, settled) = device_events(now);
            if changed {
                log!("audio: Windows reported a device change");
            }
            sources.update_devices(cfg, changed || watch.is_none(), settled);
            sources.update_elsewhere(cfg, changed);
            set_problem(problem, sources.problem());
        }
        if now - last_app_check > APP_CHECK {
            last_app_check = now;
            sources.update_apps(cfg, &tracks, detected, ring);
        }

        let target = (now - origin) as i128 * AUDIO_RATE as i128 / SECOND as i128 - delay as i128;
        while *pos + FRAME as i64 <= target as i64 {
            for s in sources.list.iter_mut() {
                s.line.take(*pos, &mut s.block);
            }
            let pts = origin + *pos * SECOND / AUDIO_RATE as i64;
            for (i, (&track, encoder)) in tracks.iter().zip(encoders.iter_mut()).enumerate() {
                let mut open = sources.list.iter().any(|s| cfg.feeds(track, s.kind));
                let is_app = matches!(track, TrackKind::App(_));
                // None for one that was found: that's in the log already.
                let app = if let TrackKind::App(a) = track { cfg.apps.get(a).map(|a| &a.name) } else { None };
                if is_app && app.is_none() {
                    let loud = |s: &Source| cfg.feeds(track, s.kind) && s.block.iter().any(|v| v.abs() > follow::QUIET);
                    if open && sources.list.iter().any(loud) {
                        heard[i] = Some(*pos);
                    }
                    open = heard[i].is_some_and(|t| *pos - t < BREAK);
                }
                let goes_on = if is_app { open || ring.lock().needs_silence(i) } else { open || encoder.is_some() };
                if !goes_on {
                    if encoder.take().is_some() && let Some(name) = app {
                        log!("audio: \"{name}\" isn't open any more, leaving it out of clips");
                    }
                    continue;
                }
                let encoder = match encoder {
                    Some(e) => e,
                    None => {
                        if let Some(name) = app {
                            log!("audio: \"{name}\" is open, giving it a track");
                        }
                        let new = AacEncoder::new();
                        encoder.insert(new.inspect_err(|_| log!("audio: couldn't set up Windows' AAC encoder"))?)
                    }
                };
                mix.fill(0.0);
                for s in sources.list.iter().filter(|s| cfg.feeds(track, s.kind)) {
                    for (m, b) in mix.iter_mut().zip(&s.block) {
                        *m += b;
                    }
                }
                for (o, &m) in pcm.iter_mut().zip(&mix) {
                    *o = (m.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                }
                encoder.encode(&pcm, pts, &mut |p| ring.lock().push_audio(i, p, !is_app || open))?;
            }
            *pos += FRAME as i64;
        }
        crate::rt::thread::sleep_ms(POLL_MS);
    }
    problem.lock().clear();
    Ok(())
}

/// Whether an app's stream that broke was only opened a moment ago.
fn broke_early(opened: i64) -> bool {
    clock::now() - opened < 10 * SECOND
}

fn set_problem(problem: &Mutex<Vec<Trouble>>, now: Vec<Trouble>) {
    let mut current = problem.lock();
    if *current != now {
        *current = now;
    }
}

/// How long a burst of device events has to stay quiet before we react.
/// Voicemeeter and friends fire dozens while they start up.
const SETTLE: i64 = SECOND * 3 / 2;

/// Every audio device and which apps use it, to go with an error or silence.
/// One of them may be what holds the device, or play on another one.
fn log_devices() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        for (what, flow) in [("output", eRender), ("microphone", eCapture)] {
            let list = enumerator().and_then(|e| {
                let default = e.GetDefaultAudioEndpoint(flow, eConsole).map(|d| device_id(&d)).unwrap_or_default();
                Ok((e.EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATEMASK_ALL))?, default))
            });
            let (list, default) = match list {
                Ok(l) => l,
                Err(e) => {
                    log!("audio: can't list the {what}s: {}", trouble::describe(&e));
                    continue;
                }
            };
            for i in 0..list.GetCount().unwrap_or(0) {
                let Ok(d) = list.Item(i) else { continue };
                let state = match d.GetState().unwrap_or_default() {
                    DEVICE_STATE_ACTIVE => "ready",
                    DEVICE_STATE_DISABLED => "turned off in Windows",
                    DEVICE_STATE_UNPLUGGED => "unplugged",
                    // Old drivers leave dozens of these behind.
                    _ => continue,
                };
                let is_default = if device_id(&d) == default { ", the default" } else { "" };
                let apps = if flow == eRender && state == "ready" { apps_on(&d) } else { Vec::new() };
                let apps = if apps.is_empty() { String::new() } else { format!(", used by {}", apps.join(", ")) };
                log!("audio:   {what} \"{}\": {state}{is_default}{apps}", device_name(&d));
            }
        }
        CoUninitialize();
    }
}

/// (a device change is due for handling, no change is still in flight)
fn device_events(now: i64) -> (bool, bool) {
    let at = notifications::CHANGED_AT.load(Ordering::Relaxed);
    if at == 0 {
        return (false, true);
    }
    if now - at < SETTLE {
        return (false, false);
    }
    // If another event slipped in meanwhile, keep it for the next round.
    let _ = notifications::CHANGED_AT.compare_exchange(at, 0, Ordering::Relaxed, Ordering::Relaxed);
    (true, true)
}

/// Subscribes to Windows' "device added / removed / default changed" events.
struct DeviceWatch {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl DeviceWatch {
    fn new() -> Result<Self> {
        let enumerator = enumerator()?;
        let client = notifications::client();
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client)? };
        Ok(Self { enumerator, client })
    }
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        unsafe {
            let _ = self.enumerator.UnregisterEndpointNotificationCallback(&self.client);
        }
    }
}

/// A minimal hand-written IMMNotificationClient (like the process loopback
/// handler above, this avoids pulling in the `implement` macro). It only
/// records when something changed; the audio thread does the work.
mod notifications {
    use core::ffi::c_void;
    use core::sync::atomic::{AtomicI64, Ordering};

    use windows::Win32::Foundation::{E_NOINTERFACE, PROPERTYKEY, S_OK};
    use windows::Win32::Media::Audio::*;
    use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR};

    /// When the latest event came in (shared clock), or 0 if none is pending.
    pub static CHANGED_AT: AtomicI64 = AtomicI64::new(0);

    fn changed() {
        CHANGED_AT.store(crate::clock::now(), Ordering::Relaxed);
    }

    #[repr(C)]
    struct Client {
        vtable: *const IMMNotificationClient_Vtbl,
    }
    // The vtable is immutable and the object holds no state.
    unsafe impl Sync for Client {}

    static VTABLE: IMMNotificationClient_Vtbl = IMMNotificationClient_Vtbl {
        base__: IUnknown_Vtbl { QueryInterface: query_interface, AddRef: add_ref, Release: release },
        OnDeviceStateChanged: on_state_changed,
        OnDeviceAdded: on_device,
        OnDeviceRemoved: on_device,
        OnDefaultDeviceChanged: on_default_changed,
        OnPropertyValueChanged: on_property_changed,
    };
    static CLIENT: Client = Client { vtable: &VTABLE };

    pub fn client() -> IMMNotificationClient {
        // The object is static, so reference counting is a formality.
        unsafe { IMMNotificationClient::from_raw(&CLIENT as *const Client as *mut c_void) }
    }

    unsafe extern "system" fn query_interface(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        unsafe {
            let iid = &*iid;
            if *iid == IUnknown::IID || *iid == IMMNotificationClient::IID {
                *out = this;
                S_OK
            } else {
                *out = core::ptr::null_mut();
                E_NOINTERFACE
            }
        }
    }

    unsafe extern "system" fn add_ref(_: *mut c_void) -> u32 {
        1
    }

    unsafe extern "system" fn release(_: *mut c_void) -> u32 {
        1
    }

    unsafe extern "system" fn on_state_changed(_: *mut c_void, _: PCWSTR, _: DEVICE_STATE) -> HRESULT {
        changed();
        S_OK
    }

    unsafe extern "system" fn on_device(_: *mut c_void, _: PCWSTR) -> HRESULT {
        changed();
        S_OK
    }

    unsafe extern "system" fn on_default_changed(_: *mut c_void, _: EDataFlow, _: ERole, _: PCWSTR) -> HRESULT {
        changed();
        S_OK
    }

    // Fires constantly (volume, names...), and none of it matters to us.
    unsafe extern "system" fn on_property_changed(_: *mut c_void, _: PCWSTR, _: PROPERTYKEY) -> HRESULT {
        S_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test machines may have no sound at all. But where an app's stream opens
    /// in the plain way, it has to open the way the recorder does it too.
    #[test]
    fn opens_the_sound_of_an_app() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let open = |ready: Option<&Event>| {
            let client = process_loopback::activate(std::process::id()).map_err(|e| ("activating it", e))?;
            start_client(&client, true, ready).map(|_| ())
        };
        if let Err((step, e)) = open(None) {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "app sound test: SKIPPED, {step} failed: {e}");
            return;
        }
        for _ in 0..3 {
            open(Some(&Event::new().unwrap())).unwrap();
        }
    }

    /// How much sound Windows keeps for an app's stream that isn't read for
    /// half a second, and that a `Reader` gets all of it. Only measured, as
    /// there may be no sound at all on a test machine, or a busy one.
    #[test]
    fn reads_the_sound_of_an_app_in_time() {
        use std::io::Write;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let ms = |t: i64| t * 1000 / SECOND;
        let say = |text: String| {
            let _ = writeln!(std::io::stderr(), "app sound test: {text}");
        };
        let sum = |inbox: &Inbox| {
            let mut line = Line::new(line::APP);
            let (mut packets, mut frames, mut span) = (0, 0, 0);
            let first = inbox.iter().find_map(|(p, _)| p.time).unwrap_or(0);
            for (p, _) in inbox.iter() {
                line.place(p.time.map(|t| (t - first) * AUDIO_RATE as i64 / SECOND), 0, p.frames);
                (0..p.frames).for_each(|_| line.push([0.0; CH]));
                (packets, frames) = (packets + 1, frames + p.frames);
                span = p.time.map_or(span, |t| ms(t - first));
            }
            format!("{packets} packets, {} ms of sound over {span} ms{}", frames * 1000 / AUDIO_RATE as usize, line.faults.text())
        };
        for reader in [false, true] {
            let ready = Event::new().unwrap();
            let opened = process_loopback::activate(std::process::id())
                .and_then(|client| start_client(&client, true, Some(&ready)).map(|c| (client, c)).map_err(|(_, e)| e));
            let (client, capture) = match opened {
                Ok(o) => o,
                Err(e) => return say(format!("SKIPPED, no stream: {e}")),
            };
            let mut inbox = Inbox::default();
            if reader {
                let reader = Reader::start(capture, ready);
                crate::rt::thread::sleep_ms(1000);
                let mut slowest = 0;
                reader.hand_over(&mut inbox, &mut slowest).unwrap();
                say(format!("on its own thread for 1 s, every {} ms or sooner: {}", ms(slowest), sum(&inbox)));
            } else {
                crate::rt::thread::sleep_ms(200);
                drain(&capture, &mut inbox).unwrap();
                inbox.clear();
                crate::rt::thread::sleep_ms(500);
                drain(&capture, &mut inbox).unwrap();
                say(format!("not read for 500 ms: {}", sum(&inbox)));
            }
            let _ = unsafe { client.Stop() };
        }
    }

    #[test]
    fn backs_off_between_device_retries() {
        let secs: Vec<i64> = (0..8).map(|n| backoff(n) / SECOND).collect();
        assert_eq!(secs, [1, 2, 5, 15, 30, 30, 30, 30]);
    }

    #[test]
    fn reports_locked_devices_only_once_they_keep_failing() {
        let retry = |kind, attempts, in_use: bool| {
            let code = if in_use { AUDCLNT_E_DEVICE_IN_USE } else { windows::Win32::Foundation::E_FAIL };
            Retry { kind, attempts, next: 0, code: code.0 as u32, device: "Headset".into() }
        };
        let mut sources = Sources {
            list: Vec::new(),
            failed: Vec::new(),
            retry: vec![retry(Kind::System, 1, true)],
            follow: Follow::default(),
        };
        let line = |s: &Sources| trouble::line(&s.problem());
        assert_eq!(line(&sources), "");
        sources.retry = vec![retry(Kind::System, 2, true)];
        assert_eq!(line(&sources), "Audio error: output locked by another app");
        sources.retry = vec![retry(Kind::System, 3, true), retry(Kind::Mic, 2, false)];
        assert_eq!(line(&sources), "Audio error: output locked by another app, mic won't open (0x80004005)");
        sources.retry = vec![retry(Kind::Mic, 5, false)];
        assert_eq!(line(&sources), "Audio error: mic won't open (0x80004005)");
    }

    #[test]
    fn the_first_track_has_every_sound_once() {
        let config = |system, mic| AudioConfig {
            system,
            system_device: String::new(),
            mic,
            mic_device: String::new(),
            mic_volume: 1.0,
            separate: true,
            detect: true,
            apps: vec![AppTrack::parse("Discord: discord.exe").unwrap()],
        };
        let heard = |c: AudioConfig| {
            [Kind::System, Kind::Mic, Kind::App { track: 0, pid: 1 }].map(|kind| c.feeds(TrackKind::Mix, kind))
        };
        // System audio has the app already.
        assert_eq!(heard(config(true, true)), [true, true, false]);
        assert!(config(true, true).feeds(TrackKind::Mix, Kind::Elsewhere));
        assert!(config(true, true).feeds(TrackKind::System, Kind::Elsewhere));
        assert!(!config(true, true).feeds(TrackKind::Mic, Kind::Elsewhere));
        // Without it, the app was missing when the microphone was on.
        assert_eq!(heard(config(false, true)), [true, true, true]);
        assert_eq!(heard(config(false, false)), [true, true, true]);
    }

    #[test]
    fn tracks_for_found_apps_come_last_and_without_a_name() {
        let mut c = AudioConfig {
            system: true,
            system_device: String::new(),
            mic: true,
            mic_device: String::new(),
            mic_volume: 1.0,
            separate: true,
            detect: true,
            apps: vec![AppTrack::parse("Discord: discord.exe").unwrap()],
        };
        let supported = app_capture_supported();
        let names = c.track_names();
        assert_eq!(names[..3], ["All audio", "System audio", "Microphone"]);
        assert_eq!(names.len(), if supported { 4 + detect::SLOTS } else { 3 });
        if supported {
            assert_eq!(names[3], "Discord");
            assert!(names[4..].iter().all(String::is_empty));
            let first = TrackKind::App(1);
            assert!(c.tracks().contains(&first));
            assert!(c.feeds(first, Kind::App { track: 1, pid: 7 }) && !c.feeds(first, Kind::App { track: 0, pid: 7 }));
        }
        // What isn't in the system audio isn't looked for.
        let off: [fn(&mut AudioConfig); 3] = [|c| c.system = false, |c| c.detect = false, |c| c.separate = false];
        for off in off {
            let mut c = c.clone();
            off(&mut c);
            assert!(!c.detects() && c.track_names().iter().all(|n| !n.is_empty()));
        }
        (c.mic, c.separate) = (false, false);
        assert_eq!(c.track_names(), ["SoundHandler"]);
    }

    /// There may be no sound at all on a test machine, but looking for it goes
    /// through all of Windows' lists.
    #[test]
    fn looks_for_apps_without_a_hitch() {
        use std::io::Write;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let start = clock::now();
        let processes = crate::util::processes();
        assert!(processes.iter().any(|p| p.pid == std::process::id()));
        let output = default_device(Kind::System);
        let playing = playing_on(&output.as_deref().map_or(vec!["no such output"], |id| vec![id]));
        let new = Detected::default().update(&playing, &[], &processes, |_| true);
        let us = (clock::now() - start) / 10;
        let _ = writeln!(
            std::io::stderr(),
            "app detection test: {} processes, output {}, {} playing, {} found, {us} us",
            processes.len(),
            if output.is_some() { "found" } else { "missing" },
            playing.len(),
            new.len()
        );
    }

    #[test]
    fn parses_app_tracks() {
        let t = AppTrack::parse("Browser: Chrome.exe, firefox ,").unwrap();
        assert_eq!(t.name, "Browser");
        assert_eq!(t.exes, vec!["chrome.exe", "firefox.exe"]);
        let t = AppTrack::parse(" Discord.exe ").unwrap();
        assert_eq!((t.name.as_str(), t.exes.as_slice()), ("Discord", &["discord.exe".to_string()][..]));
        assert!(AppTrack::parse("Nothing:").is_none());
        assert!(AppTrack::parse("  ").is_none());
    }
}
