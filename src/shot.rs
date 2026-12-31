//! Screenshots: of the whole display, the window in front, or a part picked by
//! hand (pick.rs). What to take is noted at the key press; the rest happens on
//! a thread of its own, so neither the game nor the tray icon waits for it.

use crate::prelude::*;

use core::mem::ManuallyDrop;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{IPropertyBag2, PROPBAG2};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, STREAM_SEEK_END,
    STREAM_SEEK_SET,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_DIB;
use windows::Win32::System::Variant::{VARENUM, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_R4, VT_UI1};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, PWSTR, Result, w};

use crate::clock;
use crate::config::{Config, ShotFormat};
use crate::dib::Dib;
use crate::log;
use crate::pick::{self, Then};
use crate::picture::{Area, OPAQUE, Picture};
use crate::rt::{self, fs, path, thread};
use crate::select::{Kind, MIN};
use crate::still::{self, DisplayName, Tap};
use crate::util;

/// What the hotkeys ask for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    Screen,
    Window,
    /// Freeze the screen and let the user pick a part.
    Pick,
}

/// Everything about a screenshot that has to be known at the key press.
pub struct Shot {
    what: What,
    /// The app in front, and its window.
    front: usize,
    front_area: Option<Area>,
    app: String,
    time: String,
    display: DisplayName,
    /// Where the display is on the desktop.
    place: Area,
    pointer: Option<Pointer>,
    began: i64,
    adjust: bool,
    /// Whether it becomes a file, and whether it goes on the clipboard.
    then: Then,
    copy: bool,
    format: ShotFormat,
    folder: String,
    accent: u32,
}

/// A screenshot that was taken.
pub struct Saved {
    /// None if it was only copied.
    pub path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub copied: bool,
}

impl Shot {
    pub fn new(what: What, cfg: &Config) -> Self {
        let front = unsafe { GetForegroundWindow() };
        // With nothing but the desktop in front, or to pick something, the
        // display that counts is the one with the pointer.
        let by_pointer = what == What::Pick || front.is_invalid() || is_desktop(front);
        let (display, place) = display_of((!by_pointer).then_some(front));
        Self {
            what,
            front: front.0 as usize,
            front_area: window_area(front),
            app: util::app_name(front),
            time: util::timestamp(),
            display,
            place,
            pointer: if cfg.shot_cursor { Pointer::now() } else { None },
            began: clock::now(),
            adjust: cfg.shot_resize,
            then: if cfg.shot_save { Then::Save } else { Then::Copy },
            copy: cfg.shot_copy || !cfg.shot_save,
            format: cfg.shot_format,
            folder: cfg.shot_folder.clone(),
            accent: accent_color(&cfg.accent),
        }
    }

    /// Take it, and save or copy it. `delay` is for a menu that's still closing, in ms.
    /// `done` isn't called when nothing was picked.
    pub fn start(self, tap: Option<Tap>, delay: u32, done: impl FnOnce(core::result::Result<Saved, String>) + Send + 'static) {
        thread::spawn("screenshot", move || {
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            thread::sleep_ms(delay);
            let result = self.take(tap.as_ref()).map_err(|e| e.message());
            if let Err(e) = &result {
                log!("screenshot failed: {e}");
            }
            if com {
                unsafe { CoUninitialize() };
            }
            if let Some(result) = result.transpose() {
                done(result);
            }
        });
    }

    fn take(mut self, tap: Option<&Tap>) -> Result<Option<Saved>> {
        let windows = if self.what == What::Pick { windows_on(self.place) } else { Vec::new() };
        let mut picture = still::take(&self.display, self.place, tap)?;
        // The picture and the desktop can count differently, like when a game
        // has just changed the resolution.
        let (desktop, size) = ((self.place.width(), self.place.height()), picture.size());
        let place = self.place;
        let on_picture = |a: Area| a.moved(-place.left, -place.top).scaled(desktop, size);
        if let Some(p) = self.pointer.take() {
            let at = on_picture(Area::new(p.at.0, p.at.1, p.at.0, p.at.1));
            if let Err(e) = p.draw(&mut picture, (at.left, at.top)) {
                log!("screenshot: can't draw the pointer: {e}");
            }
        }
        log!("screenshot: got {}x{} after {} ms", picture.width, picture.height, (clock::now() - self.began) / 10_000);

        let mut then = self.then;
        let (area, kind) = match self.what {
            What::Screen => (picture.area(), Kind::Screen),
            What::Window => match self.front_area.map(on_picture).map(|a| a.and(picture.area())).filter(|a| !a.is_empty()) {
                Some(area) => (area, Kind::Window),
                None => (picture.area(), Kind::Screen),
            },
            What::Pick => {
                let areas: Vec<Area> = windows.iter().map(|w| on_picture(w.1).and(picture.area())).collect();
                let front = HWND(self.front as _);
                let copy = |area| picture.cut(area).is_some_and(|part| copy_or_log(&part, None));
                let auto_copy = self.copy.then_some(&copy as pick::CopyPart);
                let picked = pick::run(&picture, self.place, areas.clone(), self.adjust, self.accent, self.then, auto_copy, front);
                let Some((area, kind, what_then)) = picked else { return Ok(None) };
                then = what_then;
                // A window that wasn't in front has its own app.
                if let Some(i) = areas.iter().position(|a| kind == Kind::Window && *a == area) {
                    self.app = util::app_name(HWND(windows[i].0 as _));
                }
                (area, kind)
            }
        };
        if area != picture.area() {
            picture = picture.cut(area).ok_or_else(|| rt::error("there was nothing to see"))?;
        }
        if then == Then::Copy {
            to_clipboard(&picture, None)?;
            log!("screenshot: copied {}x{}", picture.width, picture.height);
            return Ok(Some(Saved { path: None, width: picture.width, height: picture.height, copied: true }));
        }
        thread::lower_priority();
        self.save(&picture, kind).map(Some)
    }

    fn save(&self, picture: &Picture, kind: Kind) -> Result<Saved> {
        let began = clock::now();
        let file = encode(picture, self.format)?;
        fs::create_dir_all(&self.folder)?;
        let path = unused_path(&self.folder, &format!("{} {}", self.app, self.time), kind, self.format.name(), fs::exists);
        // The window shows whatever is in the folder, so only when it's whole.
        fs::write_atomic(&path, &file)?;
        let png = (self.format == ShotFormat::Png).then_some(file.as_slice());
        let copied = self.copy && copy_or_log(picture, png);
        log!("saved {path} ({} bytes) in {} ms", file.len(), (clock::now() - began) / 10_000);
        Ok(Saved { path: Some(path), width: picture.width, height: picture.height, copied })
    }
}

/// "cs2 2026-12-30 21-14-03.png", with "(window)" or "(area)" at the end if it
/// isn't the whole screen: the window tells them apart by that.
fn unused_path(folder: &str, stem: &str, kind: Kind, extension: &str, exists: impl Fn(&str) -> bool) -> String {
    let word = match kind {
        Kind::Screen => "",
        Kind::Window => "window",
        Kind::Part => "area",
    };
    (1..)
        .map(|n| {
            let mark = match (word, n) {
                ("", 1) => String::new(),
                ("", _) => format!(" ({n})"),
                (_, 1) => format!(" ({word})"),
                _ => format!(" ({word} {n})"),
            };
            path::join(folder, &format!("{stem}{mark}.{extension}"))
        })
        .find(|p| !exists(p))
        .unwrap()
}

/// The window's colour, for the box while picking. The names are what its
/// `shade` (pirouette-ui's theme.rs) makes of the red, any other is "#rrggbb".
fn accent_color(name: &str) -> u32 {
    let own = || name.strip_prefix('#').filter(|h| h.len() == 6).and_then(|h| u32::from_str_radix(h, 16).ok());
    match name {
        "blue" => 0x4b99fe,
        "white" => 0xffffff,
        // The window offered these up to 0.0.20.
        "amber" => 0xf0a300,
        "green" => 0x4fc470,
        "purple" => 0xa773fe,
        "pink" => 0xf164af,
        "grey" => 0xc1c1c1,
        _ => own().unwrap_or(0xf14d58),
    }
}

fn from_rect(r: RECT) -> Area {
    Area::new(r.left, r.top, r.right, r.bottom)
}

/// The display a window is on, or the pointer without one, and its place on
/// the desktop.
fn display_of(window: Option<HWND>) -> (DisplayName, Area) {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe {
        let monitor = match window {
            Some(hwnd) => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            None => {
                let mut at = POINT::default();
                let _ = GetCursorPos(&mut at);
                MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST)
            }
        };
        let _ = GetMonitorInfoW(monitor, &mut info as *mut _ as *mut MONITORINFO);
    }
    (info.szDevice, from_rect(info.monitorInfo.rcMonitor))
}

/// Where a window is on the desktop, without the invisible border Windows adds
/// for grabbing it.
fn window_area(hwnd: HWND) -> Option<Area> {
    if hwnd.is_invalid() {
        return None;
    }
    let mut r = RECT::default();
    unsafe {
        let size = size_of::<RECT>() as u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as _, size).is_err() {
            GetWindowRect(hwnd, &mut r).ok()?;
        }
    }
    Some(from_rect(r)).filter(|a| !a.is_empty())
}

/// The wallpaper with its icons is a window too.
fn is_desktop(hwnd: HWND) -> bool {
    let mut name = [0u16; 16];
    let n = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
    let name = &name[..n.min(name.len())];
    ["Progman", "WorkerW"].iter().any(|d| d.encode_utf16().eq(name.iter().copied()))
}

/// The windows someone can see and click on this display, the front one first.
fn windows_on(place: Area) -> Vec<(usize, Area)> {
    unsafe extern "system" fn add(hwnd: HWND, list: LPARAM) -> BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<HWND>) };
        list.push(hwnd);
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(add), LPARAM(&mut all as *mut Vec<HWND> as isize));
    }
    let mut out = Vec::new();
    for hwnd in all {
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
        if !visible || is_cloaked(hwnd) || is_desktop(hwnd) {
            continue;
        }
        // Clicks go through these: overlays over the whole screen.
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        if style & WS_EX_TRANSPARENT.0 != 0 {
            continue;
        }
        let Some(area) = window_area(hwnd).map(|a| a.and(place)) else { continue };
        if area.width() < MIN || area.height() < MIN {
            continue;
        }
        // One that fills the screen, like a game, hides those behind it. It's
        // the same as "Full screen", so there's nothing to click.
        if area == place {
            break;
        }
        out.push((hwnd.0 as usize, area));
    }
    out
}

/// Windows that are "visible" but not shown, like an app on another desktop.
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let size = size_of::<u32>() as u32;
    let asked = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as _, size) };
    asked.is_ok() && cloaked != 0
}

/// The mouse pointer, which isn't part of the display's picture.
struct Pointer {
    icon: HICON,
    /// Its top left corner on the desktop.
    at: (i32, i32),
    size: (i32, i32),
}

unsafe impl Send for Pointer {}

impl Pointer {
    /// None while it's hidden, as in most games.
    fn now() -> Option<Self> {
        unsafe {
            let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
            GetCursorInfo(&mut info).ok()?;
            if info.flags != CURSOR_SHOWING {
                return None;
            }
            // The one it's from may change or be gone by the time it's drawn.
            let icon = CopyIcon(HICON(info.hCursor.0)).ok()?;
            let mut shape = ICONINFO::default();
            if GetIconInfo(icon, &mut shape).is_err() {
                let _ = DestroyIcon(icon);
                return None;
            }
            let plain = shape.hbmColor.is_invalid();
            let mut bitmap = BITMAP::default();
            let picture = if plain { shape.hbmMask } else { shape.hbmColor };
            GetObjectW(picture.into(), size_of::<BITMAP>() as i32, Some(&mut bitmap as *mut BITMAP as _));
            let _ = DeleteObject(shape.hbmMask.into());
            let _ = DeleteObject(shape.hbmColor.into());
            // One without colours has its two masks on top of each other.
            let size = (bitmap.bmWidth, if plain { bitmap.bmHeight / 2 } else { bitmap.bmHeight });
            let at = (info.ptScreenPos.x - shape.xHotspot as i32, info.ptScreenPos.y - shape.yHotspot as i32);
            Some(Self { icon, at, size })
        }
    }

    fn draw(&self, picture: &mut Picture, (x, y): (i32, i32)) -> Result<()> {
        let area = Area::new(x, y, x + self.size.0, y + self.size.1);
        let shown = area.and(picture.area());
        if shown.is_empty() {
            return Ok(());
        }
        // Drawn over what's under it: some pointers invert that.
        let mut dib = Dib::new(area.width(), area.height())?;
        let (wide, stride) = (picture.width as usize, area.width() as usize);
        let both = |dy: i32| {
            let there = dy as usize * wide + shown.left as usize;
            let here = (dy - y) as usize * stride + (shown.left - x) as usize;
            let n = shown.width() as usize;
            (there..there + n, here..here + n)
        };
        for row in shown.top..shown.bottom {
            let (there, here) = both(row);
            dib.pixels()[here].copy_from_slice(&picture.pixels[there]);
        }
        unsafe { DrawIconEx(dib.dc, 0, 0, self.icon, 0, 0, 0, None, DI_NORMAL)? };
        for row in shown.top..shown.bottom {
            let (there, here) = both(row);
            for (to, from) in picture.pixels[there].iter_mut().zip(&dib.pixels()[here]) {
                *to = from | OPAQUE;
            }
        }
        Ok(())
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.icon);
        }
    }
}

/// The contents of a PNG or JPG file, written by Windows.
fn encode(picture: &Picture, format: ShotFormat) -> Result<Vec<u8>> {
    let container = match format {
        ShotFormat::Png => &GUID_ContainerFormatPng,
        ShotFormat::Jpg => &GUID_ContainerFormatJpeg,
    };
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = SHCreateMemStream(None).ok_or_else(|| rt::error("out of memory"))?;
        let encoder = factory.CreateEncoder(container, core::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let (mut frame, mut options) = (None, None);
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.unwrap();
        if format == ShotFormat::Jpg
            && let Some(options) = &options
        {
            // Text in a screenshot suffers from the usual settings.
            set_option(options, w!("ImageQuality"), VT_R4, VARIANT_0_0_0 { fltVal: 0.93 })?;
            let full = VARIANT_0_0_0 { bVal: WICJpegYCrCbSubsampling444.0 as u8 };
            set_option(options, w!("JpegYCrCbSubsampling"), VT_UI1, full)?;
        }
        frame.Initialize(options.as_ref())?;
        frame.SetSize(picture.width, picture.height)?;
        // The encoder writes back what it takes instead, but both take this.
        let mut pixels = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut pixels)?;
        if pixels != GUID_WICPixelFormat24bppBGR {
            return Err(rt::error("Windows can't write this picture"));
        }
        frame.WritePixels(picture.height, picture.width * 3, &picture.bgr())?;
        frame.Commit()?;
        encoder.Commit()?;

        let mut size = 0u64;
        stream.Seek(0, STREAM_SEEK_END, Some(&mut size))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut file = vec![0u8; size as usize];
        let mut read = 0u32;
        stream.Read(file.as_mut_ptr() as _, file.len() as u32, Some(&mut read)).ok()?;
        file.truncate(read as usize);
        Ok(file)
    }
}

fn set_option(options: &IPropertyBag2, name: PCWSTR, vt: VARENUM, value: VARIANT_0_0_0) -> Result<()> {
    let which = PROPBAG2 { pstrName: PWSTR(name.0 as *mut u16), ..Default::default() };
    let value = VARIANT_0_0 { vt, Anonymous: value, ..Default::default() };
    let value = VARIANT { Anonymous: VARIANT_0 { Anonymous: ManuallyDrop::new(value) } };
    unsafe { options.Write(1, &which, &value) }
}

/// For the window: put a saved picture on the clipboard. `pixels` are BGRA,
/// `png` is the file if it's one.
#[cfg(all(feature = "window", not(feature = "nostd")))]
pub fn copy(width: u32, height: u32, pixels: &[u8], png: Option<&[u8]>) -> core::result::Result<(), String> {
    let picture = Picture::from_rows(width, height, width as usize * 4, pixels);
    to_clipboard(&picture, png).map_err(|e| e.message())
}

fn copy_or_log(picture: &Picture, png: Option<&[u8]>) -> bool {
    let copied = to_clipboard(picture, png);
    if let Err(e) = &copied {
        log!("screenshot: can't copy it: {e}");
    }
    copied.is_ok()
}

/// Put the picture on the clipboard, in the way every program understands, and
/// as a PNG if there is one.
fn to_clipboard(picture: &Picture, png: Option<&[u8]>) -> Result<()> {
    unsafe {
        // The clipboard wants a window that owns what's on it.
        let owner =
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)?;
        let result = fill_clipboard(owner, picture, png);
        let _ = DestroyWindow(owner);
        result
    }
}

unsafe fn fill_clipboard(owner: HWND, picture: &Picture, png: Option<&[u8]>) -> Result<()> {
    unsafe {
        // Another program may be looking at it right now.
        let mut tries = 0;
        while let Err(e) = OpenClipboard(Some(owner)) {
            tries += 1;
            if tries == 20 {
                return Err(e);
            }
            thread::sleep_ms(25);
        }
        let put = |format: u32, bytes: &[u8]| -> Result<()> {
            let memory: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
            let to = GlobalLock(memory) as *mut u8;
            if to.is_null() {
                let _ = GlobalFree(Some(memory));
                return Err(windows::core::Error::from_thread());
            }
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
            let _ = GlobalUnlock(memory);
            // From here on it's Windows' to free.
            SetClipboardData(format, Some(HANDLE(memory.0))).map(|_| ()).inspect_err(|_| {
                let _ = GlobalFree(Some(memory));
            })
        };
        let result = EmptyClipboard().and_then(|()| {
            if let Some(png) = png {
                put(RegisterClipboardFormatW(w!("PNG")), png)?;
            }
            put(CF_DIB.0 as u32, &picture.dib())
        });
        let _ = CloseClipboard();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A few colours in a pattern no codec is tuned for.
    fn sample(width: u32, height: u32) -> Picture {
        let pixels = (0..width * height).map(|i| OPAQUE | i.wrapping_mul(0x01_0203) & 0xffffff).collect();
        Picture { width, height, pixels }
    }

    fn decode_png(file: &[u8]) -> Picture {
        let mut reader = png::Decoder::new(std::io::Cursor::new(file)).read_info().unwrap();
        let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!((info.color_type, info.bit_depth), (png::ColorType::Rgb, png::BitDepth::Eight));
        let pixels = bytes.chunks_exact(3).map(|p| OPAQUE | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32);
        Picture { width: info.width, height: info.height, pixels: pixels.collect() }
    }

    #[test]
    fn a_png_keeps_every_pixel() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        for (w, h) in [(1, 1), (37, 23), (640, 401)] {
            let p = sample(w, h);
            assert!(decode_png(&encode(&p, ShotFormat::Png).unwrap()) == p, "{w}x{h}");
        }
    }

    #[test]
    fn jpgs_are_jpgs() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let file = encode(&sample(640, 401), ShotFormat::Jpg).unwrap();
        assert_eq!(file[..3], [0xff, 0xd8, 0xff]);
        // Colours aren't thinned out: the first component's sampling is 1x1.
        let frame = file.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        assert_eq!(file[frame + 11], 0x11);
    }

    #[test]
    fn the_box_has_the_windows_colour() {
        assert_eq!(["red", "blue", "white", "green", "#ff8800", "#nope"].map(accent_color), [0xf14d58, 0x4b99fe, 0xffffff, 0x4fc470, 0xff8800, 0xf14d58]);
    }

    #[test]
    fn names_say_what_it_is() {
        let taken = [r"C:\p\cs2 1.png", r"C:\p\cs2 1 (2).png", r"C:\p\cs2 1 (window).png"];
        let name = |kind, extension| unused_path(r"C:\p", "cs2 1", kind, extension, |p| taken.contains(&p));
        assert_eq!(name(Kind::Screen, "png"), r"C:\p\cs2 1 (3).png");
        assert_eq!(name(Kind::Screen, "jpg"), r"C:\p\cs2 1.jpg");
        assert_eq!(name(Kind::Window, "png"), r"C:\p\cs2 1 (window 2).png");
        assert_eq!(name(Kind::Part, "png"), r"C:\p\cs2 1 (area).png");
    }

    #[test]
    fn it_can_be_pasted() {
        use windows::Win32::System::DataExchange::GetClipboardData;
        use windows::Win32::System::Memory::GlobalSize;
        let _one = pick::tests::DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
        let picture = sample(31, 17);
        if let Err(e) = to_clipboard(&picture, Some(b"a png")) {
            let _ = writeln!(std::io::stderr(), "SKIPPED: no clipboard here: {e}");
            return;
        }
        let read = |format: u32| unsafe {
            let memory = HGLOBAL(GetClipboardData(format).unwrap().0);
            let bytes = std::slice::from_raw_parts(GlobalLock(memory) as *const u8, GlobalSize(memory)).to_vec();
            let _ = GlobalUnlock(memory);
            bytes
        };
        unsafe { OpenClipboard(None).unwrap() };
        let (dib, png) = (read(CF_DIB.0 as u32), read(unsafe { RegisterClipboardFormatW(w!("PNG")) }));
        unsafe { CloseClipboard().unwrap() };
        assert!(dib.starts_with(&picture.dib()));
        assert!(png.starts_with(b"a png"));
    }

    /// The real thing, as far as a PC without anyone in front of it goes.
    #[test]
    fn takes_a_screenshot_of_this_pc() {
        let _one = pick::tests::DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
        let folder = std::env::temp_dir().join(format!("pirouette-shots-{}", std::process::id()));
        let cfg = Config { shot_folder: folder.to_str().unwrap().into(), shot_cursor: true, ..Default::default() };
        for what in [What::Screen, What::Window] {
            let shot = Shot::new(what, &cfg);
            let place = shot.place;
            let (tell, told) = std::sync::mpsc::channel();
            shot.start(None, 0, move |r| tell.send(r).unwrap());
            let result = told.recv_timeout(std::time::Duration::from_secs(30)).expect("nothing came back");
            let line = match result {
                Err(e) => format!("SKIPPED: no screenshots here: {e}"),
                Ok(saved) => {
                    let picture = decode_png(&std::fs::read(saved.path.as_ref().unwrap()).unwrap());
                    assert_eq!((picture.width, picture.height), (saved.width, saved.height));
                    if what == What::Screen {
                        assert_eq!(picture.size(), (place.width(), place.height()));
                    }
                    let mut colors = picture.pixels.clone();
                    colors.sort_unstable();
                    colors.dedup();
                    let name = path::file_name(saved.path.as_ref().unwrap());
                    format!("{name}: {}x{}, {} colours, copied: {}", saved.width, saved.height, colors.len(), saved.copied)
                }
            };
            let _ = writeln!(std::io::stderr(), "screenshot test: {what:?}: {line}");
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
