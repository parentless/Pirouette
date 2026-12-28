//! A clip's audio tracks through Windows' own AAC decoder and encoder, and out
//! of the speakers. The timing is in `mix.rs`.

use std::mem::ManuallyDrop;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use pirouette_core::mp4::{AAC_BITRATE, AAC_FRAME, AAC_RATE, Aac, Movie, SoundTrack, TrimRange};
use pirouette_core::sound::Gain;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
    IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};

use super::reader::Unlock1D;
use super::{MfGuard, ctx, ensure_com};
use crate::Result;
use crate::mix::{self, Decode, Frame, Mixer, Out, Piece, Pump, Stem};
use crate::pure::HNS_PER_SEC;

const FRAME: usize = AAC_FRAME as usize;

// ------------------------------------------------------- Media Foundation

/// A sample holding `data`.
fn sample(data: &[u8], time: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32).map_err(ctx("MFCreateMemoryBuffer"))?;
        let mut to = std::ptr::null_mut();
        buffer.Lock(&mut to, None, None).map_err(ctx("IMFMediaBuffer::Lock"))?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
        buffer.Unlock().map_err(ctx("IMFMediaBuffer::Unlock"))?;
        buffer.SetCurrentLength(data.len() as u32).map_err(ctx("IMFMediaBuffer::SetCurrentLength"))?;
        let sample = MFCreateSample().map_err(ctx("MFCreateSample"))?;
        sample.AddBuffer(&buffer).map_err(ctx("IMFSample::AddBuffer"))?;
        sample.SetSampleTime(time).map_err(ctx("IMFSample::SetSampleTime"))?;
        sample.SetSampleDuration(duration).map_err(ctx("IMFSample::SetSampleDuration"))?;
        Ok(sample)
    }
}

enum Got {
    Sample(IMFSample),
    /// It wants more input, or has nothing left after a drain.
    Nothing,
    /// The output has another format now.
    Changed,
}

fn pull(mft: &IMFTransform, size: u32) -> Result<Got> {
    unsafe {
        let sample = MFCreateSample().map_err(ctx("MFCreateSample"))?;
        let buffer = MFCreateMemoryBuffer(size).map_err(ctx("MFCreateMemoryBuffer"))?;
        sample.AddBuffer(&buffer).map_err(ctx("IMFSample::AddBuffer"))?;
        let mut out = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(Some(sample)),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0;
        let r = mft.ProcessOutput(0, &mut out, &mut status);
        let sample = ManuallyDrop::take(&mut out[0].pSample);
        drop(ManuallyDrop::take(&mut out[0].pEvents));
        match r {
            Ok(()) => Ok(sample.map_or(Got::Nothing, Got::Sample)),
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Got::Nothing),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Got::Changed),
            Err(e) => Err(super::hr("IMFTransform::ProcessOutput", e)),
        }
    }
}

fn bytes(sample: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer().map_err(ctx("IMFSample::ConvertToContiguousBuffer"))?;
        let mut from = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut from, None, Some(&mut len)).map_err(ctx("IMFMediaBuffer::Lock"))?;
        let _unlock = Unlock1D(&buffer);
        Ok(if from.is_null() { Vec::new() } else { std::slice::from_raw_parts(from, len as usize).to_vec() })
    }
}

fn audio_type(subtype: &windows::core::GUID, values: &[(windows::core::GUID, u32)]) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        for (key, value) in values {
            t.SetUINT32(key, *value)?;
        }
        Ok(t)
    }
}

/// Where the packets of a track come from.
trait Packets {
    fn len(&self) -> usize;
    fn time(&self, i: usize) -> f64;
    /// The packet playing at `t`.
    fn at(&self, t: f64) -> usize;
    fn read(&mut self, i: usize) -> Result<Vec<u8>>;
}

impl Packets for SoundTrack {
    fn len(&self) -> usize {
        SoundTrack::len(self)
    }
    fn time(&self, i: usize) -> f64 {
        SoundTrack::time(self, i)
    }
    fn at(&self, t: f64) -> usize {
        SoundTrack::at(self, t)
    }
    fn read(&mut self, i: usize) -> Result<Vec<u8>> {
        SoundTrack::read(self, i).map_err(|e| format!("can't read the sound: {e}"))
    }
}

/// Added to every time, because a track may start before the picture and
/// Media Foundation doesn't expect times below zero.
const BASE: f64 = 100.0;

struct Decoder<P> {
    mft: IMFTransform,
    size: u32,
    rate: u32,
    channels: usize,
    packets: P,
    /// The next packet to decode.
    i: usize,
    drained: bool,
}

impl Decoder<SoundTrack> {
    fn open(movie: &Movie, track: usize) -> Result<Self> {
        let packets = movie.sound(track).map_err(|e| e.to_string())?;
        let (config, rate, channels) = (packets.config.clone(), packets.rate, packets.channels);
        Self::new(packets, &config, rate, channels)
    }
}

impl<P: Packets> Decoder<P> {
    /// `config`: MPEG-4 AudioSpecificConfig.
    fn new(packets: P, config: &[u8], rate: u32, channels: u16) -> Result<Self> {
        let mft = unsafe {
            let mft: IMFTransform =
                CoCreateInstance(&CMSAACDecMFT, None, CLSCTX_INPROC_SERVER).map_err(ctx("create the AAC decoder"))?;
            let input = audio_type(
                &MFAudioFormat_AAC,
                &[
                    (MF_MT_AUDIO_SAMPLES_PER_SECOND, rate),
                    (MF_MT_AUDIO_NUM_CHANNELS, channels as u32),
                    (MF_MT_AAC_PAYLOAD_TYPE, 0), // raw AAC frames
                ],
            )
            .map_err(ctx("describe the AAC sound"))?;
            // HEAACWAVEINFO from its payload type on (12 bytes, all "raw" and
            // "not said"), then the AudioSpecificConfig.
            let mut user = vec![0u8; 12];
            user.extend_from_slice(config);
            input.SetBlob(&MF_MT_USER_DATA, &user).map_err(ctx("set MF_MT_USER_DATA"))?;
            mft.SetInputType(0, &input, 0).map_err(ctx("AAC decoder SetInputType"))?;
            mft
        };
        let mut d = Self { mft, size: 0, rate, channels: 2, packets, i: 0, drained: false };
        d.choose_output()?;
        unsafe {
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(ctx("start the AAC decoder"))?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(ctx("start the AAC decoder"))?;
        }
        Ok(d)
    }

    /// 16 bit samples, mixed down to stereo if the decoder offers that.
    fn choose_output(&mut self) -> Result<()> {
        let mut found: Option<(IMFMediaType, u32)> = None;
        for i in 0.. {
            let Ok(t) = (unsafe { self.mft.GetOutputAvailableType(0, i) }) else { break };
            let value = |key| unsafe { t.GetUINT32(key) }.unwrap_or(0);
            let pcm = unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(MFAudioFormat_PCM);
            let channels = value(&MF_MT_AUDIO_NUM_CHANNELS);
            if pcm && value(&MF_MT_AUDIO_BITS_PER_SAMPLE) == 16 && (found.is_none() || channels == 2) {
                found = Some((t, channels));
                if channels <= 2 {
                    break;
                }
            }
        }
        let (t, channels) = found.ok_or("the AAC decoder has no 16 bit output")?;
        unsafe {
            self.mft.SetOutputType(0, &t, 0).map_err(ctx("AAC decoder SetOutputType"))?;
            self.rate = t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(self.rate);
            self.size = self.mft.GetOutputStreamInfo(0).map_err(ctx("AAC decoder GetOutputStreamInfo"))?.cbSize.max(16384);
        }
        self.channels = channels.max(1) as usize;
        Ok(())
    }
}

impl<P: Packets> Decode for Decoder<P> {
    fn seek(&mut self, t: f64) -> Result<()> {
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0).map_err(ctx("flush the AAC decoder"))?;
            if self.drained {
                self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(ctx("restart the AAC decoder"))?;
            }
        }
        self.drained = false;
        // Each packet needs the one before it to sound right.
        self.i = self.packets.at(t).saturating_sub(2);
        Ok(())
    }

    fn next(&mut self) -> Result<Option<Piece>> {
        loop {
            match pull(&self.mft, self.size)? {
                Got::Changed => self.choose_output()?,
                Got::Sample(s) => {
                    let data = bytes(&s)?;
                    if data.is_empty() {
                        continue;
                    }
                    let time = unsafe { s.GetSampleTime() }.map_err(ctx("IMFSample::GetSampleTime"))?;
                    return Ok(Some(Piece {
                        time: time as f64 / HNS_PER_SEC as f64 - BASE,
                        rate: self.rate,
                        channels: self.channels,
                        pcm: data.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect(),
                    }));
                }
                Got::Nothing if self.drained => return Ok(None),
                Got::Nothing if self.i < self.packets.len() => {
                    let data = self.packets.read(self.i)?;
                    let hns = |t: f64| ((t + BASE).max(0.0) * HNS_PER_SEC as f64).round() as i64;
                    let time = hns(self.packets.time(self.i));
                    let duration = FRAME as i64 * HNS_PER_SEC / self.rate.max(1) as i64;
                    self.i += 1;
                    if data.is_empty() {
                        continue;
                    }
                    let sample = sample(&data, time, duration)?;
                    unsafe { self.mft.ProcessInput(0, &sample, 0) }.map_err(ctx("decode the sound"))?;
                }
                Got::Nothing => unsafe {
                    self.drained = true;
                    self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).map_err(ctx("finish decoding"))?;
                    self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).map_err(ctx("finish decoding"))?;
                },
            }
        }
    }
}

struct Encoder {
    mft: IMFTransform,
    size: u32,
    /// Blocks encoded.
    n: i64,
    packets: Vec<Vec<u8>>,
}

impl Encoder {
    fn new() -> Result<Self> {
        let make = || unsafe {
            let mft: IMFTransform = CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)?;
            let pcm = [
                (MF_MT_AUDIO_BITS_PER_SAMPLE, 16),
                (MF_MT_AUDIO_SAMPLES_PER_SECOND, AAC_RATE),
                (MF_MT_AUDIO_NUM_CHANNELS, 2),
                (MF_MT_AUDIO_BLOCK_ALIGNMENT, 4),
                (MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_RATE * 4),
            ];
            let aac = [
                (MF_MT_AUDIO_BITS_PER_SAMPLE, 16),
                (MF_MT_AUDIO_SAMPLES_PER_SECOND, AAC_RATE),
                (MF_MT_AUDIO_NUM_CHANNELS, 2),
                (MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BITRATE / 8),
                (MF_MT_AAC_PAYLOAD_TYPE, 0),
            ];
            mft.SetInputType(0, &audio_type(&MFAudioFormat_PCM, &pcm)?, 0)?;
            mft.SetOutputType(0, &audio_type(&MFAudioFormat_AAC, &aac)?, 0)?;
            let size = mft.GetOutputStreamInfo(0)?.cbSize.max(8192);
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok((mft, size))
        };
        let (mft, size) = make().map_err(ctx("create the AAC encoder"))?;
        Ok(Self { mft, size, n: 0, packets: Vec::new() })
    }

    fn encode(&mut self, block: &[Frame; FRAME]) -> Result<()> {
        let data: Vec<u8> = block.iter().flatten().flat_map(|v| ((v * 32767.0).round() as i16).to_le_bytes()).collect();
        let time = |n: i64| n * FRAME as i64 * HNS_PER_SEC / AAC_RATE as i64;
        let sample = sample(&data, time(self.n), time(self.n + 1) - time(self.n))?;
        self.n += 1;
        unsafe { self.mft.ProcessInput(0, &sample, 0) }.map_err(ctx("encode the sound"))?;
        self.take()
    }

    fn take(&mut self) -> Result<()> {
        while let Got::Sample(s) = pull(&self.mft, self.size)? {
            let data = bytes(&s)?;
            if !data.is_empty() {
                self.packets.push(data);
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<Vec<u8>>> {
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).map_err(ctx("finish encoding"))?;
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).map_err(ctx("finish encoding"))?;
        }
        self.take()?;
        Ok(self.packets)
    }
}

/// `frames` frames from `read`, encoded.
///
/// Windows' encoder adds no delay of its own (measured, see the test below).
/// But a packet only sounds right after the one before it, so without a packet
/// of silence in front the first 21 ms would come out garbled.
fn encode(frames: usize, mut read: impl FnMut(&mut [Frame]) -> Result<()>) -> Result<Aac> {
    let packets = 1 + frames.div_ceil(FRAME);
    let mut encoder = Encoder::new()?;
    let mut block = [[0.0; 2]; FRAME];
    encoder.encode(&block)?;
    // One more than needed, for the same reason at the end.
    for _ in 0..packets {
        read(&mut block)?;
        encoder.encode(&block)?;
    }
    let mut made = encoder.finish()?;
    if made.len() < packets {
        return Err(format!("the AAC encoder made {} of {packets} packets", made.len()));
    }
    made.truncate(packets);
    Ok(Aac { packets: made, delay: AAC_FRAME as i32 })
}

// ------------------------------------------------------------------ files

fn open_movie(path: &Path) -> Result<Movie> {
    Movie::open(path).map_err(|e| format!("can't read {}: {e}", path.display()))
}

pub fn mix(path: &Path, gains: &[Gain], range: TrimRange) -> Result<Aac> {
    ensure_com();
    let _mf = MfGuard::acquire()?;
    let movie = open_movie(path)?;
    let stems = gains.iter().map(|&(track, _)| Ok((track, Stem::new(Decoder::open(&movie, track)?, range.end))));
    let mut mixer = Mixer::new(stems.collect::<Result<Vec<_>>>()?);
    mixer.set(gains);
    mixer.seek(range.start)?;
    encode(((range.end - range.start) * AAC_RATE as f64).round() as usize, |block| mixer.read(block))
}

pub fn peaks(path: &Path, track: usize, duration: f64, buckets: usize, progress: &mut dyn FnMut(&[f32]) -> bool) -> Result<Vec<f32>> {
    ensure_com();
    let _mf = MfGuard::acquire()?;
    let mut stem = Stem::new(Decoder::open(&open_movie(path)?, track)?, duration);
    mix::peaks(&mut stem, buckets, progress)
}

// --------------------------------------------------------------- speakers

struct Speaker {
    client: IAudioClient,
    render: IAudioRenderClient,
    /// The buffer's length in frames.
    size: u32,
    latency: f64,
    id: Vec<u16>,
}

fn default_device() -> Result<(IMMDevice, Vec<u16>)> {
    unsafe {
        let list: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(ctx("list the speakers"))?;
        let device = list.GetDefaultAudioEndpoint(eRender, eConsole).map_err(ctx("find the speakers"))?;
        let id = device.GetId().map_err(ctx("IMMDevice::GetId"))?;
        let text = id.as_wide().to_vec();
        CoTaskMemFree(Some(id.0 as _));
        Ok((device, text))
    }
}

impl Speaker {
    fn open() -> Result<Self> {
        let (device, id) = default_device()?;
        let format = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: 2,
            nSamplesPerSec: AAC_RATE,
            nAvgBytesPerSec: AAC_RATE * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // Windows converts to whatever the device runs at.
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(ctx("open the speakers"))?;
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, HNS_PER_SEC / 5, 0, &format, None)
                .map_err(ctx("open the speakers"))?;
            let render = client.GetService().map_err(ctx("open the speakers"))?;
            let size = client.GetBufferSize().map_err(ctx("IAudioClient::GetBufferSize"))?;
            let latency = client.GetStreamLatency().unwrap_or(0) as f64 / HNS_PER_SEC as f64;
            Ok(Self { client, render, size, latency, id })
        }
    }

    /// Whether Windows plays sound through another device by now.
    fn outdated(&self) -> bool {
        default_device().is_ok_and(|(_, id)| id != self.id)
    }
}

impl Out for Speaker {
    fn queued(&mut self) -> Result<usize> {
        unsafe { self.client.GetCurrentPadding() }.map(|n| n as usize).map_err(ctx("play the sound"))
    }

    fn latency(&self) -> f64 {
        self.latency
    }

    fn write(&mut self, frames: &[Frame]) -> Result<()> {
        let n = frames.len().min((self.size as usize).saturating_sub(self.queued()?));
        if n == 0 {
            return Ok(());
        }
        unsafe {
            let to = self.render.GetBuffer(n as u32).map_err(ctx("play the sound"))?;
            std::ptr::copy_nonoverlapping(frames.as_ptr() as *const u8, to, n * size_of::<Frame>());
            self.render.ReleaseBuffer(n as u32, 0).map_err(ctx("play the sound"))
        }
    }

    fn start(&mut self) -> Result<()> {
        unsafe { self.client.Start() }.map_err(ctx("play the sound"))
    }

    fn stop(&mut self) -> Result<()> {
        unsafe {
            self.client.Stop().map_err(ctx("stop the sound"))?;
            self.client.Reset().map_err(ctx("stop the sound"))
        }
    }
}

// --------------------------------------------------------------- playback

/// Without word from the window for this long, it hangs or the picture
/// waits for something, and the sound should too.
const STALE: Duration = Duration::from_millis(500);

#[derive(Default)]
struct State {
    /// The clip time on screen, and when that was.
    at: Option<(f64, Instant)>,
    gains: Vec<Gain>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The clip time on screen this instant, while playing.
    fn now(&self) -> Option<f64> {
        let mut s = self.lock();
        let (t, when) = s.at?;
        let since = when.elapsed();
        if since > STALE {
            s.at = None;
            return None;
        }
        Some(t + since.as_secs_f64())
    }
}

pub struct Playback(Arc<Shared>);

impl Playback {
    pub fn open(path: &Path, tracks: Vec<usize>, length: f64, failed: impl Fn(String) + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let (theirs, path) = (shared.clone(), path.to_path_buf());
        let _ = std::thread::Builder::new().name("sound".into()).spawn(move || run(&theirs, &path, &tracks, length, &failed));
        Self(shared)
    }

    pub fn follow(&self, at: Option<f64>) {
        let mut s = self.0.lock();
        let was = s.at.is_some();
        s.at = at.map(|t| (t, Instant::now()));
        let turned = was != at.is_some();
        drop(s);
        if turned {
            self.0.wake.notify_one();
        }
    }

    pub fn set_gains(&self, gains: Vec<Gain>) {
        self.0.lock().gains = gains;
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.0.lock().closed = true;
        self.0.wake.notify_one();
    }
}

type Player = Pump<Decoder<SoundTrack>, Speaker>;

fn start(path: &Path, tracks: &[usize], length: f64) -> Result<Player> {
    let movie = open_movie(path)?;
    let stems = tracks.iter().map(|&t| Ok((t, Stem::new(Decoder::open(&movie, t)?, length))));
    Ok(Pump::new(Mixer::new(stems.collect::<Result<_>>()?), Speaker::open()?))
}

fn run(shared: &Shared, path: &Path, tracks: &[usize], length: f64, failed: &dyn Fn(String)) {
    ensure_com();
    let _mf = match MfGuard::acquire() {
        Ok(mf) => mf,
        Err(e) => return failed(e),
    };
    // Made when the clip is first played.
    let mut player: Option<Player> = None;
    let mut playing = false;
    // Errors since playing began. A device that was just unplugged is worth a
    // second try; after that it stays quiet until the next start.
    let mut errors = 0;
    loop {
        let gains = {
            let mut s = shared.lock();
            // Once more after it stopped, to stop the speakers too.
            while !s.closed && s.at.is_none() && !playing {
                s = shared.wake.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            if s.closed {
                return;
            }
            s.gains.clone()
        };
        let starts = !playing;
        playing = shared.now().is_some();
        if !playing {
            errors = 0;
        }
        let mut step = || -> Result<()> {
            if player.is_none() && playing {
                player = Some(start(path, tracks, length)?);
            }
            let Some(p) = player.as_mut() else { return Ok(()) };
            if starts && p.out.outdated() {
                p.out = Speaker::open()?;
            }
            p.step(|| shared.now(), &gains)
        };
        if errors < 2
            && let Err(e) = step()
        {
            player = None;
            errors += 1;
            if errors == 2 {
                failed(e);
            }
        }
        let s = shared.lock();
        if !s.closed && s.at.is_some() {
            // Woken early by a pause, so it's quiet at once.
            let _ = shared.wake.wait_timeout(s, Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Past the test harness, which hides what passing tests print.
    fn say(text: &str) {
        let _ = writeln!(std::io::stderr(), "sound test: {text}");
    }

    struct Made(Vec<Vec<u8>>, u32);
    impl Packets for Made {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn time(&self, i: usize) -> f64 {
            (i as f64 * 1024.0 - self.1 as f64) / 48_000.0
        }
        fn at(&self, t: f64) -> usize {
            ((t * 48_000.0 + self.1 as f64) / 1024.0).max(0.0) as usize
        }
        fn read(&mut self, i: usize) -> Result<Vec<u8>> {
            Ok(self.0[i].clone())
        }
    }

    /// Two seconds with a click in the left channel at this sample.
    fn click(sample: usize) -> Aac {
        let mut at = 0;
        encode(96_000, |block| {
            for f in block {
                *f = [if (sample..sample + 16).contains(&at) { 0.8 } else { 0.0 }, 0.0];
                at += 1;
            }
            Ok(())
        })
        .unwrap()
    }

    fn loudest(v: &[Frame]) -> usize {
        v.iter().enumerate().max_by(|a, b| a.1[0].abs().total_cmp(&b.1[0].abs())).unwrap().0
    }

    /// What's encoded comes back at the very same place, also after a seek.
    #[test]
    fn encoder_and_decoder_agree_on_the_time() {
        ensure_com();
        let _mf = MfGuard::acquire().unwrap();
        if let Err(e) = Encoder::new() {
            return say(&format!("SKIPPED, this Windows has no AAC encoder: {e}"));
        }
        for (click_at, froms) in [(30_000, &[0.0, 0.3, 0.6][..]), (200, &[0.0]), (95_900, &[0.0, 1.0])] {
            let aac = click(click_at);
            assert_eq!((aac.packets.len(), aac.delay), (1 + 96_000usize.div_ceil(FRAME), 1024));
            let decoder = Decoder::new(Made(aac.packets, aac.delay as u32), &[0x11, 0x90], 48_000, 2).unwrap();
            let mut stem = Stem::new(decoder, 2.0);
            for from in froms {
                stem.seek(*from).unwrap();
                let mut out = vec![[0.0; 2]; 96_000 - (from * 48_000.0) as usize];
                stem.read(&mut out).unwrap();
                let i = loudest(&out);
                let at = i as i64 + (from * 48_000.0) as i64;
                say(&format!("from {from} s: the click of {click_at} is at {at}, {:?}", out[i]));
                // Anywhere within the click.
                assert!((-2..18).contains(&(at - click_at as i64)), "from {from} s: at {at}, not {click_at}");
                assert!(out[i][0].abs() > 0.5 && out[i][1].abs() < 0.1, "{:?}", out[i]);
            }
        }
    }

    /// Only checks that it opens, if there's anything to open.
    #[test]
    fn speakers_open_and_take_sound() {
        ensure_com();
        let mut s = match Speaker::open() {
            Ok(s) => s,
            Err(e) => return say(&format!("SKIPPED, no speakers here: {e}")),
        };
        s.write(&[[0.0; 2]; 4800]).unwrap();
        assert_eq!(s.queued().unwrap(), 4800);
        s.start().unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(s.queued().unwrap() < 4800);
        s.stop().unwrap();
        assert_eq!(s.queued().unwrap(), 0);
        assert!(!s.outdated());
        say(&format!("speakers: {} frames, {:.1} ms", s.size, s.latency * 1000.0));
    }
}
