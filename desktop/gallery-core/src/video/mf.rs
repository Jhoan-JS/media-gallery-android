//! In-memory Media Foundation HEVC decode.
//!
//! The decrypted reader stays on the gallery thread. `IStream` reads it only
//! from that thread's RAM copy, never from a file. `MFStartup` is called with
//! `MFSTARTUP_NOSOCKET` so the source resolver cannot open a network URL.
//!
//! Open decrypts a startup window only. When that prefix ends, another window
//! is pulled from the progressive reader (prefetch / redial keep feeding it)
//! and the source reader is rebuilt so playback continues without a plaintext
//! temp or a full-object wait before the first picture.

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

use windows::core::{implement, Interface, GUID, HRESULT, PROPVARIANT};
use windows::Win32::Foundation::{
    E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, RPC_E_CHANGED_MODE, S_FALSE, S_OK, TRUE,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFByteStream, IMFMediaBuffer, IMFSample, IMFSourceReader, MFCreateAttributes,
    MFCreateMFByteStreamOnStream, MFCreateMediaType, MFCreateSourceReaderFromByteStream,
    MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_RGB32, MFSTARTUP_NOSOCKET,
    MF_BYTESTREAM_CONTENT_TYPE, MF_E_INVALIDMEDIATYPE, MF_E_NO_MORE_TYPES,
    MF_E_TOPO_CODEC_NOT_FOUND, MF_E_UNSUPPORTED_FORMAT, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MF_SOURCE_READER_DISABLE_DXVA,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, ISequentialStream_Impl, IStream, IStream_Impl,
    COINIT_MULTITHREADED, LOCKTYPE, STATFLAG, STATSTG, STGC, STGTY_STREAM, STREAM_SEEK,
    STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
};

use super::{codec_missing, decode_error, OPEN_BYTES, REFILL_BYTES};
use crate::error::{Result, VaultError};
use crate::image_decode::RgbaImage;
use crate::video::VideoFrame;

/// One Media Foundation session at a time. Startup/shutdown are process-refcounted
/// and two overlapping players would shut the session down under each other.
static MF_LOCK: Mutex<()> = Mutex::new(());

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const SOURCE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;
const HNS_PER_MS: i64 = 10_000;
/// Bound the first `ReadSample` so a truncated/odd prefix cannot spin the open spinner.
const FIRST_SAMPLE_WAIT: Duration = Duration::from_secs(8);

pub(super) struct Backend<R: Read + Seek> {
    // Drop order: source and byte stream, then the IStream that owns the plaintext.
    source: IMFSourceReader,
    _mf_stream: IMFByteStream,
    istream: IStream,
    plain: Arc<SharedPlain>,
    /// Progressive reader positioned after the bytes already in `plain`.
    tail: Option<R>,
    catalog_size: u64,
    // Held so Drop runs MFShutdown after the source reader is released.
    #[allow(dead_code)]
    session: MfSession,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: Arc<AtomicBool>,
    fourcc: [u8; 4],
    duration_ms: u64,
    width: u32,
    height: u32,
    last_pts_ms: u64,
    primed: Option<VideoFrame>,
    _lock: MutexGuard<'static, ()>,
}

struct SharedPlain {
    file: Mutex<MemFile>,
    len: AtomicU64,
}

struct MfSession {
    started: bool,
    com: bool,
}

impl Drop for MfSession {
    fn drop(&mut self) {
        unsafe {
            if self.started {
                let _ = MFShutdown();
            }
            if self.com {
                CoUninitialize();
            }
        }
    }
}

impl<R: Read + Seek> Backend<R> {
    pub(super) fn open(
        mut reader: R,
        size: u64,
        fourcc: [u8; 4],
        cancel: Arc<AtomicBool>,
    ) -> Result<Self> {
        if cancel.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        let lock = MF_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let session = startup(fourcc)?;
        // Media Foundation reads the byte stream on a worker thread. The vault
        // reader cannot move there, so decrypt a startup window on this thread.
        let bytes = read_prefix(&mut reader, size, OPEN_BYTES, fourcc, &cancel)?;
        let len = bytes.len() as u64;
        let last_error = Arc::new(Mutex::new(None));
        let plain = Arc::new(SharedPlain {
            file: Mutex::new(MemFile { bytes, pos: 0 }),
            len: AtomicU64::new(len),
        });
        let istream: IStream = VaultStream {
            input: StreamInput::Prefix(Arc::clone(&plain)),
            cancel: Arc::clone(&cancel),
            last_error: Arc::clone(&last_error),
        }
        .into();

        let opened = unsafe { open_reader(&istream, fourcc) };
        let (source, mf_stream, width, height, duration_ms) = match opened {
            Ok(parts) => parts,
            Err(err) => return Err(prefer_io(fourcc, &last_error, err)),
        };

        let mut backend = Self {
            source,
            _mf_stream: mf_stream,
            istream,
            plain,
            tail: Some(reader),
            catalog_size: size,
            session,
            last_error,
            cancel,
            fourcc,
            duration_ms,
            width,
            height,
            last_pts_ms: 0,
            primed: None,
            _lock: lock,
        };
        if len >= size {
            backend.tail = None;
        }
        let deadline = Instant::now() + FIRST_SAMPLE_WAIT;
        match backend.read_one_until(deadline) {
            Ok(Some(frame)) => {
                backend.width = frame.image.width;
                backend.height = frame.image.height;
                backend.last_pts_ms = frame.pts_ms;
                backend.primed = Some(frame);
                Ok(backend)
            }
            Ok(None) => Err(decode_error(
                fourcc,
                "the OS decoder returned no picture. Install HEVC Video Extensions if this clip is HEVC, then reopen it.",
            )),
            Err(err) => Err(err),
        }
    }

    pub(super) fn duration_ms(&self) -> u64 {
        self.duration_ms
    }
    pub(super) fn width(&self) -> u32 {
        self.width
    }
    pub(super) fn height(&self) -> u32 {
        self.height
    }
    pub(super) fn sample_count(&self) -> u32 {
        0
    }
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub(super) fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        if let Some(frame) = self.primed.take() {
            return Ok(Some(frame));
        }
        match self.read_one()? {
            Some(frame) => {
                self.last_pts_ms = frame.pts_ms;
                Ok(Some(frame))
            }
            None => {
                if self.extend_and_reopen()? {
                    match self.read_one()? {
                        Some(frame) => {
                            self.last_pts_ms = frame.pts_ms;
                            Ok(Some(frame))
                        }
                        None => Ok(None),
                    }
                } else {
                    Ok(None)
                }
            }
        }
    }

    pub(super) fn seek_ms(&mut self, target_ms: u64) -> Result<Option<VideoFrame>> {
        if self.is_cancelled() {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        self.primed = None;
        // Seek may land past the current prefix — pull windows until we cover it
        // or the progressive reader has nothing more.
        while self.plain_len() < self.catalog_size {
            if self.duration_ms > 0 && self.plain_len() > 0 {
                let approx = target_ms.saturating_mul(self.catalog_size) / self.duration_ms.max(1);
                if self.plain_len() >= approx.saturating_add(OPEN_BYTES / 4) {
                    break;
                }
            }
            if !self.extend_prefix(REFILL_BYTES)? {
                break;
            }
        }
        if self.plain_len() < self.catalog_size && self.tail.is_some() {
            // Rebuild so MF sees the grown byte stream before seeking.
            self.rebuild_source(0)?;
        }
        self.seek_source(target_ms)?;
        let mut last = None;
        loop {
            match self.read_one()? {
                Some(frame) => {
                    let done = frame.pts_ms >= target_ms;
                    self.last_pts_ms = frame.pts_ms;
                    last = Some(frame);
                    if done {
                        return Ok(last);
                    }
                }
                None => {
                    if self.extend_and_reopen()? {
                        continue;
                    }
                    return Ok(last);
                }
            }
        }
    }

    fn plain_len(&self) -> u64 {
        self.plain.len.load(Ordering::Acquire)
    }

    fn extend_and_reopen(&mut self) -> Result<bool> {
        if self.is_cancelled() {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        if !self.extend_prefix(REFILL_BYTES)? {
            return Ok(false);
        }
        self.rebuild_source(self.last_pts_ms)?;
        Ok(true)
    }

    fn extend_prefix(&mut self, budget: u64) -> Result<bool> {
        if self.tail.is_none() {
            return Ok(false);
        }
        let before = self.plain_len();
        if before >= self.catalog_size {
            self.tail = None;
            return Ok(false);
        }
        let catalog_size = self.catalog_size;
        let fourcc = self.fourcc;
        let cancel = Arc::clone(&self.cancel);
        let plain = Arc::clone(&self.plain);
        let reader = self.tail.as_mut().expect("tail checked");
        let added = append_prefix(reader, &plain, catalog_size, budget, fourcc, &cancel)?;
        if self.plain_len() >= self.catalog_size {
            self.tail = None;
        }
        Ok(added > 0)
    }

    fn rebuild_source(&mut self, from_ms: u64) -> Result<()> {
        clear_io(&self.last_error);
        let opened = unsafe { open_reader(&self.istream, self.fourcc) };
        let (source, mf_stream, width, height, duration_ms) = match opened {
            Ok(parts) => parts,
            Err(err) => return Err(prefer_io(self.fourcc, &self.last_error, err)),
        };
        // Assigning drops the previous source reader / byte stream first.
        self.source = source;
        self._mf_stream = mf_stream;
        if width > 0 {
            self.width = width;
        }
        if height > 0 {
            self.height = height;
        }
        if duration_ms > 0 {
            self.duration_ms = duration_ms;
        }
        if from_ms > 0 {
            self.seek_source(from_ms)?;
        }
        Ok(())
    }

    fn seek_source(&mut self, target_ms: u64) -> Result<()> {
        let hns = i64::try_from(target_ms.saturating_mul(HNS_PER_MS as u64)).unwrap_or(i64::MAX);
        let position = PROPVARIANT::from(hns);
        let time_format = GUID::from_u128(0);
        unsafe {
            self.source
                .SetCurrentPosition(&time_format, &position)
                .map_err(|err| map_mf(self.fourcc, err))?;
        }
        Ok(())
    }

    fn read_one_until(&mut self, deadline: Instant) -> Result<Option<VideoFrame>> {
        while Instant::now() < deadline {
            if self.is_cancelled() {
                return Err(VaultError::Catalog("viewer closed".into()));
            }
            match self.try_read_sample()? {
                ReadOutcome::Frame(frame) => return Ok(Some(frame)),
                ReadOutcome::Eos => return Ok(None),
                ReadOutcome::Retry => continue,
            }
        }
        Err(decode_error(
            self.fourcc,
            "timed out waiting for the first decoded picture",
        ))
    }

    fn read_one(&mut self) -> Result<Option<VideoFrame>> {
        for _ in 0..32 {
            match self.try_read_sample()? {
                ReadOutcome::Frame(frame) => return Ok(Some(frame)),
                ReadOutcome::Eos => return Ok(None),
                ReadOutcome::Retry => continue,
            }
        }
        Err(decode_error(
            self.fourcc,
            "Media Foundation did not produce a picture",
        ))
    }

    fn try_read_sample(&mut self) -> Result<ReadOutcome> {
        if self.is_cancelled() {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        clear_io(&self.last_error);
        let mut flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample: Option<IMFSample> = None;
        let read = unsafe {
            self.source.ReadSample(
                VIDEO,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )
        };
        if let Err(err) = read {
            return Err(prefer_io(
                self.fourcc,
                &self.last_error,
                map_mf(self.fourcc, err),
            ));
        }
        if let Some(msg) = take_io(&self.last_error) {
            return Err(promote(self.fourcc, msg));
        }
        let eos = flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0;
        let failed = flags & (MF_SOURCE_READERF_ERROR.0 as u32) != 0;
        if failed {
            return Err(decode_error(
                self.fourcc,
                "Media Foundation reported a stream error while decoding",
            ));
        }
        let Some(sample) = sample else {
            if eos {
                return Ok(ReadOutcome::Eos);
            }
            // Stream tick or a media-type change with no picture yet.
            return Ok(ReadOutcome::Retry);
        };
        let pts_ms = if timestamp <= 0 {
            0
        } else {
            (timestamp / HNS_PER_MS) as u64
        };
        let (width, height) =
            unsafe { frame_size(&self.source).unwrap_or((self.width, self.height)) };
        if width == 0 || height == 0 {
            return Err(decode_error(
                self.fourcc,
                "Media Foundation decoded a frame with no picture size",
            ));
        }
        let image = unsafe { sample_rgba(&sample, &self.source, width, height, self.fourcc)? };
        self.width = image.width;
        self.height = image.height;
        Ok(ReadOutcome::Frame(VideoFrame { image, pts_ms }))
    }
}

enum ReadOutcome {
    Frame(VideoFrame),
    Eos,
    Retry,
}

fn startup(fourcc: [u8; 4]) -> Result<MfSession> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(decode_error(
                fourcc,
                &format!(
                    "COM could not start on the gallery thread (0x{:08X})",
                    hr.0 as u32
                ),
            ));
        }
        let com = hr.is_ok();
        if let Err(err) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
            if com {
                CoUninitialize();
            }
            return Err(map_mf(fourcc, err));
        }
        Ok(MfSession { started: true, com })
    }
}

unsafe fn open_reader(
    istream: &IStream,
    fourcc: [u8; 4],
) -> Result<(IMFSourceReader, IMFByteStream, u32, u32, u64)> {
    let mf_stream = MFCreateMFByteStreamOnStream(istream).map_err(|err| map_mf(fourcc, err))?;
    if let Ok(attrs) = mf_stream.cast::<IMFAttributes>() {
        let _ = attrs.SetString(&MF_BYTESTREAM_CONTENT_TYPE, windows::core::w!("video/mp4"));
    }

    let mut attributes = None;
    MFCreateAttributes(&mut attributes, 2).map_err(|err| map_mf(fourcc, err))?;
    let attributes = attributes.ok_or_else(|| {
        decode_error(
            fourcc,
            "Media Foundation could not create source attributes",
        )
    })?;
    // Software frames in system memory. A GPU texture cannot be copied without
    // sending the picture through a device we do not own.
    attributes
        .SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 1)
        .map_err(|err| map_mf(fourcc, err))?;
    attributes
        .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
        .map_err(|err| map_mf(fourcc, err))?;

    let source = MFCreateSourceReaderFromByteStream(&mf_stream, &attributes)
        .map_err(|err| map_mf(fourcc, err))?;
    source
        .SetStreamSelection(all_streams(), FALSE)
        .map_err(|err| map_mf(fourcc, err))?;
    source
        .SetStreamSelection(VIDEO, TRUE)
        .map_err(|err| map_mf(fourcc, err))?;

    let out_type = MFCreateMediaType().map_err(|err| map_mf(fourcc, err))?;
    out_type
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|err| map_mf(fourcc, err))?;
    out_type
        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
        .map_err(|err| map_mf(fourcc, err))?;
    source
        .SetCurrentMediaType(VIDEO, None, &out_type)
        .map_err(|err| map_mf(fourcc, err))?;

    let (width, height) = frame_size(&source).unwrap_or((0, 0));
    let duration_ms = duration_of(&source);
    Ok((source, mf_stream, width, height, duration_ms))
}

fn all_streams() -> u32 {
    (-2i32) as u32
}

unsafe fn frame_size(source: &IMFSourceReader) -> Result<(u32, u32)> {
    let media_type = source
        .GetCurrentMediaType(VIDEO)
        .map_err(|err| decode_error(*b"hevc", &format!("Media Foundation media type: {err}")))?;
    let packed = media_type
        .GetUINT64(&MF_MT_FRAME_SIZE)
        .map_err(|err| decode_error(*b"hevc", &format!("Media Foundation frame size: {err}")))?;
    let width = (packed >> 32) as u32;
    let height = (packed & 0xFFFF_FFFF) as u32;
    Ok((width, height))
}

unsafe fn duration_of(source: &IMFSourceReader) -> u64 {
    let Ok(value) = source.GetPresentationAttribute(SOURCE, &MF_PD_DURATION) else {
        return 0;
    };
    let hns = u64::try_from(&value)
        .ok()
        .or_else(|| i64::try_from(&value).ok().map(|n| n.max(0) as u64))
        .unwrap_or(0);
    hns / (HNS_PER_MS as u64)
}

unsafe fn sample_rgba(
    sample: &IMFSample,
    source: &IMFSourceReader,
    width: u32,
    height: u32,
    fourcc: [u8; 4],
) -> Result<RgbaImage> {
    let buffer = sample
        .ConvertToContiguousBuffer()
        .map_err(|err| map_mf(fourcc, err))?;
    let mut ptr = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    buffer
        .Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len))
        .map_err(|err| map_mf(fourcc, err))?;
    let _unlock = Unlock(&buffer);
    if ptr.is_null() || cur_len == 0 {
        return Err(decode_error(
            fourcc,
            "Media Foundation returned an empty frame",
        ));
    }
    let src = std::slice::from_raw_parts(ptr, cur_len as usize);
    let stride = source
        .GetCurrentMediaType(VIDEO)
        .ok()
        .and_then(|mt| mt.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok())
        .map(|bits| bits as i32)
        .filter(|stride| *stride != 0)
        .unwrap_or((width.saturating_mul(4)) as i32);
    bgra_to_rgba(src, width, height, stride, fourcc)
}

struct Unlock<'a>(&'a IMFMediaBuffer);
impl Drop for Unlock<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Unlock();
        }
    }
}

fn bgra_to_rgba(
    src: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    fourcc: [u8; 4],
) -> Result<RgbaImage> {
    let row_bytes = width as usize * 4;
    let abs_stride = stride.unsigned_abs() as usize;
    if abs_stride < row_bytes || height == 0 {
        return Err(decode_error(
            fourcc,
            "Media Foundation frame stride is smaller than the picture",
        ));
    }
    let need = abs_stride.saturating_mul(height as usize);
    if src.len() < need {
        return Err(decode_error(
            fourcc,
            "Media Foundation frame is shorter than its picture size",
        ));
    }
    let mut pixels = vec![0u8; row_bytes * height as usize];
    for y in 0..height as usize {
        let src_y = if stride >= 0 {
            y
        } else {
            height as usize - 1 - y
        };
        let row = &src[src_y * abs_stride..src_y * abs_stride + row_bytes];
        let dst = &mut pixels[y * row_bytes..(y + 1) * row_bytes];
        for (pix, bgra) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
            pix[0] = bgra[2];
            pix[1] = bgra[1];
            pix[2] = bgra[0];
            pix[3] = 255;
        }
    }
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

fn map_mf(fourcc: [u8; 4], err: windows::core::Error) -> VaultError {
    let code = err.code();
    let text = format!("{err} (0x{:08X})", code.0 as u32);
    if code == MF_E_TOPO_CODEC_NOT_FOUND
        || code == MF_E_NO_MORE_TYPES
        || code == MF_E_UNSUPPORTED_FORMAT
        || code == MF_E_INVALIDMEDIATYPE
        || code == HRESULT(0x8007_007E_u32 as i32)
    {
        codec_missing(fourcc, &text)
    } else {
        decode_error(fourcc, &text)
    }
}

fn prefer_io(fourcc: [u8; 4], slot: &Mutex<Option<String>>, fallback: VaultError) -> VaultError {
    match take_io(slot) {
        Some(msg) => promote(fourcc, msg),
        None => fallback,
    }
}

fn promote(fourcc: [u8; 4], msg: String) -> VaultError {
    if msg.contains("viewer closed") {
        VaultError::Catalog("viewer closed".into())
    } else {
        decode_error(fourcc, &msg)
    }
}

fn clear_io(slot: &Mutex<Option<String>>) {
    if let Ok(mut guard) = slot.lock() {
        *guard = None;
    }
}

fn take_io(slot: &Mutex<Option<String>>) -> Option<String> {
    slot.lock().ok().and_then(|mut guard| guard.take())
}

/// Decrypt at most `budget` bytes (or until a hole / EOF). Never waits on the
/// rest of a long object before the OS decoder can see a faststart prefix.
fn read_prefix<R: Read + Seek>(
    reader: &mut R,
    catalog_size: u64,
    budget: u64,
    fourcc: [u8; 4],
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|err| decode_error(fourcc, &format!("could not rewind the clip ({err})")))?;
    let limit = catalog_size.min(budget);
    let cap = usize::try_from(limit)
        .map_err(|_| decode_error(fourcc, "the clip is too large to decrypt into memory"))?;
    let mut bytes = Vec::new();
    bytes.try_reserve(cap).map_err(|_| {
        decode_error(
            fourcc,
            "not enough memory to decrypt this clip. It stays encrypted on disk.",
        )
    })?;
    pull_into(reader, &mut bytes, limit, fourcc, cancel)?;
    if !has_ftyp(&bytes) {
        let got = bytes.len();
        bytes.zeroize();
        return Err(decode_error(
            fourcc,
            &format!("decrypted {got} of {catalog_size} bytes and the prefix is not an MP4"),
        ));
    }
    Ok(bytes)
}

fn append_prefix<R: Read + Seek>(
    reader: &mut R,
    plain: &SharedPlain,
    catalog_size: u64,
    budget: u64,
    fourcc: [u8; 4],
    cancel: &AtomicBool,
) -> Result<u64> {
    let mut file = plain
        .file
        .lock()
        .map_err(|_| decode_error(fourcc, "decrypted clip lock was poisoned"))?;
    let before = file.bytes.len() as u64;
    if before >= catalog_size {
        return Ok(0);
    }
    let limit = before.saturating_add(budget).min(catalog_size);
    pull_into(reader, &mut file.bytes, limit, fourcc, cancel)?;
    let after = file.bytes.len() as u64;
    plain.len.store(after, Ordering::Release);
    Ok(after.saturating_sub(before))
}

fn pull_into<R: Read>(
    reader: &mut R,
    bytes: &mut Vec<u8>,
    limit: u64,
    fourcc: [u8; 4],
    cancel: &AtomicBool,
) -> Result<()> {
    let mut tmp = [0u8; 128 * 1024];
    while (bytes.len() as u64) < limit {
        if cancel.load(Ordering::Acquire) {
            bytes.zeroize();
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        let room = (limit as usize).saturating_sub(bytes.len());
        if room == 0 {
            break;
        }
        let chunk = room.min(tmp.len());
        let n = match reader.read(&mut tmp[..chunk]) {
            Ok(n) => n,
            Err(err) => {
                if cancel.load(Ordering::Acquire) || err.to_string().contains("viewer closed") {
                    bytes.zeroize();
                    return Err(VaultError::Catalog("viewer closed".into()));
                }
                // Later chunks may still be on the phone. A faststart prefix
                // still has moov and the opening pictures.
                if has_ftyp(bytes) {
                    break;
                }
                let got = bytes.len();
                bytes.zeroize();
                return Err(decode_error(
                    fourcc,
                    &format!("decrypt read failed ({err}); decrypted {got} bytes"),
                ));
            }
        };
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&tmp[..n]);
    }
    Ok(())
}

fn has_ftyp(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && (bytes[4..8] == *b"ftyp"
            || bytes[..bytes.len().min(64)]
                .windows(4)
                .any(|w| w == b"ftyp"))
}

struct MemFile {
    bytes: Vec<u8>,
    pos: u64,
}

impl Drop for MemFile {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

/// Decrypted MP4 kept in RAM. Media Foundation may read it from a worker thread.
#[implement(IStream)]
struct VaultStream {
    input: StreamInput,
    cancel: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
}

trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

enum StreamInput {
    Prefix(Arc<SharedPlain>),
    Source {
        reader: Mutex<Box<dyn ReadSeek>>,
        length: u64,
    },
}

impl StreamInput {
    fn length(&self) -> u64 {
        match self {
            Self::Prefix(plain) => plain.len.load(Ordering::Acquire),
            Self::Source { length, .. } => *length,
        }
    }
}

impl VaultStream {
    fn fail(&self, message: String) -> HRESULT {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = Some(message);
        }
        E_FAIL
    }
}

impl ISequentialStream_Impl for VaultStream_Impl {
    fn Read(&self, pv: *mut core::ffi::c_void, cb: u32, pcbread: *mut u32) -> HRESULT {
        let stream = &self.this;
        if stream.cancel.load(Ordering::Acquire) {
            return stream.fail("viewer closed".into());
        }
        if pv.is_null() {
            return E_POINTER;
        }
        if cb == 0 {
            if !pcbread.is_null() {
                unsafe { *pcbread = 0 };
            }
            return S_OK;
        }
        let requested = cb as usize;
        let count = match &stream.input {
            StreamInput::Prefix(plain) => {
                let Ok(mut file) = plain.file.lock() else {
                    return stream.fail("decrypted clip lock was poisoned".into());
                };
                let len = stream.input.length().min(file.bytes.len() as u64);
                let start = file.pos.min(len) as usize;
                let want = requested.min(len as usize - start);
                unsafe {
                    std::ptr::copy_nonoverlapping(file.bytes[start..].as_ptr(), pv.cast(), want)
                };
                file.pos += want as u64;
                want
            }
            StreamInput::Source { reader, .. } => {
                let Ok(mut reader) = reader.lock() else {
                    return stream.fail("media reader lock was poisoned".into());
                };
                // IStream's destination can be uninitialized COM memory. Read into
                // an initialized buffer, then copy only the bytes that arrived.
                let mut scratch =
                    Zeroizing::new(vec![0; requested.min(crate::CHUNK_BYTES as usize)]);
                let mut count = 0;
                while count < requested && !stream.cancel.load(Ordering::Acquire) {
                    let want = scratch.len().min(requested - count);
                    match reader.read(&mut scratch[..want]) {
                        Ok(0) => break,
                        Ok(n) => {
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    scratch.as_ptr(),
                                    pv.cast::<u8>().add(count),
                                    n,
                                )
                            };
                            count += n;
                        }
                        Err(err) => return stream.fail(err.to_string()),
                    }
                }
                if stream.cancel.load(Ordering::Acquire) {
                    return stream.fail("viewer closed".into());
                }
                count
            }
        };
        if !pcbread.is_null() {
            unsafe { *pcbread = count as u32 };
        }
        if count == requested {
            S_OK
        } else {
            S_FALSE
        }
    }

    fn Write(&self, _pv: *const core::ffi::c_void, _cb: u32, _pcbwritten: *mut u32) -> HRESULT {
        E_NOTIMPL
    }
}

impl IStream_Impl for VaultStream_Impl {
    fn Seek(
        &self,
        dlibmove: i64,
        dworigin: STREAM_SEEK,
        plibnewposition: *mut u64,
    ) -> windows::core::Result<()> {
        let stream = &self.this;
        let next = match &stream.input {
            StreamInput::Prefix(plain) => {
                let Ok(mut file) = plain.file.lock() else {
                    return Err(E_FAIL.into());
                };
                let len = stream.input.length();
                let base = if dworigin == STREAM_SEEK_SET {
                    0
                } else if dworigin == STREAM_SEEK_CUR {
                    i128::from(file.pos)
                } else if dworigin == STREAM_SEEK_END {
                    i128::from(len)
                } else {
                    return Err(E_INVALIDARG.into());
                };
                let next = u64::try_from(base + i128::from(dlibmove))
                    .map_err(|_| windows::core::Error::from(E_INVALIDARG))?
                    .min(len);
                file.pos = next;
                next
            }
            StreamInput::Source { reader, .. } => {
                let from = if dworigin == STREAM_SEEK_SET {
                    SeekFrom::Start(
                        u64::try_from(dlibmove)
                            .map_err(|_| windows::core::Error::from(E_INVALIDARG))?,
                    )
                } else if dworigin == STREAM_SEEK_CUR {
                    SeekFrom::Current(dlibmove)
                } else if dworigin == STREAM_SEEK_END {
                    SeekFrom::End(dlibmove)
                } else {
                    return Err(E_INVALIDARG.into());
                };
                let mut reader = reader
                    .lock()
                    .map_err(|_| windows::core::Error::from(E_FAIL))?;
                reader
                    .seek(from)
                    .map_err(|err| windows::core::Error::from(stream.fail(err.to_string())))?
            }
        };
        if !plibnewposition.is_null() {
            unsafe { *plibnewposition = next };
        }
        Ok(())
    }

    fn SetSize(&self, _libnewsize: u64) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn CopyTo(
        &self,
        _pstm: Option<&IStream>,
        _cb: u64,
        _pcbread: *mut u64,
        _pcbwritten: *mut u64,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _grfcommitflags: &STGC) -> windows::core::Result<()> {
        Ok(())
    }

    fn Revert(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn LockRegion(
        &self,
        _liboffset: u64,
        _cb: u64,
        _dwlocktype: &LOCKTYPE,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnlockRegion(
        &self,
        _liboffset: u64,
        _cb: u64,
        _dwlocktype: u32,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Stat(&self, pstatstg: *mut STATSTG, _grfstatflag: &STATFLAG) -> windows::core::Result<()> {
        if pstatstg.is_null() {
            return Err(E_POINTER.into());
        }
        let len = self.this.input.length();
        unsafe {
            *pstatstg = STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: len,
                ..STATSTG::default()
            };
        }
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

#[path = "mf_playback.rs"]
mod playback;
pub(in crate::video) use playback::Native;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn read_prefix_stops_at_startup_window() {
        let mut data = vec![0u8; (OPEN_BYTES as usize) * 3];
        data[4..8].copy_from_slice(b"ftyp");
        data[8..12].copy_from_slice(b"isom");
        let cancel = AtomicBool::new(false);
        let mut cursor = Cursor::new(data);
        let catalog = (OPEN_BYTES * 3) as u64;
        let out = read_prefix(&mut cursor, catalog, OPEN_BYTES, *b"hvc1", &cancel)
            .expect("prefix");
        assert_eq!(out.len() as u64, OPEN_BYTES, "must not ingest the whole object");
        assert_eq!(
            cursor.position(),
            OPEN_BYTES,
            "reader must stay parked for refill"
        );
    }

    #[test]
    fn read_prefix_keeps_available_short_object() {
        let mut data = vec![0u8; 64 * 1024];
        data[4..8].copy_from_slice(b"ftyp");
        data[8..12].copy_from_slice(b"isom");
        let cancel = AtomicBool::new(false);
        let out = read_prefix(
            &mut Cursor::new(data.clone()),
            data.len() as u64,
            OPEN_BYTES,
            *b"hvc1",
            &cancel,
        )
        .expect("short");
        assert_eq!(out.len(), data.len());
    }

    #[test]
    fn media_foundation_decodes_h264_fixture_in_memory() {
        // Proves the in-memory stream reaches a system decoder. Production
        // H.264 stays on OpenH264; this only exercises the byte stream.
        let bytes = include_bytes!("../testdata_tiny.mp4");
        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = Backend::open(
            Cursor::new(&bytes[..]),
            bytes.len() as u64,
            *b"avc1",
            cancel,
        )
        .expect("media foundation h264");
        let frame = player.next_frame().unwrap().expect("frame");
        assert!(frame.image.width >= 16, "{}", frame.image.width);
        assert!(frame.image.height >= 16, "{}", frame.image.height);
        assert_eq!(
            frame.image.pixels.len(),
            frame.image.width as usize * frame.image.height as usize * 4
        );
        assert!(frame.image.pixels.iter().any(|b| *b != 0));
    }

    #[test]
    fn media_foundation_refills_after_startup_window() {
        // Force a tiny open window so the demo fixture must refill to finish.
        let bytes = include_bytes!("../testdata_demo.mp4");
        assert!(
            (bytes.len() as u64) > 64 * 1024,
            "demo fixture must exceed the test window"
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let mut reader = Cursor::new(&bytes[..]);
        let prefix = read_prefix(&mut reader, bytes.len() as u64, 64 * 1024, *b"avc1", &cancel)
            .expect("prefix");
        assert_eq!(prefix.len(), 64 * 1024);

        let lock = MF_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let session = startup(*b"avc1").expect("mf");
        let last_error = Arc::new(Mutex::new(None));
        let plain = Arc::new(SharedPlain {
            file: Mutex::new(MemFile {
                bytes: prefix,
                pos: 0,
            }),
            len: AtomicU64::new(64 * 1024),
        });
        let istream: IStream = VaultStream {
            input: StreamInput::Prefix(Arc::clone(&plain)),
            cancel: Arc::clone(&cancel),
            last_error: Arc::clone(&last_error),
        }
        .into();
        let (source, mf_stream, width, height, duration_ms) =
            unsafe { open_reader(&istream, *b"avc1") }.expect("reader");
        let mut backend = Backend {
            source,
            _mf_stream: mf_stream,
            istream,
            plain,
            tail: Some(reader),
            catalog_size: bytes.len() as u64,
            session,
            last_error,
            cancel,
            fourcc: *b"avc1",
            duration_ms,
            width,
            height,
            last_pts_ms: 0,
            primed: None,
            _lock: lock,
        };
        let first = backend
            .read_one_until(Instant::now() + FIRST_SAMPLE_WAIT)
            .expect("first")
            .expect("frame");
        backend.last_pts_ms = first.pts_ms;
        backend.primed = Some(first);

        let mut frames = 0u32;
        let mut saw_refill = false;
        let start_len = backend.plain_len();
        while let Ok(Some(_)) = backend.next_frame() {
            frames += 1;
            if backend.plain_len() > start_len {
                saw_refill = true;
            }
            if frames > 120 {
                break;
            }
        }
        assert!(frames >= 2, "expected continued decode, got {frames}");
        assert!(
            saw_refill || backend.plain_len() >= bytes.len() as u64,
            "prefix must grow via refill while playing"
        );
    }
}
