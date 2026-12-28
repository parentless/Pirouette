//! Decoded pictures on the graphics card: it cuts off the decoder's padding and
//! makes them the size they're needed in. While a clip is compressed they stay
//! there for the encoder; for the editor they come back finished.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use super::ctx;
use super::reader::{self, VideoInfo};
use crate::Bgra;
use crate::pure::Yuv;

/// Pictures that may be on their way through the encoder at once. More than
/// one holds on to, and few enough for the card's memory (1440p: 180 MB).
const MOST_PICTURES: u32 = 32;

/// A graphics card, in the form Media Foundation shares it around.
pub struct Gpu {
    device: ID3D11Device,
    pub manager: IMFDXGIDeviceManager,
}

impl Gpu {
    pub fn open(kind: D3D_DRIVER_TYPE) -> Result<Self, String> {
        unsafe {
            let mut device = None;
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .map_err(ctx("D3D11CreateDevice(VIDEO_SUPPORT)"))?;
            let device = device.ok_or("D3D11CreateDevice returned no device")?;
            // The decoder and the encoder use it from threads of their own.
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            let (mut token, mut manager) = (0u32, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(ctx("MFCreateDXGIDeviceManager"))?;
            let manager = manager.ok_or("MFCreateDXGIDeviceManager returned nothing")?;
            manager.ResetDevice(&device, token).map_err(ctx("IMFDXGIDeviceManager::ResetDevice"))?;
            Ok(Self { device, manager })
        }
    }
}

type Colours = D3D11_VIDEO_PROCESSOR_COLOR_SPACE;

/// Turns a decoder's pictures into ones of another size, and maybe kind.
struct Scaler {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    /// For frames that were decoded into normal memory after all.
    upload: Option<(ID3D11Texture2D, (u32, u32))>,
    /// How many of those there were.
    uploaded: u64,
}

impl Scaler {
    fn new(gpu: &Gpu, source: &VideoInfo, (width, height): (u32, u32), from: Colours, to: Colours) -> Result<Self, String> {
        let device = gpu.device.clone();
        unsafe {
            let context = device.GetImmediateContext().map_err(ctx("ID3D11Device::GetImmediateContext"))?;
            let video_device: ID3D11VideoDevice = device.cast().map_err(ctx("ID3D11VideoDevice"))?;
            let video_context: ID3D11VideoContext = context.cast().map_err(ctx("ID3D11VideoContext"))?;
            let rate = DXGI_RATIONAL { Numerator: source.fps_num, Denominator: source.fps_den };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: source.width,
                InputHeight: source.height,
                OutputFrameRate: rate,
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
            };
            let enumerator = video_device.CreateVideoProcessorEnumerator(&desc).map_err(ctx("CreateVideoProcessorEnumerator"))?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0).map_err(ctx("CreateVideoProcessor"))?;

            let all = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
            video_context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&all));
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&all));
            // No "enhancements" from the driver.
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &from);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &to);
            Ok(Self { device, context, video_device, video_context, enumerator, processor, upload: None, uploaded: 0 })
        }
    }

    /// Fill slice `to_slice` of `to` with the `visible` part of a decoded frame.
    fn scale(
        &mut self,
        sample: &IMFSample,
        info: &VideoInfo,
        visible: (u32, u32),
        to: &ID3D11Texture2D,
        to_slice: u32,
    ) -> Result<(), String> {
        unsafe {
            let (from, from_slice) = match texture_of(sample) {
                Some(t) => t,
                None => (self.uploaded(sample, info)?, 0),
            };

            let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: from_slice },
                },
            };
            let mut input = None;
            self.video_device
                .CreateVideoProcessorInputView(&from, &self.enumerator, &desc, Some(&mut input))
                .map_err(ctx("CreateVideoProcessorInputView"))?;
            let desc = if to_slice == 0 {
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
                }
            } else {
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2DARRAY,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2DArray: D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: to_slice, ArraySize: 1 },
                    },
                }
            };
            let mut output = None;
            self.video_device
                .CreateVideoProcessorOutputView(to, &self.enumerator, &desc, Some(&mut output))
                .map_err(ctx("CreateVideoProcessorOutputView"))?;
            let output = output.ok_or("CreateVideoProcessorOutputView returned nothing")?;

            let part = RECT { left: 0, top: 0, right: visible.0 as i32, bottom: visible.1 as i32 };
            self.video_context.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&part));
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input),
                ..Default::default()
            };
            let done = self.video_context.VideoProcessorBlt(&self.processor, &output, 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            done.map_err(ctx("VideoProcessorBlt"))
        }
    }

    /// A frame the card couldn't decode itself, brought over to it.
    fn uploaded(&mut self, sample: &IMFSample, info: &VideoInfo) -> Result<ID3D11Texture2D, String> {
        // The colours sit in 2x2 blocks, so the sides have to be even.
        let size = (info.width, info.height);
        if size.0 % 2 != 0 || size.1 % 2 != 0 {
            return Err(format!("can't put a {}x{} frame on the graphics card", size.0, size.1));
        }
        let texture = match &self.upload {
            Some((t, s)) if *s == size => t.clone(),
            _ => {
                let t = texture(&self.device, size, DXGI_FORMAT_NV12, false)?;
                self.upload = Some((t.clone(), size));
                t
            }
        };
        reader::with_nv12(sample, info, |src, layout| {
            // Both planes in one go: the card expects the colours right after
            // as many rows as the texture has, which is where they are.
            if layout.rows != size.1 as usize || layout.pitch < size.0 as usize || src.len() < layout.pitch * layout.rows * 3 / 2 {
                return Err(format!("frame buffer too small: {} bytes for {}x{}", src.len(), size.0, size.1));
            }
            unsafe { self.context.UpdateSubresource(&texture, 0, None, src.as_ptr().cast(), layout.pitch as u32, 0) };
            Ok(())
        })?;
        self.uploaded += 1;
        Ok(texture)
    }
}

/// A picture on the card to draw into, or one to read back from it.
fn texture(device: &ID3D11Device, (width, height): (u32, u32), format: DXGI_FORMAT, read: bool) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: if read { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
        BindFlags: if read { 0 } else { D3D11_BIND_RENDER_TARGET.0 as u32 },
        CPUAccessFlags: if read { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
        ..Default::default()
    };
    let mut t = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut t)) }.map_err(ctx("CreateTexture2D"))?;
    t.ok_or("CreateTexture2D returned nothing".into())
}

/// Makes the encoder's pictures out of the decoder's.
pub struct Fitter {
    scaler: Scaler,
    pool: IMFVideoSampleAllocatorEx,
}

impl Fitter {
    /// `picture` describes what comes out: NV12 of this size.
    pub fn new(gpu: &Gpu, source: &VideoInfo, picture: &IMFMediaType, size: (u32, u32)) -> Result<Self, String> {
        // The same colours on both sides, so that they're left alone.
        let colours = colour_space(picture);
        Ok(Self { scaler: Scaler::new(gpu, source, size, colours, colours)?, pool: pool(gpu, picture)? })
    }

    /// Frames so far that were decoded into normal memory after all.
    pub fn uploaded(&self) -> u64 {
        self.scaler.uploaded
    }

    /// The `visible` part of a decoded frame as a picture for the encoder.
    /// None while all of them are in use.
    pub fn fit(&mut self, sample: &IMFSample, info: &VideoInfo, visible: (u32, u32)) -> Result<Option<IMFSample>, String> {
        unsafe {
            let new = match self.pool.AllocateSample() {
                Ok(s) => s,
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => return Ok(None),
                Err(e) => return Err(super::hr("IMFVideoSampleAllocator::AllocateSample", e)),
            };
            let (to, slice) = texture_of(&new).ok_or("a new picture isn't on the graphics card")?;
            self.scaler.scale(sample, info, visible, &to, slice)?;
            // Encoders that look at the length find 0 on a new picture.
            let buffer = new.GetBufferByIndex(0).map_err(ctx("IMFSample::GetBufferByIndex"))?;
            if let Ok(length) = buffer.cast::<IMF2DBuffer>().and_then(|b| b.GetContiguousLength()) {
                buffer.SetCurrentLength(length).map_err(ctx("IMFMediaBuffer::SetCurrentLength(picture)"))?;
            }
            Ok(Some(new))
        }
    }
}

/// Makes pictures for the window out of the decoder's.
pub struct Viewer {
    scaler: Scaler,
    size: (u32, u32),
    /// Where the card draws the picture, and where it can be read.
    drawn: ID3D11Texture2D,
    readable: ID3D11Texture2D,
}

impl Viewer {
    pub fn new(gpu: &Gpu, source: &VideoInfo, yuv: Yuv, size: (u32, u32)) -> Result<Self, String> {
        // Bits as in `colour_space`. Screens want RGB in full range.
        let from = Colours { _bitfield: (!yuv.bt601 as u32) << 2 | (1 + yuv.full_range as u32) << 4 };
        let to = Colours { _bitfield: 1 << 2 | 2 << 4 };
        Ok(Self {
            scaler: Scaler::new(gpu, source, size, from, to)?,
            size,
            drawn: texture(&gpu.device, size, DXGI_FORMAT_B8G8R8A8_UNORM, false)?,
            readable: texture(&gpu.device, size, DXGI_FORMAT_B8G8R8A8_UNORM, true)?,
        })
    }

    pub fn view(&mut self, sample: &IMFSample, info: &VideoInfo, visible: (u32, u32)) -> Result<Bgra, String> {
        self.scaler.scale(sample, info, visible, &self.drawn, 0)?;
        let (width, height) = self.size;
        let row = width as usize * 4;
        let mut pixels = vec![0u8; row * height as usize];
        let context = &self.scaler.context;
        unsafe {
            context.CopyResource(&self.readable, &self.drawn);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&self.readable, 0, D3D11_MAP_READ, 0, Some(&mut map)).map_err(ctx("ID3D11DeviceContext::Map"))?;
            let pitch = map.RowPitch as usize;
            if map.pData.is_null() || pitch < row {
                context.Unmap(&self.readable, 0);
                return Err(format!("the graphics card gave rows of {pitch} bytes for {width} pixels"));
            }
            let source = std::slice::from_raw_parts(map.pData as *const u8, pitch * (height as usize - 1) + row);
            for (to, from) in pixels.chunks_exact_mut(row).zip(source.chunks(pitch)) {
                for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
                    // Opaque, whatever the driver put there.
                    *to = (u32::from_le_bytes(*from) | 0xff00_0000).to_le_bytes();
                }
            }
            context.Unmap(&self.readable, 0);
        }
        Ok(Bgra { width, height, pixels })
    }
}

/// Pictures that go back for the next frame once the encoder lets go of them.
fn pool(gpu: &Gpu, picture: &IMFMediaType) -> Result<IMFVideoSampleAllocatorEx, String> {
    let open = |bind: D3D11_BIND_FLAG| unsafe {
        let mut raw = std::ptr::null_mut();
        MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut raw).map_err(ctx("MFCreateVideoSampleAllocatorEx"))?;
        if raw.is_null() {
            return Err("MFCreateVideoSampleAllocatorEx returned nothing".to_string());
        }
        let pool = IMFVideoSampleAllocatorEx::from_raw(raw);
        pool.SetDirectXManager(&gpu.manager).map_err(ctx("IMFVideoSampleAllocator::SetDirectXManager"))?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2).map_err(ctx("MFCreateAttributes"))?;
        let attrs = attrs.ok_or("MFCreateAttributes returned nothing")?;
        attrs.SetUINT32(&MF_SA_D3D11_BINDFLAGS, bind.0 as u32).map_err(ctx("set BINDFLAGS"))?;
        attrs.SetUINT32(&MF_SA_BUFFERS_PER_SAMPLE, 1).map_err(ctx("set BUFFERS_PER_SAMPLE"))?;
        pool.InitializeSampleAllocatorEx(4, MOST_PICTURES, &attrs, picture).map_err(ctx("InitializeSampleAllocatorEx"))?;
        Ok(pool)
    };
    open(D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER).or_else(|_| open(D3D11_BIND_RENDER_TARGET))
}

/// Where a sample's picture is on the graphics card, if it's there.
fn texture_of(sample: &IMFSample) -> Option<(ID3D11Texture2D, u32)> {
    unsafe {
        if sample.GetBufferCount().ok()? != 1 {
            return None;
        }
        let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0).ok()?.cast().ok()?;
        let mut raw = std::ptr::null_mut();
        buffer.GetResource(&ID3D11Texture2D::IID, &mut raw).ok()?;
        if raw.is_null() {
            return None;
        }
        Some((ID3D11Texture2D::from_raw(raw), buffer.GetSubresourceIndex().ok()?))
    }
}

fn colour_space(picture: &IMFMediaType) -> Colours {
    let value = |key| unsafe { picture.GetUINT32(key) }.unwrap_or(0) as i32;
    let bt709 = value(&MF_MT_YUV_MATRIX) != MFVideoTransferMatrix_BT601.0;
    let full = value(&MF_MT_VIDEO_NOMINAL_RANGE) == MFNominalRange_0_255.0;
    // Bits: usage, RGB range, matrix, xvYCC, then two for the range.
    Colours { _bitfield: (bt709 as u32) << 2 | (1 + full as u32) << 4 }
}

#[cfg(test)]
mod tests {
    use super::super::{MfGuard, ensure_com, pack};
    use super::*;
    use crate::pure::{self, Nv12Layout};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    /// A frame as a decoder leaves it in normal memory: four flat quarters,
    /// then padding rows of a colour that must never show.
    fn frame(w: usize, rows: usize, h: usize) -> Vec<u8> {
        let mut out = vec![0; w * rows * 3 / 2];
        for y in 0..rows {
            for x in 0..w {
                out[y * w + x] = if y >= h { 255 } else { [60, 110, 160, 210][x * 2 / w + y * 2 / h * 2] };
            }
        }
        for y in 0..rows / 2 {
            for x in 0..w / 2 {
                let quarter = if y >= h / 2 { [255, 0] } else { [[90, 200], [200, 90], [110, 150], [128, 128]][x * 4 / w + y * 4 / h * 2] };
                out[w * rows + y * w + x * 2..][..2].copy_from_slice(&quarter);
            }
        }
        out
    }

    fn sample_of(bytes: &[u8]) -> IMFSample {
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32).unwrap();
            let mut p = std::ptr::null_mut();
            buffer.Lock(&mut p, None, None).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength(bytes.len() as u32).unwrap();
            let s = MFCreateSample().unwrap();
            s.AddBuffer(&buffer).unwrap();
            s
        }
    }

    /// The same for the editor's pictures.
    #[test]
    fn views_have_the_colours_of_the_ones_made_in_memory() {
        ensure_com();
        let _mf = MfGuard::acquire().unwrap();
        let gpu = match Gpu::open(D3D_DRIVER_TYPE_WARP) {
            Ok(g) => g,
            Err(e) => return eprintln!("SKIPPED, no software graphics here: {e}"),
        };
        let (w, rows, h) = (640u32, 368u32, 360u32);
        let source = frame(w as usize, rows as usize, h as usize);
        let sample = sample_of(&source);
        let info = VideoInfo { width: w, height: rows, stride: Some(w as i32), fps_num: 60, fps_den: 1 };
        let layout = Nv12Layout { pitch: w as usize, rows: rows as usize };
        for (bt601, full_range) in [(false, false), (true, false), (false, true)] {
            let yuv = Yuv { bt601, full_range };
            for (dw, dh) in [(640u32, 360u32), (427, 240)] {
                let mut viewer = match Viewer::new(&gpu, &info, yuv, (dw, dh)) {
                    Ok(v) => v,
                    Err(e) => return eprintln!("SKIPPED, the software graphics can't do video: {e}"),
                };
                let got = viewer.view(&sample, &info, (w, h)).unwrap();
                assert_eq!((got.width, got.height, got.pixels.len()), (dw, dh, (dw * dh * 4) as usize));
                let wanted = pure::nv12_to_rgba_scaled(&source, layout, (w, h), (dw, dh), yuv).unwrap();
                let mut worst = 0;
                for y in 0..dh as usize {
                    for x in 0..dw as usize {
                        if x.abs_diff(dw as usize / 2) < 6 || y.abs_diff(dh as usize / 2) < 6 {
                            continue;
                        }
                        let at = (y * dw as usize + x) * 4;
                        let (g, r) = (&got.pixels[at..at + 4], &wanted[at..at + 4]);
                        assert_eq!(g[3], 255);
                        worst = [(g[0], r[2]), (g[1], r[1]), (g[2], r[0])].iter().fold(worst, |m, (a, b)| m.max(a.abs_diff(*b)));
                    }
                }
                eprintln!("{yuv:?} {dw}x{dh}: at most {worst} away");
                assert!(worst <= 5, "{yuv:?} {dw}x{dh}: {worst} away");
            }
        }
    }

    /// Windows' software graphics card stands in for a real one, as test
    /// machines don't have any.
    #[test]
    fn pictures_come_out_like_the_ones_made_in_memory() {
        ensure_com();
        let _mf = MfGuard::acquire().unwrap();
        let gpu = match Gpu::open(D3D_DRIVER_TYPE_WARP) {
            Ok(g) => g,
            Err(e) => return eprintln!("SKIPPED, no software graphics here: {e}"),
        };
        let (w, rows, h) = (640u32, 368u32, 360u32);
        let source = frame(w as usize, rows as usize, h as usize);
        let info = VideoInfo { width: w, height: rows, stride: Some(w as i32), fps_num: 60, fps_den: 1 };
        for (dw, dh) in [(640u32, 360u32), (426, 240)] {
            let picture = unsafe {
                let t = MFCreateMediaType().unwrap();
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
                t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).unwrap();
                t.SetUINT64(&MF_MT_FRAME_SIZE, pack(dw, dh)).unwrap();
                t.SetUINT64(&MF_MT_FRAME_RATE, pack(60, 1)).unwrap();
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).unwrap();
                t
            };
            let mut fitter = match Fitter::new(&gpu, &info, &picture, (dw, dh)) {
                Ok(f) => f,
                Err(e) => return eprintln!("SKIPPED, the software graphics can't do video: {e}"),
            };
            let sample = sample_of(&source);
            let mut wanted = vec![0; pure::nv12_size(dw, dh)];
            let layout = Nv12Layout { pitch: w as usize, rows: rows as usize };
            pure::nv12_fit(&source, layout, (w, h), (dw, dh), &mut wanted).unwrap();

            // All the pictures there are, then none, then one that came back.
            let mut made = Vec::new();
            while let Some(s) = fitter.fit(&sample, &info, (w, h)).unwrap() {
                made.push(s);
                assert!(made.len() <= MOST_PICTURES as usize);
            }
            assert_eq!((made.len(), fitter.uploaded()), (MOST_PICTURES as usize, MOST_PICTURES as u64));
            let first = made.swap_remove(0);
            drop(made);
            assert!(fitter.fit(&sample, &info, (w, h)).unwrap().is_some());

            let out = VideoInfo { width: dw, height: dh, stride: None, ..info };
            reader::with_nv12(&first, &out, |got, layout| {
                let (dw, dh) = (dw as usize, dh as usize);
                let mut worst = 0;
                for y in 0..dh * 3 / 2 {
                    for x in 0..dw {
                        // The seams between the quarters may be blurred differently.
                        let (row, half) = if y < dh { (y, dh / 2) } else { (y - dh, dh / 4) };
                        if x.abs_diff(dw / 2) < 6 || row.abs_diff(half) < 6 {
                            continue;
                        }
                        worst = worst.max(got[y * layout.pitch + x].abs_diff(wanted[y * dw + x]));
                    }
                }
                eprintln!("{dw}x{dh}: at most {worst} away");
                assert!(worst <= 3, "{dw}x{dh}: {worst} away");
                Ok(())
            })
            .unwrap();
        }
    }
}
