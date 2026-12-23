//! Media demuxing and decoding for sinter.
//!
//! [`Decoder`] is platform-neutral on purpose: decoding untrusted files in the
//! browser process is a risk, and an implementation that forwards to a sandboxed
//! process can replace [`open`]'s without touching its users. The current backend
//! is Windows Media Foundation (`mf`), whose codecs come with the system.
//!
//! The backend never opens files or connections: it reads bytes from a
//! [`ByteSource`] the embedder provides, and only for containers recognized by
//! [`Container::sniff`]. Playlist formats that make Media Foundation fetch other
//! resources by itself are therefore refused.

mod color;
#[cfg(windows)]
mod mf;
pub mod mime;
pub mod player;
#[cfg(windows)]
mod wasapi;

use std::sync::Arc;

pub use mime::{Codec, Container, Support};

/// The bytes of a media resource; reads block until the data is there.
pub trait ByteSource: Send + Sync {
    /// Total size in bytes.
    fn size(&self) -> u64;
    /// Reads at `offset` into `buf`. Returns the number of bytes read, which may be
    /// less than asked for; 0 only at the end.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize>;
}

/// A resource already in memory.
impl ByteSource for Vec<u8> {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let from = usize::try_from(offset).map_or(self.len(), |o| o.min(self.len()));
        let n = buf.len().min(self.len() - from);
        buf[..n].copy_from_slice(&self[from..from + n]);
        Ok(n)
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum MediaError {
    #[error("The resource could not be read: {0}")]
    Read(String),
    #[error("The format is not supported.")]
    Format,
    #[error("No installed decoder can play this: {0}")]
    Decoder(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoInfo {
    /// Size the picture is shown at, in px (non-square pixels accounted for).
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioInfo {
    pub rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaInfo {
    /// Length in seconds, when the container says.
    pub duration: Option<f64>,
    pub video: Option<VideoInfo>,
    pub audio: Option<AudioInfo>,
}

/// One decoded picture.
#[derive(Clone, PartialEq)]
pub struct VideoFrame {
    /// Presentation time in seconds.
    pub time: f64,
    pub width: u32,
    pub height: u32,
    /// Opaque BGRA8 rows, top to bottom, stride `width * 4`.
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "VideoFrame({}x{} at {})",
            self.width, self.height, self.time
        )
    }
}

/// A run of decoded sound.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioChunk {
    /// Presentation time of the first sample in seconds.
    pub time: f64,
    /// Interleaved samples in the format of [`MediaInfo::audio`].
    pub samples: Vec<f32>,
}

/// An opened resource, decoded on demand. Used from the thread that opened it.
pub trait Decoder {
    fn info(&self) -> &MediaInfo;
    /// Next picture in presentation order, `None` at the end.
    fn next_video(&mut self) -> Result<Option<VideoFrame>, MediaError>;
    /// Next run of sound, `None` at the end.
    fn next_audio(&mut self) -> Result<Option<AudioChunk>, MediaError>;
    /// Continues at `time` seconds: the next picture is the one shown at that time.
    fn seek(&mut self, time: f64) -> Result<(), MediaError>;
}

/// Opens a resource with the platform's decoders.
pub fn open(source: Arc<dyn ByteSource>) -> Result<Box<dyn Decoder>, MediaError> {
    let mut head = [0; 512];
    let mut len = 0;
    while len < head.len() {
        match source.read_at(len as u64, &mut head[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) => return Err(MediaError::Read(e.to_string())),
        }
    }
    let container = Container::sniff(&head[..len]).ok_or(MediaError::Format)?;
    #[cfg(windows)]
    return mf::open(source, container);
    #[cfg(not(windows))]
    {
        let _ = container;
        Err(MediaError::Decoder("this platform has no backend".into()))
    }
}

/// The default speakers for sound of this format. When there are none, or while they
/// are missing, sound is consumed silently so that playback still advances.
pub fn speakers(format: AudioInfo) -> Box<dyn player::AudioSink> {
    #[cfg(windows)]
    return Box::new(wasapi::Speakers::new(format));
    #[cfg(not(windows))]
    Box::new(player::NullSink::new(format))
}

/// Whether media of a MIME type, with optional `codecs` parameter, can be played
/// with the decoders installed on this system.
pub fn can_play(ty: &str) -> Support {
    #[cfg(windows)]
    return mime::support(ty, &mf::has_container, &mf::has_codec);
    #[cfg(not(windows))]
    mime::support(ty, &|_| false, &|_| false)
}
