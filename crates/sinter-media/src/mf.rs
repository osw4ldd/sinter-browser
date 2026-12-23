//! Windows Media Foundation backend.
//!
//! A source reader demuxes and decodes. Its input is a COM stream over the
//! embedder's [`ByteSource`]; Media Foundation is started without its network
//! layer (`MFSTARTUP_LITE`) and is told the container instead of a URL.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use windows::Win32::Foundation::{E_NOTIMPL, E_POINTER, S_FALSE, S_OK, STG_E_INVALIDFUNCTION};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, ISequentialStream_Impl, IStream,
    IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR,
    STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::{VARENUM, VT_LPWSTR, VT_VECTOR};
use windows::core::{GUID, HRESULT, HSTRING, Interface, Ref, implement};

use crate::color::{Matrix, Nv12};
use crate::{
    AudioChunk, AudioInfo, ByteSource, Codec, Container, Decoder, MediaError, MediaInfo,
    VideoFrame, VideoInfo,
};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
const WHOLE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

/// Media Foundation counts time in units of 100 ns.
const TICKS: f64 = 10_000_000.0;

/// Largest picture side accepted (8K and some room).
const MAX_SIDE: u32 = 8192;

/// Scripts see the text, so it names the error by number: the system's message is
/// in the user's language.
fn failed(e: windows::core::Error) -> MediaError {
    MediaError::Decoder(format!("error {:#010x}", e.code().0))
}

/// Starts COM on this thread and Media Foundation once per process.
pub fn start() -> Result<(), MediaError> {
    static STARTED: OnceLock<Result<(), MediaError>> = OnceLock::new();
    // SAFETY: plain initialization calls. COM may already be initialized on this
    // thread with either model; Media Foundation works with both.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        STARTED
            .get_or_init(|| MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(failed))
            .clone()
    }
}

// ---------------------------------------------------------------------------
// What the system can play
// ---------------------------------------------------------------------------

pub fn has_codec(codec: Codec) -> bool {
    static FOUND: Mutex<Vec<(Codec, bool)>> = Mutex::new(Vec::new());
    let mut found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(&(_, has)) = found.iter().find(|(c, _)| *c == codec) {
        return has;
    }
    let has = find_decoder(codec);
    found.push((codec, has));
    has
}

fn find_decoder(codec: Codec) -> bool {
    let (video, subtype) = match codec {
        Codec::H264 => (true, MFVideoFormat_H264),
        Codec::Hevc => (true, MFVideoFormat_HEVC),
        Codec::Vp8 => (true, MFVideoFormat_VP80),
        Codec::Vp9 => (true, MFVideoFormat_VP90),
        Codec::Av1 => (true, MFVideoFormat_AV1),
        Codec::Aac => (false, MFAudioFormat_AAC),
        Codec::Mp3 => (false, MFAudioFormat_MP3),
        Codec::Opus => (false, MFAudioFormat_Opus),
        Codec::Vorbis => (false, MFAudioFormat_Vorbis),
        Codec::Flac => (false, MFAudioFormat_FLAC),
        // Uncompressed: nothing to decode.
        Codec::Pcm => return true,
    };
    if start().is_err() {
        return false;
    }
    let (category, major) = if video {
        (MFT_CATEGORY_VIDEO_DECODER, MFMediaType_Video)
    } else {
        (MFT_CATEGORY_AUDIO_DECODER, MFMediaType_Audio)
    };
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: major,
        guidSubtype: subtype,
    };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: the out pointers are locals. On success `list` is an array of `count`
    // references this function owns: each is dropped once, then the array is freed.
    unsafe {
        // Hardware-only transforms are left out: the source reader is not set up for them.
        let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
        if MFTEnumEx(category, flags, Some(&input), None, &mut list, &mut count).is_err() {
            return false;
        }
        for i in 0..count as usize {
            drop(list.add(i).read());
        }
        CoTaskMemFree(Some(list.cast()));
    }
    count > 0
}

pub fn has_container(container: Container) -> bool {
    static TYPES: OnceLock<Vec<String>> = OnceLock::new();
    TYPES
        .get_or_init(|| match start() {
            Ok(()) => supported_mime_types().unwrap_or_default(),
            Err(_) => Vec::new(),
        })
        .iter()
        .any(|t| t.eq_ignore_ascii_case(container.mime()))
}

fn supported_mime_types() -> windows::core::Result<Vec<String>> {
    // SAFETY: the call returns an owned PROPVARIANT, freed when dropped. The union
    // field is read only after checking that it is a vector of wide strings.
    unsafe {
        let v = MFGetSupportedMimeTypes()?;
        let inner = &v.Anonymous.Anonymous;
        if inner.vt != VARENUM(VT_VECTOR.0 | VT_LPWSTR.0) {
            return Ok(Vec::new());
        }
        let list = inner.Anonymous.calpwstr;
        Ok((0..list.cElems as usize)
            .filter_map(|i| (*list.pElems.add(i)).to_string().ok())
            .collect())
    }
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// Last read error, for a better message than Media Foundation's.
type ReadError = Arc<Mutex<Option<String>>>;

/// A read-only COM stream over a [`ByteSource`].
#[implement(IStream)]
struct SourceStream {
    source: Arc<dyn ByteSource>,
    position: Mutex<u64>,
    error: ReadError,
}

impl ISequentialStream_Impl for SourceStream_Impl {
    fn Read(&self, buf: *mut c_void, len: u32, read: *mut u32) -> HRESULT {
        if buf.is_null() {
            return E_POINTER;
        }
        // SAFETY: the caller provides `len` writable bytes at `buf`. They are zeroed
        // first, so the slice never covers uninitialized memory.
        let buf = unsafe {
            std::ptr::write_bytes(buf.cast::<u8>(), 0, len as usize);
            std::slice::from_raw_parts_mut(buf.cast::<u8>(), len as usize)
        };
        let mut position = self.position.lock().unwrap_or_else(PoisonError::into_inner);
        let mut done = 0;
        let mut result = S_OK;
        while done < buf.len() {
            match self.source.read_at(*position, &mut buf[done..]) {
                Ok(0) => {
                    result = S_FALSE;
                    break;
                }
                Ok(n) => {
                    done += n;
                    *position += n as u64;
                }
                Err(e) => {
                    *self.error.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(e.to_string());
                    result = windows::Win32::Foundation::STG_E_READFAULT;
                    break;
                }
            }
        }
        if !read.is_null() {
            // SAFETY: a non-null `read` points to a writable u32 (ISequentialStream contract).
            unsafe { *read = done as u32 };
        }
        result
    }

    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_INVALIDFUNCTION
    }
}

impl IStream_Impl for SourceStream_Impl {
    fn Seek(&self, by: i64, origin: STREAM_SEEK, new: *mut u64) -> windows::core::Result<()> {
        let mut position = self.position.lock().unwrap_or_else(PoisonError::into_inner);
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *position,
            STREAM_SEEK_END => self.source.size(),
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        *position = base
            .checked_add_signed(by)
            .ok_or(windows::core::Error::from(STG_E_INVALIDFUNCTION))?;
        if !new.is_null() {
            // SAFETY: a non-null `new` points to a writable u64 (IStream contract).
            unsafe { *new = *position };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn CopyTo(
        &self,
        _: Ref<'_, IStream>,
        _: u64,
        _: *mut u64,
        _: *mut u64,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _: &STGC) -> windows::core::Result<()> {
        Ok(())
    }

    fn Revert(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, stat: *mut STATSTG, _: &STATFLAG) -> windows::core::Result<()> {
        if stat.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: `stat` is non-null and writable (IStream contract); all-zero fields
        // mean "no name" and read access.
        unsafe {
            stat.write(STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: self.source.size(),
                ..Default::default()
            });
        }
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

/// Where the picture is in a decoded surface, and how it is shown.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    /// NV12 colors; RGB32 when `None`.
    yuv: Option<(Matrix, bool)>,
    /// Rows of the surface (coded height).
    rows: u32,
    /// Bytes from one row to the next, negative for bottom-up surfaces.
    stride: i32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    shown: VideoInfo,
}

struct Reader {
    reader: IMFSourceReader,
    info: MediaInfo,
    geometry: Option<Geometry>,
    /// After a seek: pictures that end before this time are skipped.
    video_from: Option<i64>,
    audio_from: Option<i64>,
    error: ReadError,
}

/// A sample with its presentation time in ticks.
type Sample = (i64, IMFSample);

pub fn open(
    source: Arc<dyn ByteSource>,
    container: Container,
) -> Result<Box<dyn Decoder>, MediaError> {
    start()?;
    let error = ReadError::default();
    let stream: IStream = SourceStream {
        source,
        position: Mutex::new(0),
        error: Arc::clone(&error),
    }
    .into();
    let explain = |e: windows::core::Error| read_error(&error).unwrap_or_else(|| failed(e));
    // SAFETY: COM calls on objects owned here, with pointers to locals that outlive them.
    let (reader, video, audio, duration) = unsafe {
        let bytes = MFCreateMFByteStreamOnStream(&stream).map_err(failed)?;
        let hints: IMFAttributes = bytes.cast().map_err(failed)?;
        hints
            .SetString(
                &MF_BYTESTREAM_CONTENT_TYPE,
                &HSTRING::from(container.mime()),
            )
            .map_err(failed)?;
        let mut options = None;
        MFCreateAttributes(&mut options, 2).map_err(failed)?;
        let options = options.ok_or(MediaError::Format)?;
        // Converts pictures of decoders without NV12 output, such as 10-bit ones.
        options
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .map_err(failed)?;
        let reader = MFCreateSourceReaderFromByteStream(&bytes, &options).map_err(explain)?;
        reader.SetStreamSelection(ALL, false).map_err(failed)?;
        let video = match select(&reader, VIDEO, MFMediaType_Video, MFVideoFormat_NV12) {
            Some(Err(_)) => select(&reader, VIDEO, MFMediaType_Video, MFVideoFormat_RGB32),
            other => other,
        };
        let audio = select(&reader, AUDIO, MFMediaType_Audio, MFAudioFormat_Float);
        let duration = reader
            .GetPresentationAttribute(WHOLE, &MF_PD_DURATION)
            .ok()
            .and_then(|v| u64::try_from(&v).ok())
            .map(|t| t as f64 / TICKS);
        (reader, video, audio, duration)
    };
    let geometry = match video {
        Some(Ok(_)) => Some(geometry(&reader)?),
        _ => None,
    };
    let sound = match &audio {
        Some(Ok(t)) => Some(audio_info(t)?),
        _ => None,
    };
    if geometry.is_none() && sound.is_none() {
        // Neither stream has a decoder; say why.
        return Err(match video.or(audio) {
            Some(Err(e)) => explain(e),
            _ => MediaError::Format,
        });
    }
    Ok(Box::new(Reader {
        info: MediaInfo {
            duration,
            video: geometry.map(|g| g.shown),
            audio: sound,
        },
        reader,
        geometry,
        video_from: None,
        audio_from: None,
        error,
    }))
}

fn read_error(error: &ReadError) -> Option<MediaError> {
    let e = error
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    Some(MediaError::Read(e))
}

/// Selects a stream with decoded output of `subtype`. `None` when the resource has
/// no such stream, an error when nothing decodes it.
fn select(
    reader: &IMFSourceReader,
    stream: u32,
    major: GUID,
    subtype: GUID,
) -> Option<windows::core::Result<IMFMediaType>> {
    // SAFETY: COM calls on a live reader with pointers to locals.
    unsafe {
        reader.GetNativeMediaType(stream, 0).ok()?;
        let choose = || {
            let want = MFCreateMediaType()?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &major)?;
            want.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            reader.SetCurrentMediaType(stream, None, &want)?;
            reader.SetStreamSelection(stream, true)?;
            reader.GetCurrentMediaType(stream)
        };
        Some(choose())
    }
}

fn audio_info(t: &IMFMediaType) -> Result<AudioInfo, MediaError> {
    // SAFETY: attribute reads on a live media type.
    let (rate, channels) = unsafe {
        (
            t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                .map_err(failed)?,
            t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).map_err(failed)?,
        )
    };
    match u16::try_from(channels) {
        Ok(channels @ 1..=32) if (1000..=768_000).contains(&rate) => {
            Ok(AudioInfo { rate, channels })
        }
        _ => Err(MediaError::Format),
    }
}

/// Splits a packed pair of 32-bit values (`MF_MT_FRAME_SIZE` and friends).
fn pair(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

fn geometry(reader: &IMFSourceReader) -> Result<Geometry, MediaError> {
    let mut area = MFVideoArea::default();
    // SAFETY: attribute reads on a live media type. `MFVideoArea` is plain old data,
    // so any bytes `GetBlob` writes into it (at most its size) are a valid value.
    let (size, aspect, has_area, stride, nv12, matrix, range) = unsafe {
        let t = reader.GetCurrentMediaType(VIDEO).map_err(failed)?;
        let bytes =
            std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>());
        let mut got = 0;
        let has_area = t
            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, Some(&mut got))
            .is_ok()
            && got as usize == size_of::<MFVideoArea>();
        (
            pair(t.GetUINT64(&MF_MT_FRAME_SIZE).map_err(failed)?),
            t.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).map_or((1, 1), pair),
            has_area,
            t.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok().map(|s| s as i32),
            t.GetGUID(&MF_MT_SUBTYPE).map_err(failed)? == MFVideoFormat_NV12,
            t.GetUINT32(&MF_MT_YUV_MATRIX).unwrap_or(0) as i32,
            t.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).unwrap_or(0) as i32,
        )
    };
    let (columns, rows) = size;
    if columns == 0 || rows == 0 || columns > MAX_SIDE || rows > MAX_SIDE {
        return Err(MediaError::Format);
    }
    let whole = (0, 0, columns, rows);
    let crop = if has_area {
        (
            u32::try_from(area.OffsetX.value).unwrap_or(0),
            u32::try_from(area.OffsetY.value).unwrap_or(0),
            u32::try_from(area.Area.cx).unwrap_or(0),
            u32::try_from(area.Area.cy).unwrap_or(0),
        )
    } else {
        whole
    };
    let fits = |(x, y, w, h): (u32, u32, u32, u32)| {
        w > 0
            && h > 0
            && x.checked_add(w).is_some_and(|r| r <= columns)
            && y.checked_add(h).is_some_and(|b| b <= rows)
    };
    let (x, y, width, height) = if fits(crop) { crop } else { whole };
    let shown_width = match aspect {
        (n, d) if n > 0 && d > 0 => u64::from(width) * u64::from(n) / u64::from(d),
        _ => u64::from(width),
    };
    Ok(Geometry {
        yuv: nv12.then(|| {
            let is = |m: MFVideoTransferMatrix| matrix == m.0;
            let matrix = if is(MFVideoTransferMatrix_BT601) {
                Matrix::Bt601
            } else if is(MFVideoTransferMatrix_BT709) {
                Matrix::Bt709
            } else if is(MFVideoTransferMatrix_BT2020_10) || is(MFVideoTransferMatrix_BT2020_12) {
                Matrix::Bt2020
            } else {
                Matrix::guess(height)
            };
            (matrix, MFNominalRange(range) == MFNominalRange_0_255)
        }),
        rows,
        stride: stride.unwrap_or(if nv12 {
            columns as i32
        } else {
            columns as i32 * 4
        }),
        x,
        y,
        width,
        height,
        shown: VideoInfo {
            width: u32::try_from(shown_width)
                .unwrap_or(width)
                .clamp(1, MAX_SIDE * 4),
            height,
        },
    })
}

/// The visible part of an RGB32 surface whose top row starts at `top`, as opaque BGRA.
fn rgb_picture(bytes: &[u8], top: usize, pitch: isize, g: &Geometry) -> Option<Vec<u8>> {
    let row_len = g.width as usize * 4;
    let mut pixels = Vec::with_capacity(row_len * g.height as usize);
    for y in 0..g.height {
        let start =
            top.checked_add_signed(pitch.checked_mul((y + g.y) as isize)?)? + g.x as usize * 4;
        pixels.extend_from_slice(bytes.get(start..start + row_len)?);
    }
    // The fourth byte is undefined in RGB32.
    for p in pixels.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
    Some(pixels)
}

/// Converts a surface to opaque BGRA; `None` when it is smaller than announced.
fn convert(bytes: &[u8], top: usize, pitch: isize, g: &Geometry) -> Option<Vec<u8>> {
    let Some((matrix, full_range)) = g.yuv else {
        return rgb_picture(bytes, top, pitch, g);
    };
    let stride = usize::try_from(pitch).ok()?;
    let (luma, chroma) = bytes
        .get(top..)?
        .split_at_checked(stride.checked_mul(g.rows as usize)?)?;
    Nv12 {
        luma,
        chroma,
        stride,
        x: g.x as usize,
        y: g.y as usize,
        width: g.width as usize,
        height: g.height as usize,
        matrix,
        full_range,
    }
    .to_bgra()
}

impl Reader {
    fn fail(&self, e: windows::core::Error) -> MediaError {
        read_error(&self.error).unwrap_or_else(|| failed(e))
    }

    /// Next decoded sample of a stream, `None` at its end.
    fn sample(&mut self, stream: u32) -> Result<Option<Sample>, MediaError> {
        loop {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            // SAFETY: a synchronous read into locals.
            unsafe {
                self.reader
                    .ReadSample(
                        stream,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut time),
                        Some(&mut sample),
                    )
                    .map_err(|e| self.fail(e))?;
            }
            let set = |f: MF_SOURCE_READER_FLAG| flags & f.0 as u32 != 0;
            if set(MF_SOURCE_READERF_ERROR) {
                return Err(read_error(&self.error)
                    .unwrap_or_else(|| MediaError::Decoder("decoding failed".into())));
            }
            if set(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) && stream == VIDEO {
                self.geometry = Some(geometry(&self.reader)?);
            }
            if let Some(sample) = sample {
                return Ok(Some((time, sample)));
            }
            if set(MF_SOURCE_READERF_ENDOFSTREAM) {
                return Ok(None);
            }
        }
    }

    fn picture(&self, (time, sample): Sample) -> Result<VideoFrame, MediaError> {
        let g = self.geometry.ok_or(MediaError::Format)?;
        // SAFETY: a successful lock reports the start and length of the readable
        // memory of the buffer, which stays locked while the slice is in use.
        let pixels = unsafe {
            let buffer = sample.ConvertToContiguousBuffer().map_err(failed)?;
            if let Ok(surface) = buffer.cast::<IMF2DBuffer2>() {
                let (mut top, mut pitch) = (std::ptr::null_mut(), 0);
                let (mut start, mut len) = (std::ptr::null_mut(), 0);
                surface
                    .Lock2DSize(
                        MF2DBuffer_LockFlags_Read,
                        &mut top,
                        &mut pitch,
                        &mut start,
                        &mut len,
                    )
                    .map_err(failed)?;
                let offset = (top as usize).checked_sub(start as usize);
                let pixels = offset.filter(|_| !start.is_null()).and_then(|top| {
                    let bytes = std::slice::from_raw_parts(start, len as usize);
                    convert(bytes, top, pitch as isize, &g)
                });
                let _ = surface.Unlock2D();
                pixels
            } else {
                let (mut start, mut len) = (std::ptr::null_mut(), 0);
                buffer
                    .Lock(&mut start, None, Some(&mut len))
                    .map_err(failed)?;
                let pixels = (!start.is_null())
                    .then(|| std::slice::from_raw_parts(start, len as usize))
                    .and_then(|bytes| {
                        // Bottom-up surfaces end with their top row.
                        let top = if g.stride < 0 {
                            g.stride.unsigned_abs() as usize * (g.rows as usize - 1)
                        } else {
                            0
                        };
                        convert(bytes, top, g.stride as isize, &g)
                    });
                let _ = buffer.Unlock();
                pixels
            }
        };
        Ok(VideoFrame {
            time: time as f64 / TICKS,
            width: g.width,
            height: g.height,
            pixels: pixels.ok_or(MediaError::Format)?,
        })
    }
}

impl Decoder for Reader {
    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn next_video(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        if self.geometry.is_none() {
            return Ok(None);
        }
        let mut skipped = None;
        loop {
            let Some((time, sample)) = self.sample(VIDEO)? else {
                self.video_from = None;
                // A seek past the last picture shows that one.
                return skipped.map(|s| self.picture(s)).transpose();
            };
            // SAFETY: reads a property of a live sample.
            let length = unsafe { sample.GetSampleDuration() }.unwrap_or(0).max(1);
            match self.video_from {
                Some(from) if time + length <= from => skipped = Some((time, sample)),
                _ => {
                    self.video_from = None;
                    return self.picture((time, sample)).map(Some);
                }
            }
        }
    }

    fn next_audio(&mut self) -> Result<Option<AudioChunk>, MediaError> {
        let Some(info) = self.info.audio else {
            return Ok(None);
        };
        loop {
            let Some((time, sample)) = self.sample(AUDIO)? else {
                self.audio_from = None;
                return Ok(None);
            };
            // SAFETY: the buffer stays locked while its `len` bytes are copied out.
            let mut samples: Vec<f32> = unsafe {
                let buffer = sample.ConvertToContiguousBuffer().map_err(failed)?;
                let (mut start, mut len) = (std::ptr::null_mut(), 0);
                buffer
                    .Lock(&mut start, None, Some(&mut len))
                    .map_err(failed)?;
                let samples = if start.is_null() {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(start.cast_const(), len as usize)
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes(*b))
                        .collect()
                };
                let _ = buffer.Unlock();
                samples
            };
            let mut time = time as f64 / TICKS;
            if let Some(from) = self.audio_from {
                // Drop what lies before the seek target.
                let channels = usize::from(info.channels);
                let early = ((from as f64 / TICKS - time) * f64::from(info.rate)).max(0.0) as usize;
                if early * channels >= samples.len() {
                    continue;
                }
                samples.drain(..early * channels);
                time += early as f64 / f64::from(info.rate);
                self.audio_from = None;
            }
            return Ok(Some(AudioChunk { time, samples }));
        }
    }

    fn seek(&mut self, time: f64) -> Result<(), MediaError> {
        let ticks = (time.max(0.0) * TICKS) as i64;
        // SAFETY: `GUID_NULL` selects 100 ns units, which go in a VT_I8 variant.
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(ticks))
                .map_err(|e| self.fail(e))?;
        }
        self.video_from = Some(ticks);
        self.audio_from = Some(ticks);
        Ok(())
    }
}
