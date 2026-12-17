//! HEVC (`hvc1` / `hev1` / …) via the OS decoder.
//!
//! Windows: Media Foundation over an in-memory `IStream` (no temp file, no sockets).
//! Linux: GStreamer `appsrc` over a RAM copy (the streaming thread cannot borrow the vault).
//! H.264 never enters this module.
//!
//! Open only decrypts a startup window (Android's initial playback lookahead) so the
//! first frame is not blocked on the rest of a long clip. Later windows are pulled
//! while playing so prefetch / connector redial can keep filling the vault.

use std::io::{Read, Seek};

use crate::error::VaultError;
use crate::CHUNK_BYTES;

/// Android `(playbackBatch * playbackReaders)` chunks — enough for a faststart
/// open without waiting on the remaining object.
pub(super) const OPEN_CHUNKS: u32 = 32;
pub(super) const OPEN_BYTES: u64 = OPEN_CHUNKS as u64 * CHUNK_BYTES as u64;
/// Pull another lookahead window when the in-memory prefix runs out.
pub(super) const REFILL_BYTES: u64 = OPEN_BYTES;

#[cfg(target_os = "linux")]
#[path = "gst.rs"]
pub(super) mod gst;
#[cfg(windows)]
#[path = "mf.rs"]
pub(super) mod mf;

pub(super) fn label(fourcc: [u8; 4]) -> String {
    if fourcc.iter().all(|b| b.is_ascii_graphic()) {
        String::from_utf8_lossy(&fourcc).into_owned()
    } else {
        format!(
            "{:02x}{:02x}{:02x}{:02x}",
            fourcc[0], fourcc[1], fourcc[2], fourcc[3]
        )
    }
}

fn backend_name() -> &'static str {
    if cfg!(windows) {
        "Windows Media Foundation"
    } else if cfg!(target_os = "linux") {
        "GStreamer"
    } else {
        "no system HEVC decoder"
    }
}

/// User-facing HEVC failure. Never the mp4 crate's "unsupported media type".
pub(super) fn decode_error(fourcc: [u8; 4], detail: &str) -> VaultError {
    let detail = detail.replace("unsupported media type", "unrecognized codec");
    VaultError::Catalog(format!(
        "HEVC ({}) could not be decoded with {}: {detail}",
        label(fourcc),
        backend_name()
    ))
}

pub(super) fn codec_missing(fourcc: [u8; 4], detail: &str) -> VaultError {
    let hint = if cfg!(windows) {
        "Install HEVC Video Extensions, then reopen this clip."
    } else if cfg!(target_os = "linux") {
        "Install gstreamer1.0-libav and gstreamer1.0-plugins-bad, then reopen this clip."
    } else {
        "This Gallery Lite build decodes HEVC on Windows (Media Foundation) and Linux (GStreamer)."
    };
    let detail = detail.replace("unsupported media type", "unrecognized codec");
    decode_error(
        fourcc,
        &format!("the OS HEVC decoder is missing or rejected this clip. {hint} {detail}"),
    )
}

#[cfg(windows)]
pub(super) struct Player<R: Read + Seek> {
    inner: mf::Backend<R>,
}

#[cfg(target_os = "linux")]
pub(super) struct Player<R: Read + Seek> {
    inner: gst::Backend<R>,
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) struct Player<R: Read + Seek> {
    _reader: std::marker::PhantomData<R>,
}

#[cfg(windows)]
impl<R: Read + Seek> Player<R> {
    pub(super) fn open(
        reader: R,
        size: u64,
        fourcc: [u8; 4],
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> crate::error::Result<Self> {
        Ok(Self {
            inner: mf::Backend::open(reader, size, fourcc, cancel)?,
        })
    }

    pub(super) fn duration_ms(&self) -> u64 {
        self.inner.duration_ms()
    }
    pub(super) fn width(&self) -> u32 {
        self.inner.width()
    }
    pub(super) fn height(&self) -> u32 {
        self.inner.height()
    }
    pub(super) fn sample_count(&self) -> u32 {
        self.inner.sample_count()
    }
    pub(super) fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
    pub(super) fn next_frame(&mut self) -> crate::error::Result<Option<super::VideoFrame>> {
        self.inner.next_frame()
    }
    pub(super) fn seek_ms(
        &mut self,
        target_ms: u64,
    ) -> crate::error::Result<Option<super::VideoFrame>> {
        self.inner.seek_ms(target_ms)
    }
}

#[cfg(target_os = "linux")]
impl<R: Read + Seek> Player<R> {
    pub(super) fn open(
        reader: R,
        size: u64,
        fourcc: [u8; 4],
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> crate::error::Result<Self> {
        Ok(Self {
            inner: gst::Backend::open(reader, size, fourcc, cancel)?,
        })
    }

    pub(super) fn duration_ms(&self) -> u64 {
        self.inner.duration_ms()
    }
    pub(super) fn width(&self) -> u32 {
        self.inner.width()
    }
    pub(super) fn height(&self) -> u32 {
        self.inner.height()
    }
    pub(super) fn sample_count(&self) -> u32 {
        self.inner.sample_count()
    }
    pub(super) fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
    pub(super) fn next_frame(&mut self) -> crate::error::Result<Option<super::VideoFrame>> {
        self.inner.next_frame()
    }
    pub(super) fn seek_ms(
        &mut self,
        target_ms: u64,
    ) -> crate::error::Result<Option<super::VideoFrame>> {
        self.inner.seek_ms(target_ms)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
impl<R: Read + Seek> Player<R> {
    pub(super) fn open(
        _reader: R,
        _size: u64,
        fourcc: [u8; 4],
        _cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> crate::error::Result<Self> {
        let _ = fourcc;
        Err(decode_error(
            fourcc,
            "this operating system build has no HEVC decoder",
        ))
    }

    pub(super) fn duration_ms(&self) -> u64 {
        0
    }
    pub(super) fn width(&self) -> u32 {
        0
    }
    pub(super) fn height(&self) -> u32 {
        0
    }
    pub(super) fn sample_count(&self) -> u32 {
        0
    }
    pub(super) fn is_cancelled(&self) -> bool {
        false
    }
    pub(super) fn next_frame(&mut self) -> crate::error::Result<Option<super::VideoFrame>> {
        Err(decode_error(*b"hevc", "HEVC playback is not available"))
    }
    pub(super) fn seek_ms(
        &mut self,
        _target_ms: u64,
    ) -> crate::error::Result<Option<super::VideoFrame>> {
        Err(decode_error(*b"hevc", "HEVC playback is not available"))
    }
}
