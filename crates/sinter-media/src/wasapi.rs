//! Sound output through WASAPI in shared mode, with Windows converting the format.

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::*;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::Result;

use crate::AudioInfo;
use crate::player::{AudioSink, NullSink};

/// Length of the device buffer in units of 100 ns.
const BUFFER: i64 = 5_000_000;
/// Time between attempts to get a device back.
const RETRY: Duration = Duration::from_secs(1);

/// An open stream on the default output device.
struct Stream {
    client: IAudioClient,
    render: IAudioRenderClient,
    volume: IAudioStreamVolume,
    /// Size of the device buffer in frames.
    capacity: u32,
    format: AudioInfo,
}

impl Stream {
    fn open(format: AudioInfo) -> Result<Self> {
        let block = format.channels * 4;
        let wave = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: format.channels,
            nSamplesPerSec: format.rate,
            nAvgBytesPerSec: format.rate * u32::from(block),
            nBlockAlign: block,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // SAFETY: COM is initialized on this thread by the caller; `wave` outlives the call.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let client: IAudioClient = devices
                .GetDefaultAudioEndpoint(eRender, eMultimedia)?
                .Activate(CLSCTX_ALL, None)?;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER,
                0,
                &wave,
                None,
            )?;
            Ok(Stream {
                render: client.GetService()?,
                volume: client.GetService()?,
                capacity: client.GetBufferSize()?,
                client,
                format,
            })
        }
    }

    /// Frames written but not played yet.
    fn padding(&self) -> Result<u32> {
        // SAFETY: a query on a live client.
        unsafe { self.client.GetCurrentPadding() }
    }

    fn write(&self, samples: &[f32]) -> Result<usize> {
        let channels = usize::from(self.format.channels);
        let room = self.capacity.saturating_sub(self.padding()?);
        let frames = (samples.len() / channels).min(room as usize);
        if frames == 0 {
            return Ok(0);
        }
        // SAFETY: `GetBuffer` returns room for `frames` frames of `channels` floats,
        // which are all written before the buffer is released.
        unsafe {
            let to = self.render.GetBuffer(frames as u32)?.cast::<f32>();
            std::ptr::copy_nonoverlapping(samples.as_ptr(), to, frames * channels);
            self.render.ReleaseBuffer(frames as u32, 0)?;
        }
        Ok(frames * channels)
    }

    fn set_volume(&self, volume: f32) -> Result<()> {
        // SAFETY: the slice has one entry per channel of the stream, as required.
        unsafe {
            let channels = self.volume.GetChannelCount()?;
            self.volume.SetAllVolumes(&vec![volume; channels as usize])
        }
    }

    fn run(&self, on: bool) -> Result<()> {
        // SAFETY: plain calls on a live client.
        unsafe {
            if on {
                self.client.Start()
            } else {
                self.client.Stop()
            }
        }
    }

    fn reset(&self) -> Result<()> {
        // SAFETY: a plain call on a live client; the caller stopped the stream.
        unsafe { self.client.Reset() }
    }
}

/// The default output device, or silence while there is none.
pub struct Speakers {
    format: AudioInfo,
    stream: Option<Stream>,
    /// Keeps time while there is no device.
    silence: NullSink,
    tried: Instant,
    playing: bool,
    volume: f32,
}

impl Speakers {
    pub fn new(format: AudioInfo) -> Self {
        let _ = crate::mf::start();
        Speakers {
            format,
            stream: Stream::open(format).ok(),
            silence: NullSink::new(format),
            tried: Instant::now(),
            playing: false,
            volume: 1.0,
        }
    }

    /// Runs `f` on the device. A device that fails (unplugged, say) is given up.
    fn on_device<T>(&mut self, f: impl FnOnce(&Stream) -> Result<T>) -> Option<T> {
        let result = f(self.stream.as_ref()?);
        if result.is_err() {
            self.stream = None;
            self.silence.flush();
        }
        result.ok()
    }

    /// Looks for a device again once in a while, after the silence before it is over.
    fn reopen(&mut self) {
        if self.stream.is_some() || self.tried.elapsed() < RETRY || self.silence.queued() > 0.0 {
            return;
        }
        self.tried = Instant::now();
        self.stream = Stream::open(self.format).ok();
        let (volume, playing) = (self.volume, self.playing);
        self.on_device(|s| {
            s.set_volume(volume)?;
            if playing { s.run(true) } else { Ok(()) }
        });
    }
}

impl AudioSink for Speakers {
    fn write(&mut self, samples: &[f32]) -> usize {
        self.reopen();
        match self.on_device(|s| s.write(samples)) {
            Some(n) => n,
            None => self.silence.write(samples),
        }
    }

    fn queued(&self) -> f64 {
        match self.stream.as_ref().map(Stream::padding) {
            Some(Ok(frames)) => f64::from(frames) / f64::from(self.format.rate),
            // A failed device plays nothing more; the next write replaces it.
            Some(Err(_)) => 0.0,
            None => self.silence.queued(),
        }
    }

    fn play(&mut self) {
        self.playing = true;
        self.silence.play();
        self.on_device(|s| s.run(true));
    }

    fn pause(&mut self) {
        self.playing = false;
        self.silence.pause();
        self.on_device(|s| s.run(false));
    }

    fn flush(&mut self) {
        self.silence.flush();
        let playing = self.playing;
        self.on_device(|s| {
            s.run(false)?;
            s.reset()?;
            if playing { s.run(true) } else { Ok(()) }
        });
    }

    fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        let volume = self.volume;
        self.on_device(|s| s.set_volume(volume));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: AudioInfo = AudioInfo {
        rate: 44_100,
        channels: 2,
    };

    /// Runs the same steps with the device (only zeros, at volume 0) and without one.
    fn check(mut s: Speakers) {
        s.set_volume(0.0);
        assert_eq!(s.queued(), 0.0);
        // 0.3 s of silence.
        let zeros = vec![0.0; 26_460];
        assert_eq!(s.write(&zeros), zeros.len());
        std::thread::sleep(Duration::from_millis(50));
        assert!((s.queued() - 0.3).abs() < 0.001, "nothing plays yet");

        s.play();
        std::thread::sleep(Duration::from_millis(150));
        let left = s.queued();
        assert!((0.02..0.29).contains(&left), "{left}");
        s.pause();
        let left = s.queued();
        std::thread::sleep(Duration::from_millis(50));
        assert!((s.queued() - left).abs() < 0.03, "paused");

        s.flush();
        assert_eq!(s.queued(), 0.0);
        s.write(&zeros);
        s.play();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(s.queued(), 0.0, "all played");
    }

    #[test]
    fn silence_on_the_default_device() {
        let s = Speakers::new(FORMAT);
        println!("device: {}", s.stream.is_some());
        check(s);
    }

    #[test]
    fn keeps_time_without_a_device() {
        let mut s = Speakers::new(FORMAT);
        s.stream = None;
        s.tried = Instant::now() + Duration::from_secs(60);
        check(s);
    }

    #[test]
    fn finds_a_device_again() {
        let mut s = Speakers::new(FORMAT);
        let had = s.stream.take().is_some();
        s.set_volume(0.0);
        s.tried = Instant::now().checked_sub(RETRY).unwrap();
        s.write(&[0.0; 882]);
        assert_eq!(s.stream.is_some(), had);
    }
}
