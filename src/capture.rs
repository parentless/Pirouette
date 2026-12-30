//! Video pipeline: desktop duplication -> GPU colour conversion/scaling ->
//! hardware encoder -> ring buffer. Runs on its own thread at a fixed frame
//! rate; if the screen hasn't changed we re-encode the last frame, and after a
//! while only now and then (see pacing.rs).

use crate::prelude::*;

use alloc::sync::Arc;
use core::mem::ManuallyDrop;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::rt::Mutex;

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_PREFERRED_MODE, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
    QueryDisplayConfig,
};
use windows::Win32::Foundation::{E_ACCESSDENIED, FILETIME, HMODULE, LUID, RECT};
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_REGISTRY_SETTINGS, EnumDisplaySettingsW};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentProcess, GetProcessTimes, INFINITE,
    SetWaitableTimer, TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::core::{Interface, Owned, PCWSTR, Result};

use crate::clock::{self, SECOND};
use crate::cursor::CursorOverlay;
use crate::encoder::{self, Encoder, EncoderSettings};
use crate::log;
use crate::mux::Codec;
use crate::pacing::{HoldPolicy, Keyframes, Pacer, Reattach, Stats, Step};
use crate::ring::{Packet, Ring, VideoFormat};
use crate::still::{Copy, Tap};

#[derive(Clone)]
pub struct VideoConfig {
    pub monitor: usize,
    pub fps: u32,
    /// Used if the graphics card can encode it, or else H.264.
    pub codec: Codec,
    pub bitrate: u32,
    /// Don't go below `bitrate` in calm scenes.
    pub steady_bitrate: bool,
    /// Output height, or 0 for native resolution.
    pub height: u32,
    /// Draw the mouse cursor into the video.
    pub cursor: bool,
    /// Record at the desktop size and the panel's shape when a game switches
    /// the display to another mode (see `stretched_size`).
    pub keep_stretched: bool,
    /// `SetGPUThreadPriority` value (-7..=7) for the capture device.
    pub gpu_priority: i32,
    /// Run the capture thread below the highest priority, to leave the game alone.
    pub low_impact: bool,
    /// Keep frames until just before the next tick (see `HoldPolicy`).
    pub hold_frames: bool,
    /// Log counters every `STATS_EVERY`.
    pub capture_stats: bool,
    /// Start with `FEW_SURFACES` and add more only when they're needed.
    pub few_surfaces: bool,
}

pub struct MonitorInfo {
    pub name: String,
    pub width: u32,
    pub height: u32,
}

pub struct Monitor {
    pub adapter: IDXGIAdapter1,
    pub output: IDXGIOutput1,
}

/// The screens, and the factory that listed them: it knows when that list is
/// out of date.
pub fn monitors() -> Result<(IDXGIFactory1, Vec<Monitor>)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut out = Vec::new();
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                out.push(Monitor { adapter: adapter.clone(), output: output.cast()? });
                o += 1;
            }
            a += 1;
        }
        Ok((factory, out))
    }
}

/// Monitor list for the settings UI, in the same order `VideoConfig::monitor` indexes.
pub fn list_monitors() -> Vec<MonitorInfo> {
    let Ok((_, list)) = monitors() else { return Vec::new() };
    list.iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let desc = unsafe { m.output.GetDesc().ok()? };
            let r = desc.DesktopCoordinates;
            let primary = r.left == 0 && r.top == 0;
            Some(MonitorInfo {
                name: format!("Display {}{}", i + 1, if primary { " (primary)" } else { "" }),
                width: (r.right - r.left) as u32,
                height: (r.bottom - r.top) as u32,
            })
        })
        .collect()
}

/// Whether the graphics card behind some screen can encode HEVC. For the
/// window's settings.
#[cfg_attr(any(feature = "nostd", not(feature = "window")), allow(dead_code))]
pub fn hevc_supported() -> bool {
    let Ok((_, list)) = monitors() else { return false };
    list.iter().any(|m| {
        unsafe { m.adapter.GetDesc1() }.is_ok_and(|d| encoder::supported(d.AdapterLuid, Codec::Hevc))
    })
}

/// The size the screen's panel natively runs at, which is what a stretched
/// resolution fills. `gdi_name` is the output's device name (\\.\DISPLAY1).
fn panel_size(gdi_name: &[u16; 32]) -> Option<(u32, u32)> {
    unsafe {
        let (mut path_count, mut mode_count) = (0u32, 0u32);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count).ok().ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        )
        .ok()
        .ok()?;
        for path in &paths[..path_count as usize] {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 || source.viewGdiDeviceName != *gdi_name {
                continue;
            }
            let mut preferred = DISPLAYCONFIG_TARGET_PREFERRED_MODE {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
                    size: size_of::<DISPLAYCONFIG_TARGET_PREFERRED_MODE>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut preferred.header) != 0 || preferred.width == 0 || preferred.height == 0 {
                return None;
            }
            return Some((preferred.width, preferred.height));
        }
        None
    }
}

/// The resolution set in Windows' display settings. Fullscreen games change
/// the mode only temporarily, so this stays at the desktop resolution.
fn desktop_size(gdi_name: &[u16; 32]) -> Option<(u32, u32)> {
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR(gdi_name.as_ptr()), ENUM_REGISTRY_SETTINGS, &mut mode) };
    (ok.as_bool() && mode.dmPelsWidth > 0 && mode.dmPelsHeight > 0).then_some((mode.dmPelsWidth, mode.dmPelsHeight))
}

/// What the screen looks like to the player while a game runs at another
/// resolution, like 1280x960 "stretched" on a 1920x1080 monitor: the desktop's
/// height with the panel's shape. Recording at this size also keeps the
/// format, and so the replay buffer, unchanged when games switch modes.
/// None when it's no different from the captured size, or for rotated screens.
fn stretched_size(output: &IDXGIOutput1, src: (u32, u32)) -> Option<(u32, u32)> {
    let name = unsafe { output.GetDesc().ok()? }.DeviceName;
    let desktop = desktop_size(&name).unwrap_or(src);
    stretch(src, desktop, panel_size(&name).unwrap_or(desktop))
}

fn stretch(src: (u32, u32), (desk_w, desk_h): (u32, u32), (panel_w, panel_h): (u32, u32)) -> Option<(u32, u32)> {
    let landscape = |w: u32, h: u32| w >= h;
    if landscape(panel_w, panel_h) != landscape(desk_w, desk_h) || landscape(src.0, src.1) != landscape(desk_w, desk_h) {
        return None;
    }
    let size = ((desk_h as u64 * panel_w as u64 / panel_h as u64) as u32, desk_h);
    (size != src).then_some(size)
}

/// NV12 needs even dimensions, and encoders like multiples of 2 at minimum.
fn even(v: u32) -> u32 {
    v & !1
}

pub fn output_size(src_w: u32, src_h: u32, target_h: u32) -> (u32, u32) {
    if target_h == 0 || target_h >= src_h {
        return (even(src_w), even(src_h));
    }
    let w = (src_w as u64 * target_h as u64 / src_h as u64) as u32;
    (even(w), even(target_h))
}

struct Converter {
    video_device: ID3D11VideoDevice,
    enumerator: ID3D11VideoProcessorEnumerator,
    video_context: ID3D11VideoContext,
    processor: ID3D11VideoProcessor,
    input_views: Vec<ID3D11VideoProcessorInputView>,
    output_views: Vec<ID3D11VideoProcessorOutputView>,
}

impl Converter {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        inputs: &[&ID3D11Texture2D],
        (in_w, in_h): (u32, u32),
        (out_w, out_h): (u32, u32),
        fps: u32,
    ) -> Result<Self> {
        unsafe {
            let video_device: ID3D11VideoDevice = device.cast()?;
            let video_context: ID3D11VideoContext = context.cast()?;
            let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: in_w,
                InputHeight: in_h,
                OutputFrameRate: rate,
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumerator = video_device.CreateVideoProcessorEnumerator(&desc)?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;

            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                },
            };
            let mut input_views = Vec::new();
            for &t in inputs {
                let mut v = None;
                video_device.CreateVideoProcessorInputView(t, &enumerator, &in_desc, Some(&mut v))?;
                input_views.push(v.unwrap());
            }

            let src = RECT { left: 0, top: 0, right: in_w as i32, bottom: in_h as i32 };
            let dst = RECT { left: 0, top: 0, right: out_w as i32, bottom: out_h as i32 };
            video_context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src));
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst));
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst));
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            if let Ok(ctx1) = video_context.cast::<ID3D11VideoContext1>() {
                ctx1.VideoProcessorSetStreamColorSpace1(&processor, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
                ctx1.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            }

            Ok(Self { video_device, enumerator, video_context, processor, input_views, output_views: Vec::new() })
        }
    }

    /// One more surface `convert` can write to.
    fn add_output(&mut self, texture: &ID3D11Texture2D) -> Result<()> {
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut view = None;
        unsafe { self.video_device.CreateVideoProcessorOutputView(texture, &self.enumerator, &desc, Some(&mut view))? };
        self.output_views.push(view.unwrap());
        Ok(())
    }

    fn convert(&self, input: usize, output: usize) -> Result<()> {
        unsafe {
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(self.input_views[input].clone())),
                ..Default::default()
            };
            let r = self.video_context.VideoProcessorBlt(
                &self.processor,
                &self.output_views[output],
                0,
                core::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            r
        }
    }
}

fn texture(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut t = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut t))? };
    Ok(t.unwrap())
}

pub fn create_device(
    adapter: &IDXGIAdapter1,
    flags: D3D11_CREATE_DEVICE_FLAG,
) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            flags,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    Ok((device.unwrap(), context.unwrap()))
}

fn duplicate(output: &IDXGIOutput1, device: &ID3D11Device) -> Result<IDXGIOutputDuplication> {
    unsafe {
        // DuplicateOutput1 is the modern path (needs per-monitor DPI awareness);
        // fall back to the old one if it isn't available.
        if let Ok(o5) = output.cast::<IDXGIOutput5>() {
            if let Ok(d) = o5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) {
                return Ok(d);
            }
        }
        output.DuplicateOutput(device)
    }
}

/// The desktop duplication, and whether we hold one of its frames. Dropping it
/// releases the frame, so every way out of a session does.
pub struct Duplication {
    pub api: IDXGIOutputDuplication,
    pub held: bool,
}

impl Duplication {
    pub fn new(output: &IDXGIOutput1, device: &ID3D11Device) -> Result<Self> {
        Ok(Self { api: duplicate(output, device)?, held: false })
    }

    /// How many quarters the display is turned clockwise. Its pictures aren't.
    pub fn quarters(&self) -> u32 {
        match unsafe { self.api.GetDesc() }.Rotation {
            DXGI_MODE_ROTATION_ROTATE90 => 1,
            DXGI_MODE_ROTATION_ROTATE180 => 2,
            DXGI_MODE_ROTATION_ROTATE270 => 3,
            _ => 0,
        }
    }

    /// Release the frame if we hold one.
    pub fn release(&mut self) -> Result<()> {
        if !core::mem::take(&mut self.held) {
            return Ok(());
        }
        match unsafe { self.api.ReleaseFrame() } {
            // Already released.
            Err(e) if e.code() == DXGI_ERROR_INVALID_CALL => Ok(()),
            result => result,
        }
    }
}

impl Drop for Duplication {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// Release the held frame, if any. A screen that's switching mode can take the
/// duplication with it: then it's dropped and the reason returned.
fn release_frame(dupl: &mut Option<Duplication>) -> Result<Option<windows::core::Error>> {
    let Some(d) = dupl.as_mut() else { return Ok(None) };
    match d.release() {
        Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
            *dupl = None;
            Ok(Some(e))
        }
        result => result.map(|()| None),
    }
}

/// Processor time this process has used, 100ns units.
fn cpu_time() -> i64 {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
    let ticks = |t: FILETIME| (t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64;
    ticks(kernel) + ticks(user)
}

/// How often `capture_stats` logs a line.
const STATS_EVERY: i64 = 10 * SECOND;

/// Small pool of encoder input surfaces so the encoder can hold on to a few
/// frames while we keep converting new ones.
const POOL: usize = 8;
/// How many `few_surfaces` starts with. Encoders usually hold on to two or
/// three frames.
const FEW_SURFACES: usize = 4;

/// The encoder's input surfaces, used in turn.
struct Surfaces {
    textures: Vec<ID3D11Texture2D>,
    /// How many references each has while the encoder isn't using it.
    idle: Vec<u32>,
    next: usize,
    /// Only use ones the encoder is done with. With the whole pool it never
    /// gets anywhere near those still in use, so nobody has to look.
    careful: bool,
}

impl Surfaces {
    fn new(careful: bool, mut add: impl FnMut() -> Result<ID3D11Texture2D>) -> Result<Self> {
        let mut all = Self { textures: Vec::new(), idle: Vec::new(), next: 0, careful };
        for _ in 0..if careful { FEW_SURFACES } else { POOL } {
            all.push(add()?);
        }
        Ok(all)
    }

    fn push(&mut self, texture: ID3D11Texture2D) {
        self.idle.push(references(&texture));
        self.textures.push(texture);
    }

    /// The surface for the next picture. `add` makes one more.
    fn pick(&mut self, add: impl FnOnce() -> Result<ID3D11Texture2D>) -> Result<usize> {
        let n = self.textures.len();
        let mut i = self.next;
        if self.careful {
            match (0..n).map(|k| (self.next + k) % n).find(|&i| references(&self.textures[i]) <= self.idle[i]) {
                Some(free) => i = free,
                None if n < POOL => {
                    self.push(add()?);
                    log!("video: the encoder needs {} surfaces", n + 1);
                    i = n;
                }
                // As full as the whole pool: the oldest one, like always.
                None => {}
            }
        }
        self.next = (i + 1) % self.textures.len();
        Ok(i)
    }
}

/// How many references a COM object has right now. The encoder holds one to
/// every surface it still reads from.
fn references(object: &impl Interface) -> u32 {
    unsafe {
        let raw = object.as_raw();
        let vtable = *(raw as *const *const windows::core::IUnknown_Vtbl);
        ((*vtable).AddRef)(raw);
        ((*vtable).Release)(raw)
    }
}

/// Thread entry point. Restarts the session on errors until `stop` is set.
pub fn run(cfg: VideoConfig, ring: Arc<Mutex<Ring>>, tap: Tap, stop: Arc<AtomicBool>, status: Arc<Mutex<String>>) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        let _ = windows::Win32::System::Threading::SetThreadPriority(
            windows::Win32::System::Threading::GetCurrentThread(),
            if cfg.low_impact {
                windows::Win32::System::Threading::THREAD_PRIORITY_ABOVE_NORMAL
            } else {
                windows::Win32::System::Threading::THREAD_PRIORITY_HIGHEST
            },
        );
    }
    let mut last_error = None;
    while !stop.load(Ordering::Relaxed) {
        let began = clock::now();
        match session(&cfg, &ring, &tap, &stop, &status) {
            Ok(Session::Stopped) => break,
            // A game switched resolution: start over right away, so the
            // buffer barely misses a beat.
            Ok(Session::ModeChanged) => {
                log!("video: display mode changed, restarting");
                last_error = None;
            }
            Err(e) => {
                // Retries that fail the same way right away are only logged
                // once, not every 2 s all night on a locked PC.
                if last_error != Some(e.code()) || clock::now() - began > 10 * SECOND {
                    log!("video: session ended: {e}");
                    last_error = Some(e.code());
                }
                *status.lock() = format!("Video error: {}", e.message());
                // Back off a bit so a persistent failure doesn't spin.
                for _ in 0..20 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    crate::rt::thread::sleep_ms(100);
                }
            }
        }
    }
}

enum Session {
    Stopped,
    ModeChanged,
}

fn session(
    cfg: &VideoConfig,
    ring: &Mutex<Ring>,
    tap: &Tap,
    stop: &AtomicBool,
    status: &Mutex<String>,
) -> Result<Session> {
    let (factory, mut list) = monitors()?;
    if list.is_empty() {
        return Err(windows::core::Error::new(E_ACCESSDENIED, "no monitors found"));
    }
    let Monitor { adapter, output } = list.swap_remove(cfg.monitor.min(list.len() - 1));
    let adapter_luid: LUID = unsafe { adapter.GetDesc1()?.AdapterLuid };

    let (device, context) =
        create_device(&adapter, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)?;
    unsafe {
        // The encoder MFT uses this device from its own threads.
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        // GPU priority is a trade between starving capture (frame drops) and
        // stealing time from the game. Best effort.
        let _ = device.cast::<IDXGIDevice>()?.SetGPUThreadPriority(cfg.gpu_priority);
    }

    let mut dupl = Some(Duplication::new(&output, &device)?);
    let quarters = dupl.as_ref().unwrap().quarters();
    let display = unsafe { output.GetDesc()? }.DeviceName;
    let ddesc = unsafe { dupl.as_ref().unwrap().api.GetDesc() };
    let (src_w, src_h) = (ddesc.ModeDesc.Width, ddesc.ModeDesc.Height);
    let stretched = if cfg.keep_stretched { stretched_size(&output, (src_w, src_h)) } else { None };
    let (base_w, base_h) = stretched.unwrap_or((src_w, src_h));
    let (out_w, out_h) = output_size(base_w, base_h, cfg.height);
    if stretched.is_some() {
        log!("video: the screen runs at {src_w}x{src_h}, recording it stretched to {base_w}x{base_h}");
    }

    let frame = texture(
        &device,
        src_w,
        src_h,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
    )?;
    // The cursor is drawn onto a copy of the frame, never the frame itself:
    // otherwise a cursor moving over an unchanged screen would leave a trail.
    let mut cursor = None;
    let mut composed = None;
    if cfg.cursor {
        let copy = texture(
            &device,
            src_w,
            src_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
        )?;
        match CursorOverlay::new(&device, &copy) {
            Ok(c) => (cursor, composed) = (Some(c), Some(copy)),
            Err(e) => log!("video: can't draw the cursor: {e}"),
        }
    }
    let inputs: Vec<&ID3D11Texture2D> = [&frame].into_iter().chain(&composed).collect();
    let mut converter = Converter::new(&device, &context, &inputs, (src_w, src_h), (out_w, out_h), cfg.fps)?;
    let add_surface = |converter: &mut Converter| {
        let nv12 = |bind| texture(&device, out_w, out_h, DXGI_FORMAT_NV12, bind);
        let surface = nv12(D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER).or_else(|_| nv12(D3D11_BIND_RENDER_TARGET))?;
        converter.add_output(&surface)?;
        Ok(surface)
    };
    let mut surfaces = Surfaces::new(cfg.few_surfaces, || add_surface(&mut converter))?;

    let settings = EncoderSettings {
        codec: cfg.codec,
        width: out_w,
        height: out_h,
        fps: cfg.fps,
        bitrate: cfg.bitrate,
        steady: cfg.steady_bitrate,
    };
    let mut encoder = Encoder::new(&device, adapter_luid, &settings)?;

    ring.lock().set_format(VideoFormat {
        codec: encoder.codec,
        width: out_w,
        height: out_h,
        fps: cfg.fps,
        seq_header: encoder.sequence_header().unwrap_or_default(),
    });
    log!("video: capturing {src_w}x{src_h} -> {out_w}x{out_h} @ {} fps, up to {} kbps {}", cfg.fps, cfg.bitrate / 1000, encoder.codec.title());
    *status.lock() = format!("Recording {out_h}p{} with {}", cfg.fps, encoder.name);

    // Closed on every way out, so mode switches don't leak one each.
    let timer = unsafe {
        Owned::new(CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)?)
    };
    let interval = SECOND as f64 / cfg.fps as f64;
    // How often to look again while a frame waits for the encoder.
    let busy_poll = ((interval / 16.0) as i64).clamp(SECOND / 2000, SECOND / 1000);
    let start = clock::now();
    let mut tick: i64 = 0;
    // The surface holding the last converted picture.
    let mut last_surface = 0;
    let mut pacer = Pacer::new(cfg.low_impact);
    let mut have_frame = false;
    let mut dropped = 0u64;
    // A frame that was due while the encoder was busy, waiting to go in.
    let mut pending: Option<i64> = None;
    let mut last_dupl_attempt = 0i64;
    // Why the duplication went away, until that's been dealt with.
    let mut lost: Option<windows::core::Error> = None;
    let mut reattach = Reattach::default();
    let mut hold = HoldPolicy::new(interval as i64);
    let mut stats = cfg.capture_stats.then(Stats::default);
    let (mut stats_at, mut stats_cpu) = (start, if cfg.capture_stats { cpu_time() } else { 0 });

    let keyframes = Keyframes::new(start);

    let mut on_packet = |p: Packet| {
        if p.key {
            keyframes.came_out(p.pts);
        }
        ring.lock().push_video(p)
    };
    let mut on_seq = |s| ring.lock().update_seq_header(s);

    while !stop.load(Ordering::Relaxed) {
        if let Some(e) = lost.take() {
            // Fullscreen switch, UAC prompt, resolution change... keep
            // encoding the last frame and try to reattach.
            log!("video: duplication lost ({e}), reattaching");
            reattach = Reattach::default();
            if cursor.as_mut().is_some_and(|c| c.reset()) {
                pacer.change();
            }
        }
        if let Some(s) = stats.as_mut() {
            s.ticks += 1;
        }

        // 1. Grab the newest desktop image if there is one.
        // How long before the next tick to let go of the frame, if we keep it.
        let mut lead = None;
        if let Some(d) = dupl.as_mut() {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            // Never wait here: a waiting acquire holds the device lock and
            // starves the encoder.
            match unsafe { d.api.AcquireNextFrame(0, &mut info, &mut resource) } {
                Ok(()) => {
                    d.held = true;
                    let new_picture = info.LastPresentTime != 0;
                    if new_picture {
                        // The only use of the frame's contents, before any release.
                        if let Some(tex) = resource.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                            unsafe { context.CopyResource(&frame, &tex) };
                            have_frame = true;
                            pacer.change();
                        }
                    }
                    if let Some(c) = cursor.as_mut() {
                        match c.update(&device, &d.api, &info) {
                            Ok(true) => pacer.change(),
                            Ok(false) => {}
                            Err(e) => {
                                log!("video: cursor update failed: {e}");
                                // Part of the update may have gone through.
                                pacer.change();
                            }
                        }
                    }
                    if cfg.hold_frames {
                        lead = hold.tick(clock::now(), new_picture, info.AccumulatedFrames);
                    }
                    if let Some(s) = stats.as_mut() {
                        s.acquired(info.AccumulatedFrames);
                        s.held += lead.is_some() as u64;
                    }
                    if lead.is_none() {
                        lost = release_frame(&mut dupl)?;
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if cfg.hold_frames {
                        hold.tick(clock::now(), false, 0);
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST || e.code() == DXGI_ERROR_INVALID_CALL => {
                    lost = Some(e);
                    dupl = None;
                }
                Err(e) => return Err(e),
            }
        } else if clock::now() - last_dupl_attempt > SECOND / 4 {
            last_dupl_attempt = clock::now();
            match duplicate(&output, &device) {
                Ok(api) => {
                    let desc = unsafe { api.GetDesc() };
                    if (desc.ModeDesc.Width, desc.ModeDesc.Height) != (src_w, src_h) {
                        // Resolution changed: start over with a fresh pipeline.
                        return Ok(Session::ModeChanged);
                    }
                    dupl = Some(Duplication { api, held: false });
                    hold = HoldPolicy::new(interval as i64);
                }
                Err(e) => {
                    let outdated = !unsafe { factory.IsCurrent() }.as_bool();
                    if reattach.failed(clock::now(), outdated, e.code() == E_ACCESSDENIED) {
                        log!("video: can't get the screen back ({e}), starting over");
                        return Ok(Session::ModeChanged);
                    }
                }
            }
        }

        // Someone taking a screenshot can have a copy. While the duplication is
        // gone, the last picture may be an old one.
        tap.answer(&display, || {
            let current = have_frame && dupl.is_some();
            current.then(|| Copy::start(&device, &context, &frame, quarters).ok()).flatten()
        });

        // 2. Feed the encoder.
        let mut encode = |encoder: &mut Encoder, pacer: &mut Pacer, pts: i64| -> Result<()> {
            if pacer.needs_convert() {
                let input = match cursor.as_ref().filter(|c| c.visible()).zip(composed.as_ref()) {
                    Some((c, composed)) => {
                        unsafe { context.CopyResource(composed, &frame) };
                        c.draw(&context);
                        1
                    }
                    None => 0,
                };
                last_surface = surfaces.pick(|| add_surface(&mut converter))?;
                converter.convert(input, last_surface)?;
                pacer.converted();
            }
            if keyframes.overdue(pts) {
                encoder.request_keyframe();
            }
            encoder.submit(&surfaces.textures[last_surface], pts, interval as i64)
        };
        encoder.poll(&mut on_packet, &mut on_seq)?;
        let pts = start + (tick as f64 * interval) as i64;
        // A skipped tick leaves any waiting frame to go in when it can.
        let step = have_frame.then(|| pacer.step(pts));
        if let (Some(s), Some(step)) = (stats.as_mut(), step) {
            s.step(step);
        }
        if step.is_some_and(|step| step != Step::Skip) {
            if pending.take().is_some() {
                // The encoder never got to the last one.
                if let Some(s) = stats.as_mut() {
                    s.dropped += 1;
                }
                dropped += 1;
                if dropped.is_power_of_two() {
                    log!("video: encoder busy, dropped {dropped} frames so far");
                }
            }
            if encoder.wants_input() {
                encode(&mut encoder, &mut pacer, pts)?;
                if let Some(s) = stats.as_mut() {
                    s.submitted(clock::now() - pts);
                }
            } else {
                pending = Some(pts);
                if let Some(s) = stats.as_mut() {
                    s.waited += 1;
                }
            }
        }
        encoder.poll(&mut on_packet, &mut on_seq)?;

        // 3. Sleep until the next frame is due. If we fell behind (system hitch),
        // skip ahead instead of trying to catch up with a burst of frames.
        tick += 1;
        let now = clock::now();
        let behind = ((now - start) as f64 / interval) as i64;
        if behind > tick + 2 {
            tick = behind + 1;
        }
        let due = start + (tick as f64 * interval) as i64;
        let release_at = lead.map_or(due, |lead| due - lead);
        let woke = loop {
            // At high frame rates the encoder often asks for the next frame
            // just after it was due, so keep checking until the next one.
            if pending.is_some() {
                encoder.poll(&mut on_packet, &mut on_seq)?;
                if encoder.wants_input() {
                    let pts = pending.take().unwrap();
                    encode(&mut encoder, &mut pacer, pts)?;
                    if let Some(s) = stats.as_mut() {
                        s.submitted(clock::now() - pts);
                    }
                    encoder.poll(&mut on_packet, &mut on_seq)?;
                }
            }
            let now = clock::now();
            // A held frame goes back first, always before the next acquire:
            // `release_at` is never after `due`.
            if now >= release_at {
                if let Some(e) = release_frame(&mut dupl)? {
                    lost = Some(e);
                }
            }
            let wait = due - now;
            if wait <= 0 {
                break now;
            }
            let mut step = wait;
            if dupl.as_ref().is_some_and(|d| d.held) {
                step = step.min(release_at - now);
            }
            if pending.is_some() {
                step = step.min(busy_poll);
            }
            unsafe {
                // Negative = relative time in 100ns units.
                SetWaitableTimer(*timer, &-step, 0, None, None, false)?;
                WaitForSingleObject(*timer, INFINITE);
            }
        };
        if let Some(s) = stats.as_mut() {
            s.late += (woke - due > SECOND / 500) as u64;
            if woke - stats_at >= STATS_EVERY {
                let cpu = cpu_time();
                log!("video: {}", s.line(cpu - stats_cpu));
                *s = Stats::default();
                (stats_at, stats_cpu) = (woke, cpu);
            }
        }
    }
    log!("video: loop exited, releasing encoder");
    drop(encoder);
    log!("video: encoder released");
    Ok(Session::Stopped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretches_game_resolutions_to_the_screen() {
        let hd = (1920, 1080);
        // Nothing to do at the desktop resolution.
        assert_eq!(stretch(hd, hd, hd), None);
        // A game switched a 1080p screen to 4:3: record what the player sees.
        assert_eq!(stretch((1280, 960), hd, hd), Some(hd));
        // Same shape but smaller: still recorded at the desktop size, so the
        // replay buffer survives the switch.
        assert_eq!(stretch((1280, 720), hd, hd), Some(hd));
        // The desktop itself set to stretched 4:3 on a 16:9 panel.
        assert_eq!(stretch((1280, 960), (1280, 960), hd), Some((1706, 960)));
        // Rotated screens are left alone.
        assert_eq!(stretch((1080, 1920), (1080, 1920), hd), None);
    }
    /// Surfaces of some small size, on Windows' software renderer.
    fn surface() -> impl Fn() -> Result<ID3D11Texture2D> {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        let mut device = None;
        unsafe {
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let none = HMODULE::default();
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, none, flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None)
                .unwrap();
        }
        let device = device.unwrap();
        move || texture(&device, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET)
    }

    #[test]
    fn few_surfaces_grow_only_when_all_are_in_use() {
        let add = surface();
        let mut s = Surfaces::new(true, &add).unwrap();
        assert_eq!(s.textures.len(), FEW_SURFACES);
        // An encoder that holds on to the last three.
        let mut held = Vec::new();
        for _ in 0..20 {
            let i = s.pick(&add).unwrap();
            let picked = s.textures[i].clone();
            assert!(!held.contains(&picked), "still in use");
            held.push(picked);
            if held.len() > 3 {
                held.remove(0);
            }
        }
        assert_eq!(s.textures.len(), FEW_SURFACES);
        // One that lets go of nothing: up to the whole pool, then the oldest.
        for _ in 0..20 {
            let i = s.pick(&add).unwrap();
            held.push(s.textures[i].clone());
        }
        assert_eq!(s.textures.len(), POOL);
    }

    #[test]
    fn the_whole_pool_is_used_in_turn() {
        let add = surface();
        let mut s = Surfaces::new(false, &add).unwrap();
        let picked: Vec<usize> = (0..POOL + 2).map(|_| s.pick(&add).unwrap()).collect();
        assert_eq!(picked, (0..POOL).chain([0, 1]).collect::<Vec<_>>());
        assert_eq!(s.textures.len(), POOL);
    }
}
