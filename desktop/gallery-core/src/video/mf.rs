//! In-memory Media Foundation HEVC decode.
//!
//! The decrypted reader stays on the gallery thread. `IStream` reads it only
//! from that thread, into RAM, and never into a file. `MFStartup` is called
//! with `MFSTARTUP_NOSOCKET` so the source resolver cannot open a network URL.

use std::io::{Read, Seek, SeekFrom};
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use zeroize::Zeroize;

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

use super::{codec_missing, decode_error};
use crate::error::{Result, VaultError};
use crate::image_decode::RgbaImage;
use crate::video::VideoFrame;

/// One Media Foundation session at a time. Startup/shutdown are process-refcounted
/// and two overlapping players would shut the session down under each other.
static MF_LOCK: Mutex<()> = Mutex::new(());

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const SOURCE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;
const HNS_PER_MS: i64 = 10_000;

pub(super) struct Backend<R: Read + Seek> {
    // Drop order: source and byte stream, then the IStream that owns the plaintext.
    source: IMFSourceReader,
    _mf_stream: IMFByteStream,
    _istream: IStream,
    // Held so Drop runs MFShutdown after the source reader is released.
    #[allow(dead_code)]
    session: MfSession,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: Arc<AtomicBool>,
    fourcc: [u8; 4],
    duration_ms: u64,
    width: u32,
    height: u32,
    primed: Option<VideoFrame>,
    _reader: PhantomData<R>,
    _lock: MutexGuard<'static, ()>,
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
        reader: R,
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
        // reader cannot move there, so decrypt the clip on this thread first.
        let bytes = read_plaintext(reader, size, fourcc, &cancel)?;
        let len = bytes.len() as u64;
        let last_error = Arc::new(Mutex::new(None));
        let istream: IStream = VaultStream {
            file: Mutex::new(MemFile { bytes, pos: 0 }),
            len,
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
            _istream: istream,
            session,
            last_error,
            cancel,
            fourcc,
            duration_ms,
            width,
            height,
            primed: None,
            _reader: PhantomData,
            _lock: lock,
        };
        match backend.read_one() {
            Ok(Some(frame)) => {
                backend.width = frame.image.width;
                backend.height = frame.image.height;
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
        self.read_one()
    }

    pub(super) fn seek_ms(&mut self, target_ms: u64) -> Result<Option<VideoFrame>> {
        if self.is_cancelled() {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        self.primed = None;
        let hns = i64::try_from(target_ms.saturating_mul(HNS_PER_MS as u64)).unwrap_or(i64::MAX);
        let position = PROPVARIANT::from(hns);
        let time_format = GUID::from_u128(0);
        unsafe {
            self.source
                .SetCurrentPosition(&time_format, &position)
                .map_err(|err| map_mf(self.fourcc, err))?;
        }
        let mut last = None;
        loop {
            match self.read_one()? {
                Some(frame) => {
                    let done = frame.pts_ms >= target_ms;
                    last = Some(frame);
                    if done {
                        return Ok(last);
                    }
                }
                None => return Ok(last),
            }
        }
    }

    fn read_one(&mut self) -> Result<Option<VideoFrame>> {
        for _ in 0..32 {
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
                    return Ok(None);
                }
                // Stream tick or a media-type change with no picture yet.
                continue;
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
            return Ok(Some(VideoFrame { image, pts_ms }));
        }
        Err(decode_error(
            self.fourcc,
            "Media Foundation did not produce a picture",
        ))
    }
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

fn read_plaintext<R: Read + Seek>(
    mut reader: R,
    size: u64,
    fourcc: [u8; 4],
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|err| decode_error(fourcc, &format!("could not rewind the clip ({err})")))?;
    let len = usize::try_from(size)
        .map_err(|_| decode_error(fourcc, "the clip is too large to decrypt into memory"))?;
    let mut bytes = Vec::new();
    bytes.try_reserve(len).map_err(|_| {
        decode_error(
            fourcc,
            "not enough memory to decrypt this clip. It stays encrypted on disk.",
        )
    })?;
    let mut tmp = [0u8; 128 * 1024];
    while (bytes.len() as u64) < size {
        if cancel.load(Ordering::Acquire) {
            bytes.zeroize();
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        let n = match reader.read(&mut tmp) {
            Ok(n) => n,
            Err(err) => {
                if cancel.load(Ordering::Acquire) || err.to_string().contains("viewer closed") {
                    bytes.zeroize();
                    return Err(VaultError::Catalog("viewer closed".into()));
                }
                // Later chunks may still be on the phone. A faststart prefix
                // still has moov and the opening pictures.
                if has_ftyp(&bytes) {
                    break;
                }
                let got = bytes.len();
                bytes.zeroize();
                return Err(decode_error(
                    fourcc,
                    &format!("decrypt read failed ({err}); decrypted {got} of {size} bytes"),
                ));
            }
        };
        if n == 0 {
            break;
        }
        let room = len.saturating_sub(bytes.len());
        bytes.extend_from_slice(&tmp[..n.min(room)]);
    }
    if !has_ftyp(&bytes) {
        let got = bytes.len();
        bytes.zeroize();
        return Err(decode_error(
            fourcc,
            &format!("decrypted {got} of {size} bytes and the prefix is not an MP4"),
        ));
    }
    Ok(bytes)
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
    file: Mutex<MemFile>,
    len: u64,
    cancel: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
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
        let Ok(mut file) = stream.file.lock() else {
            return stream.fail("decrypted clip lock was poisoned".into());
        };
        let pos = file.pos;
        if pos >= stream.len || cb == 0 {
            if !pcbread.is_null() {
                unsafe { *pcbread = 0 };
            }
            return S_FALSE;
        }
        let want = u64::from(cb).min(stream.len - pos) as usize;
        let start = pos as usize;
        let end = start + want;
        if end > file.bytes.len() {
            return stream.fail("read past the decrypted clip".into());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(file.bytes[start..end].as_ptr(), pv as *mut u8, want);
        }
        file.pos = pos + want as u64;
        if !pcbread.is_null() {
            unsafe { *pcbread = want as u32 };
        }
        S_OK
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
        let Ok(mut file) = stream.file.lock() else {
            return Err(E_FAIL.into());
        };
        let base = if dworigin == STREAM_SEEK_SET {
            0i128
        } else if dworigin == STREAM_SEEK_CUR {
            file.pos as i128
        } else if dworigin == STREAM_SEEK_END {
            stream.len as i128
        } else {
            return Err(E_INVALIDARG.into());
        };
        let next = base.saturating_add(dlibmove as i128);
        if next < 0 {
            return Err(E_INVALIDARG.into());
        }
        let next = (next as u64).min(stream.len);
        file.pos = next;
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
        unsafe {
            *pstatstg = STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: self.this.len,
                ..STATSTG::default()
            };
        }
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_foundation_decodes_h264_fixture_in_memory() {
        // Proves the in-memory stream reaches a system decoder. Production
        // H.264 stays on OpenH264; this only exercises the byte stream.
        let bytes = include_bytes!("../testdata_tiny.mp4");
        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = Backend::open(
            std::io::Cursor::new(&bytes[..]),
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
}
