//! One picture of a display, for screenshots. Windows lets a process duplicate
//! a display only once, so while the recorder is capturing it, the picture comes
//! from the capture thread: it has the newest one anyway. Other displays, or any
//! without a recorder running, are duplicated for just that one picture. And if
//! that doesn't work either, GDI copies the screen.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{BitBlt, CAPTUREBLT, GetDC, ReleaseDC, SRCCOPY};
use windows::core::{Interface, Result};

use crate::capture::{self, Duplication};
use crate::clock::{self, SECOND};
use crate::dib::Dib;
use crate::log;
use crate::picture::{Area, OPAQUE, Picture};
use crate::rt::{self, Mutex, thread};

/// What Windows calls a display, like \\.\DISPLAY1.
pub type DisplayName = [u16; 32];

/// The capture thread looks for a request once per frame, and at 10 fps, the
/// slowest there is, that's every 100 ms.
const ANSWERS_WITHIN: i64 = SECOND / 4;
/// A busy game can keep the graphics card from getting to it.
const COPIED_WITHIN: i64 = 2 * SECOND;

/// A picture that's being copied from the graphics card to memory.
pub struct Copy {
    context: ID3D11DeviceContext,
    texture: ID3D11Texture2D,
    /// How far it has to be turned to be upright.
    quarters: u32,
}

// Its device is multithread protected.
unsafe impl Send for Copy {}

impl Copy {
    /// Returns right away. `quarters` is how far the display is turned.
    pub fn start(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
        quarters: u32,
    ) -> Result<Self> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { frame.GetDesc(&mut desc) };
        let desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..desc
        };
        let mut texture = None;
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.unwrap();
            context.CopyResource(&texture, frame);
            context.Flush();
            Ok(Self { context: context.clone(), texture, quarters })
        }
    }

    pub fn finish(self) -> Result<Picture> {
        let began = clock::now();
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.texture.GetDesc(&mut desc);
            // Waiting inside of Map would lock the device for the recorder too.
            let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
            while let Err(e) = self.context.Map(&self.texture, 0, D3D11_MAP_READ, flags, Some(&mut mapped)) {
                if e.code() != DXGI_ERROR_WAS_STILL_DRAWING || clock::now() - began > COPIED_WITHIN {
                    return Err(e);
                }
                thread::sleep_ms(1);
            }
            let pitch = mapped.RowPitch as usize;
            let size = pitch * (desc.Height as usize - 1) + desc.Width as usize * 4;
            let bytes = core::slice::from_raw_parts(mapped.pData as *const u8, size);
            let picture = Picture::from_rows(desc.Width, desc.Height, pitch, bytes);
            self.context.Unmap(&self.texture, 0);
            Ok(picture.turned(self.quarters))
        }
    }
}

enum Request {
    Nothing,
    Wanted(DisplayName),
    /// None if the capture thread has no picture of that display.
    Answer(Option<Copy>),
}

/// How a screenshot gets at the capture thread's picture.
#[derive(Clone)]
pub struct Tap(Arc<Shared>);

struct Shared {
    /// So that the capture thread only has to look at this, 60 times a second.
    wanted: AtomicBool,
    request: Mutex<Request>,
    /// Held by whoever is asking.
    one_at_a_time: Mutex<()>,
}

impl Tap {
    pub fn new() -> Self {
        Self(Arc::new(Shared {
            wanted: AtomicBool::new(false),
            request: Mutex::new(Request::Nothing),
            one_at_a_time: Mutex::new(()),
        }))
    }

    /// For the capture thread, once per frame. `copy` is only called when
    /// there's a request for the display called `name`.
    pub fn answer(&self, name: &DisplayName, copy: impl FnOnce() -> Option<Copy>) {
        if !self.0.wanted.load(Ordering::Acquire) {
            return;
        }
        let mut request = self.0.request.lock();
        if let Request::Wanted(display) = &*request {
            let ours = display == name;
            *request = Request::Answer(if ours { copy() } else { None });
        }
        self.0.wanted.store(false, Ordering::Release);
    }

    fn ask(&self, name: &DisplayName) -> Option<Copy> {
        let _one = self.0.one_at_a_time.lock();
        *self.0.request.lock() = Request::Wanted(*name);
        self.0.wanted.store(true, Ordering::Release);
        let until = clock::now() + ANSWERS_WITHIN;
        loop {
            thread::sleep_ms(1);
            let mut request = self.0.request.lock();
            let late = clock::now() > until;
            if late || matches!(*request, Request::Answer(_)) {
                self.0.wanted.store(false, Ordering::Release);
                let answer = core::mem::replace(&mut *request, Request::Nothing);
                return if let Request::Answer(copy) = answer { copy } else { None };
            }
        }
    }
}

/// The display as it is now. `place` is where it is on the desktop, `tap` the
/// way to the capture thread if there is one.
pub fn take(name: &DisplayName, place: Area, tap: Option<&Tap>) -> Result<Picture> {
    if let Some(copy) = tap.and_then(|t| t.ask(name)) {
        match copy.finish() {
            Ok(picture) => return Ok(picture),
            Err(e) => log!("screenshot: the recorder's picture didn't arrive ({e})"),
        }
    }
    duplicate_once(name).or_else(|e| {
        log!("screenshot: can't duplicate the display ({e}), copying the screen instead");
        copy_screen(place)
    })
}

fn duplicate_once(name: &DisplayName) -> Result<Picture> {
    let (_, list) = capture::monitors()?;
    let is_it = |m: &capture::Monitor| unsafe { m.output.GetDesc() }.is_ok_and(|d| d.DeviceName == *name);
    let Some(monitor) = list.into_iter().find(is_it) else { return Err(rt::error("no such display")) };
    let (device, context) = capture::create_device(&monitor.adapter, D3D11_CREATE_DEVICE_BGRA_SUPPORT)?;
    unsafe {
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    }
    let mut dupl = Duplication::new(&monitor.output, &device)?;
    let quarters = dupl.quarters();
    let until = clock::now() + SECOND / 2;
    loop {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        match unsafe { dupl.api.AcquireNextFrame(100, &mut info, &mut resource) } {
            Ok(()) => {
                dupl.held = true;
                // The first ones can be about the pointer only.
                if info.LastPresentTime != 0
                    && let Some(frame) = resource.and_then(|r| r.cast::<ID3D11Texture2D>().ok())
                {
                    return Copy::start(&device, &context, &frame, quarters)?.finish();
                }
                dupl.release()?;
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
            Err(e) => return Err(e),
        }
        if clock::now() > until {
            return Err(rt::error("no picture came"));
        }
    }
}

fn copy_screen(place: Area) -> Result<Picture> {
    let mut dib = Dib::new(place.width(), place.height())?;
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err(E_ACCESSDENIED.into());
        }
        let copied =
            BitBlt(dib.dc, 0, 0, dib.width, dib.height, Some(screen), place.left, place.top, SRCCOPY | CAPTUREBLT);
        ReleaseDC(None, screen);
        copied?;
    }
    let pixels = dib.pixels().iter().map(|p| p | OPAQUE).collect();
    Ok(Picture { width: place.width() as u32, height: place.height() as u32, pixels })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: DisplayName = [1; 32];
    const TWO: DisplayName = [2; 32];

    #[test]
    fn the_capture_thread_is_only_asked_for_its_own_display() {
        let tap = Tap::new();
        tap.answer(&ONE, || panic!("nobody asked"));
        // Nobody answers.
        assert!(tap.ask(&ONE).is_none());
        tap.answer(&ONE, || panic!("too late"));
        let thread = std::thread::spawn({
            let tap = tap.clone();
            move || {
                let mut asked = 0;
                for _ in 0..200 {
                    tap.answer(&ONE, || {
                        asked += 1;
                        None
                    });
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                asked
            }
        });
        assert!(tap.ask(&TWO).is_none());
        assert!(tap.ask(&ONE).is_none());
        assert_eq!(thread.join().unwrap(), 1);
    }

    /// A picture that takes the whole way: graphics card, memory, turned upright.
    #[test]
    fn pictures_come_back_from_the_graphics_card() {
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Dxgi::Common::*;
        let (mut device, mut context, mut texture) = (None, None, None);
        let wanted = Picture { width: 5, height: 3, pixels: (0..15).map(|i| OPAQUE | i * 0x010203).collect() };
        unsafe {
            let (none, flags) = (HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT);
            D3D11CreateDevice(
                None, D3D_DRIVER_TYPE_WARP, none, flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context),
            )
            .unwrap();
            let device: &ID3D11Device = device.as_ref().unwrap();
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 5,
                Height: 3,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let data = D3D11_SUBRESOURCE_DATA { pSysMem: wanted.pixels.as_ptr() as _, SysMemPitch: 20, SysMemSlicePitch: 0 };
            device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)).unwrap();
        }
        let (device, context, texture) = (device.unwrap(), context.unwrap(), texture.unwrap());
        for quarters in 0..4 {
            let got = Copy::start(&device, &context, &texture, quarters).unwrap().finish().unwrap();
            assert_eq!(got, wanted.clone().turned(quarters));
        }
    }
}
