//! Seekable byte view over progressive 128 KiB vault/IPC reads.
//!
//! Implements [`std::io::Read`] + [`std::io::Seek`] so demuxers (MP4) can pull
//! only the ranges they need. Never materializes the whole object and never
//! writes plaintext temps.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{Result, VaultError};
use crate::media::MediaItem;
use crate::media_cache::{MediaCache, RemoteBytes};
use crate::vault::VaultSession;
use crate::BufferedMediaSource;

/// Byte source used by progressive demux/decode.
pub trait ByteSource {
    fn len(&self) -> u64;
    fn read_at(&mut self, position: u64, out: &mut [u8]) -> Result<usize>;
}

/// [`ByteSource`] backed by [`BufferedMediaSource`] + vault/RAM decrypt.
pub struct CacheByteSource<'a, S: RemoteBytes> {
    vault: &'a VaultSession,
    cache: &'a mut MediaCache,
    remote: &'a mut S,
    buffered: BufferedMediaSource,
    cancel: Arc<AtomicBool>,
}

impl<'a, S: RemoteBytes> CacheByteSource<'a, S> {
    pub fn new(
        vault: &'a VaultSession,
        cache: &'a mut MediaCache,
        remote: &'a mut S,
        item: MediaItem,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        let mut buffered = BufferedMediaSource::new(item);
        buffered.set_read_ahead(true);
        buffered.set_ahead_chunks(2);
        Self {
            vault,
            cache,
            remote,
            buffered,
            cancel,
        }
    }

    pub fn item(&self) -> &MediaItem {
        self.buffered.item()
    }

    pub fn close(&self) {
        self.buffered.close();
        self.cancel.store(true, Ordering::Release);
    }
}

impl<'a, S: RemoteBytes> ByteSource for CacheByteSource<'a, S> {
    fn len(&self) -> u64 {
        self.buffered.item().size
    }

    fn read_at(&mut self, position: u64, out: &mut [u8]) -> Result<usize> {
        if self.cancel.load(Ordering::Acquire) || self.buffered.is_closed() {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        self.buffered
            .read_at(self.vault, self.cache, self.remote, position, out)
    }
}

/// In-memory [`ByteSource`] for tests / small fixtures (still no disk plaintext).
pub struct SliceByteSource<'a> {
    bytes: &'a [u8],
    cancel: Arc<AtomicBool>,
}

impl<'a> SliceByteSource<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_cancel(bytes: &'a [u8], cancel: Arc<AtomicBool>) -> Self {
        Self { bytes, cancel }
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }
}

impl<'a> ByteSource for SliceByteSource<'a> {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_at(&mut self, position: u64, out: &mut [u8]) -> Result<usize> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        if position >= self.bytes.len() as u64 {
            return Ok(0);
        }
        let start = position as usize;
        let n = out.len().min(self.bytes.len() - start);
        out[..n].copy_from_slice(&self.bytes[start..start + n]);
        Ok(n)
    }
}

/// Cursor over a [`ByteSource`] for demuxers that need `Read + Seek`.
pub struct ProgressiveIo<S: ByteSource> {
    source: S,
    pos: u64,
}

impl<S: ByteSource> ProgressiveIo<S> {
    pub fn new(source: S) -> Self {
        Self { source, pos: 0 }
    }

    pub fn source(&self) -> &S {
        &self.source
    }

    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    pub fn position(&self) -> u64 {
        self.pos
    }
}

impl<S: ByteSource> Read for ProgressiveIo<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = self
            .source
            .read_at(self.pos, buf)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
        self.pos = self.pos.saturating_add(n as u64);
        Ok(n)
    }
}

impl<S: ByteSource> Seek for ProgressiveIo<S> {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let size = self.source.len();
        let next = match style {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(n) => size as i64 + n,
            SeekFrom::Current(n) => self.pos as i64 + n,
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CHUNK_BYTES;

    #[test]
    fn progressive_io_reads_and_seeks_without_full_copy() {
        let mut payload = vec![0u8; CHUNK_BYTES as usize + 64];
        payload[0] = 9;
        payload[CHUNK_BYTES as usize] = 7;
        let mut io = ProgressiveIo::new(SliceByteSource::new(&payload));
        let mut head = [0u8; 1];
        assert_eq!(io.read(&mut head).unwrap(), 1);
        assert_eq!(head[0], 9);
        io.seek(SeekFrom::Start(CHUNK_BYTES as u64)).unwrap();
        let mut mid = [0u8; 1];
        assert_eq!(io.read(&mut mid).unwrap(), 1);
        assert_eq!(mid[0], 7);
    }

    #[test]
    fn cancel_rejects_further_reads() {
        let bytes = b"abcdefgh";
        let src = SliceByteSource::new(bytes);
        let flag = src.cancel_flag();
        let mut io = ProgressiveIo::new(src);
        flag.store(true, Ordering::Release);
        let mut out = [0u8; 2];
        assert!(io.read(&mut out).is_err());
    }
}
