//! Progressive media reads aligned with Android Lite `BufferedMediaSource`.
//!
//! - [`Self::prepare`] waits for chunk 0 only (startup / extractor prime).
//! - [`Self::read_at`] fetches 128 KiB chunks on demand for seek/play.
//! - Never assembles the whole object unless the caller asks via repeated reads.
//! - [`Self::close`] cancels further work (viewer leave).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{Result, VaultError};
use crate::media::MediaItem;
use crate::media_cache::{MediaCache, RemoteBytes};
use crate::vault::VaultSession;
use crate::CHUNK_BYTES;

/// Soft bound for optional read-ahead after a demand read (Android batch ≈ 4..=8).
const DEFAULT_READ_AHEAD: u32 = 2;

/// Streaming decrypt-in-RAM source for one open viewer item.
pub struct BufferedMediaSource {
    item: MediaItem,
    closed: Arc<AtomicBool>,
    read_ahead: bool,
    ahead_chunks: u32,
}

impl BufferedMediaSource {
    pub fn new(item: MediaItem) -> Self {
        Self {
            item,
            closed: Arc::new(AtomicBool::new(false)),
            read_ahead: false,
            ahead_chunks: DEFAULT_READ_AHEAD,
        }
    }

    pub fn item(&self) -> &MediaItem {
        &self.item
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.closed)
    }

    pub fn set_read_ahead(&mut self, enabled: bool) {
        self.read_ahead = enabled;
    }

    pub fn set_ahead_chunks(&mut self, chunks: u32) {
        self.ahead_chunks = chunks.clamp(0, 8);
    }

    fn active(&self) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        Ok(())
    }

    /// Prime playback: ensure chunk 0 is in vault/RAM. Does **not** pull the rest.
    pub fn prepare<S: RemoteBytes>(
        &self,
        vault: &VaultSession,
        cache: &mut MediaCache,
        source: &mut S,
    ) -> Result<()> {
        self.active()?;
        if self.item.size == 0 || self.item.chunks() == 0 {
            return Ok(());
        }
        let _ = cache.chunk(vault, source, &self.item, 0)?;
        self.active()
    }

    /// MediaDataSource-style read. Pulls only the chunks covering `[position, position+out)`.
    pub fn read_at<S: RemoteBytes>(
        &self,
        vault: &VaultSession,
        cache: &mut MediaCache,
        source: &mut S,
        position: u64,
        out: &mut [u8],
    ) -> Result<usize> {
        self.active()?;
        if out.is_empty() {
            return Ok(0);
        }
        if position >= self.item.size {
            return Ok(0);
        }
        let n = cache.read_at(vault, source, &self.item, position, out)?;
        self.active()?;
        if self.read_ahead && n > 0 {
            let index = (position / u64::from(CHUNK_BYTES)) as u32;
            self.prefetch(vault, cache, source, index)?;
        }
        Ok(n)
    }

    fn prefetch<S: RemoteBytes>(
        &self,
        vault: &VaultSession,
        cache: &mut MediaCache,
        source: &mut S,
        index: u32,
    ) -> Result<()> {
        if self.ahead_chunks == 0 {
            return Ok(());
        }
        let end = self
            .item
            .chunks()
            .min(index.saturating_add(1).saturating_add(self.ahead_chunks));
        let start = index.saturating_add(1);
        if start >= end {
            return Ok(());
        }
        // Best-effort; ignore individual failures after cancel.
        for i in start..end {
            self.active()?;
            if cache.has_chunk(vault, &self.item, i) {
                continue;
            }
            let _ = cache.chunk(vault, source, &self.item, i)?;
        }
        Ok(())
    }

    /// Stop further fetches (viewer Back / leave).
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    struct CountingSource {
        chunks: HashMap<(String, u32), Vec<u8>>,
        fetched: Arc<Mutex<Vec<u32>>>,
    }

    impl RemoteBytes for CountingSource {
        fn max_range(&self) -> u32 {
            CHUNK_BYTES
        }

        fn thumbnail(&mut self, _item: &MediaItem) -> Result<Vec<u8>> {
            Err(VaultError::Catalog("no thumb".into()))
        }

        fn chunk(&mut self, item: &MediaItem, index: u32) -> Result<Vec<u8>> {
            self.fetched.lock().unwrap().push(index);
            self.chunks
                .get(&(item.cache_key(), index))
                .cloned()
                .ok_or_else(|| VaultError::Catalog("missing".into()))
        }
    }

    fn item(size: u64) -> MediaItem {
        MediaItem {
            id: 42,
            channel: 3,
            name: "clip.mp4".into(),
            mime: "video/mp4".into(),
            size,
            date: 0,
            width: 0,
            height: 0,
            duration: 10,
            revision: "r1".into(),
            content_key: String::new(),
        }
    }

    fn filled_source(media: &MediaItem) -> (CountingSource, Arc<Mutex<Vec<u32>>>) {
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let mut chunks = HashMap::new();
        for i in 0..media.chunks() {
            let len = media.chunk_len(i).unwrap() as usize;
            chunks.insert((media.cache_key(), i), vec![i as u8; len]);
        }
        (
            CountingSource {
                chunks,
                fetched: Arc::clone(&fetched),
            },
            fetched,
        )
    }

    #[test]
    fn prepare_fetches_only_chunk_zero() {
        let dir = std::env::temp_dir().join(format!("buf-prep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let media = item(CHUNK_BYTES as u64 * 5 + 100);
        let (mut source, fetched) = filled_source(&media);
        let mut cache = MediaCache::new();
        let buf = BufferedMediaSource::new(media);
        buf.prepare(&vault, &mut cache, &mut source).unwrap();
        assert_eq!(*fetched.lock().unwrap(), vec![0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_at_does_not_prefetch_entire_file() {
        let dir = std::env::temp_dir().join(format!("buf-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let media = item(CHUNK_BYTES as u64 * 8);
        let (mut source, fetched) = filled_source(&media);
        let mut cache = MediaCache::new();
        let mut buf = BufferedMediaSource::new(media.clone());
        buf.set_read_ahead(false);
        buf.prepare(&vault, &mut cache, &mut source).unwrap();
        fetched.lock().unwrap().clear();

        let pos = u64::from(CHUNK_BYTES) * 5 + 10;
        let mut out = [0u8; 32];
        let n = buf
            .read_at(&vault, &mut cache, &mut source, pos, &mut out)
            .unwrap();
        assert_eq!(n, 32);
        assert_eq!(out[0], 5);
        // Only the chunk covering the read — never 0..N.
        assert_eq!(*fetched.lock().unwrap(), vec![5]);
        assert!(fetched.lock().unwrap().len() < media.chunks() as usize);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn close_rejects_further_reads() {
        let dir = std::env::temp_dir().join(format!("buf-close-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let media = item(CHUNK_BYTES as u64 * 2);
        let (mut source, _) = filled_source(&media);
        let mut cache = MediaCache::new();
        let buf = BufferedMediaSource::new(media);
        buf.prepare(&vault, &mut cache, &mut source).unwrap();
        buf.close();
        let mut out = [0u8; 8];
        assert!(buf
            .read_at(&vault, &mut cache, &mut source, 0, &mut out)
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_ahead_fetches_bounded_neighbors_only() {
        let dir = std::env::temp_dir().join(format!("buf-ahead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let media = item(CHUNK_BYTES as u64 * 10);
        let (mut source, fetched) = filled_source(&media);
        let mut cache = MediaCache::new();
        let mut buf = BufferedMediaSource::new(media);
        buf.set_read_ahead(true);
        buf.set_ahead_chunks(2);
        buf.prepare(&vault, &mut cache, &mut source).unwrap();
        fetched.lock().unwrap().clear();
        let mut out = [0u8; 4];
        buf.read_at(&vault, &mut cache, &mut source, 0, &mut out)
            .unwrap();
        // Chunk 0 already cached from prepare → no re-fetch; ahead pulls 1 and 2.
        let got = fetched.lock().unwrap().clone();
        assert_eq!(got, vec![1, 2]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
