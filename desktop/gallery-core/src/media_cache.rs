//! Lite `MediaCache` semantics: thumb + aligned 128 KiB chunks, RAM LRU, vault ciphertext.
//!
//! Decrypt happens **in RAM** only. Ciphertext may use `.part` rename under `chunks/`;
//! plaintext is never written to a temp file.

use std::collections::{HashMap, VecDeque};

use crate::error::{Result, VaultError};
use crate::media::MediaItem;
use crate::vault::VaultSession;
use crate::CHUNK_BYTES;

/// Soft RAM budget for decoded chunk bytes (Android uses ~4 MiB for `decoded`).
const DECODED_BUDGET: usize = 4 * 1024 * 1024;
/// Soft RAM budget for thumb JPEG/PNG bytes kept as previews.
const PREVIEW_BUDGET: usize = 2 * 1024 * 1024;

/// Fetches untrusted bytes from a connector (IPC) or a test double.
///
/// Implementations must honor protocol-2 alignment: offsets multiples of
/// [`CHUNK_BYTES`], lengths ≤ negotiated `max_range`, and include `revision`.
pub trait RemoteBytes {
    /// Negotiated max range length (bytes). Hex IPC uses one 128 KiB block.
    fn max_range(&self) -> u32;

    fn thumbnail(&mut self, item: &MediaItem) -> Result<Vec<u8>>;

    /// Single aligned chunk at `index` (length = [`MediaItem::chunk_len`]).
    fn chunk(&mut self, item: &MediaItem, index: u32) -> Result<Vec<u8>>;

    /// Multi-chunk range starting at chunk `first` for `count` chunks (1..=8).
    ///
    /// Default walks [`Self::chunk`] one-by-one; connectors that speak protocol-2
    /// stream ranges should override for fewer round-trips.
    fn range_blocks(
        &mut self,
        item: &MediaItem,
        first: u32,
        count: u32,
    ) -> Result<Vec<(u32, Vec<u8>)>> {
        if count < 1 || count > 8 {
            return Err(VaultError::InvalidChunk("invalid range"));
        }
        let max = self.max_range();
        let offset = u64::from(first) * u64::from(CHUNK_BYTES);
        let length =
            (u64::from(count) * u64::from(CHUNK_BYTES)).min(item.size.saturating_sub(offset));
        if length == 0 || length > u64::from(max) {
            return Err(VaultError::InvalidChunk("invalid range length"));
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let idx = first + i;
            if u64::from(idx) * u64::from(CHUNK_BYTES) >= item.size {
                break;
            }
            out.push((idx, self.chunk(item, idx)?));
        }
        Ok(out)
    }
}

/// Memory + vault media cache (Android Lite `MediaCache` subset).
#[derive(Debug, Default)]
pub struct MediaCache {
    decoded: LruBytes,
    previews: LruBytes,
    memory_only: bool,
}

impl MediaCache {
    pub fn new() -> Self {
        Self {
            decoded: LruBytes::new(DECODED_BUDGET),
            previews: LruBytes::new(PREVIEW_BUDGET),
            memory_only: false,
        }
    }

    /// RAM-only mode (no vault writes) — useful for tests / ephemeral previews.
    pub fn memory_only() -> Self {
        Self {
            decoded: LruBytes::new(DECODED_BUDGET),
            previews: LruBytes::new(PREVIEW_BUDGET),
            memory_only: true,
        }
    }

    pub fn clear_memory(&mut self) {
        self.decoded.clear();
        self.previews.clear();
    }

    /// Fetch (or hit cache) one 128 KiB-aligned chunk. Writes ciphertext to the vault.
    pub fn chunk<S: RemoteBytes>(
        &mut self,
        vault: &VaultSession,
        source: &mut S,
        item: &MediaItem,
        index: u32,
    ) -> Result<Vec<u8>> {
        let expected = item
            .chunk_len(index)
            .ok_or(VaultError::InvalidChunk("chunk index out of range"))?;
        let id = vault.media_chunk_id(item, index);

        if let Some(bytes) = self.cached_chunk(vault, item, index)? {
            return Ok(bytes);
        }

        let bytes = source.chunk(item, index)?;
        if bytes.len() != expected as usize {
            return Err(VaultError::InvalidChunk(
                "incomplete block or wrong revision",
            ));
        }
        self.write_cache(vault, &id, &bytes)?;
        self.decoded.put(id, bytes.clone());
        Ok(bytes)
    }

    /// Keep an independently durable copy before the queue advances its progress.
    pub(crate) fn download_chunk<S: RemoteBytes>(
        &mut self,
        vault: &VaultSession,
        source: &mut S,
        item: &MediaItem,
        index: u32,
    ) -> Result<()> {
        let bytes = self.chunk(vault, source, item, index)?;
        let id = vault.media_chunk_id(item, index);
        if !vault.has_pinned_chunk(&id) {
            vault.put_chunk(&id, &bytes)?;
        }
        Ok(())
    }

    /// Memory / vault hit only — does not dial the connector.
    pub fn cached_chunk(
        &mut self,
        vault: &VaultSession,
        item: &MediaItem,
        index: u32,
    ) -> Result<Option<Vec<u8>>> {
        vault.check_unlocked()?;
        let expected = match item.chunk_len(index) {
            Some(n) => n as usize,
            None => return Err(VaultError::InvalidChunk("chunk index out of range")),
        };
        let id = vault.media_chunk_id(item, index);
        if let Some(bytes) = self.decoded.get(&id) {
            return Ok(Some(bytes));
        }
        if self.memory_only {
            return Ok(None);
        }
        match vault.get_chunk(&id) {
            Ok(Some(bytes)) => {
                if bytes.len() != expected {
                    // Wrong revision / truncated → drop and refetch.
                    let _ = vault.remove_chunk(&id);
                    return Ok(None);
                }
                self.decoded.put(id, bytes.clone());
                Ok(Some(bytes))
            }
            Ok(None) => Ok(None),
            Err(VaultError::InvalidChunk(_)) | Err(VaultError::Crypto(_)) => {
                let _ = vault.remove_chunk(&id);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub fn has_chunk(&self, vault: &VaultSession, item: &MediaItem, index: u32) -> bool {
        let id = vault.media_chunk_id(item, index);
        if self.decoded.contains(&id) {
            return true;
        }
        if self.memory_only {
            return false;
        }
        vault.has_chunk(&id)
    }

    /// Ensure chunks `[first, first+count)` are in vault + RAM (protocol-2 ranges).
    pub fn fill_range<S: RemoteBytes>(
        &mut self,
        vault: &VaultSession,
        source: &mut S,
        item: &MediaItem,
        first: u32,
        count: u32,
    ) -> Result<()> {
        let end = item.chunks().min(first.saturating_add(count));
        let mut cursor = first;
        while cursor < end {
            if self.cached_chunk(vault, item, cursor)?.is_some() {
                cursor += 1;
                continue;
            }
            let max_blocks = (source.max_range() / CHUNK_BYTES).clamp(1, 8);
            let mut amount = 1u32;
            while amount < max_blocks
                && cursor + amount < end
                && !self.has_chunk(vault, item, cursor + amount)
            {
                amount += 1;
            }
            let blocks = source.range_blocks(item, cursor, amount)?;
            if blocks.len() != amount as usize {
                return Err(VaultError::InvalidChunk("incomplete range"));
            }
            for (i, (index, block)) in blocks.into_iter().enumerate() {
                let expect_index = cursor + i as u32;
                let expected = item
                    .chunk_len(expect_index)
                    .ok_or(VaultError::InvalidChunk("range index"))?
                    as usize;
                if index != expect_index || block.len() != expected {
                    return Err(VaultError::InvalidChunk(
                        "range incomplete or wrong revision",
                    ));
                }
                let id = vault.media_chunk_id(item, index);
                self.write_cache(vault, &id, &block)?;
                self.decoded.put(id, block);
            }
            cursor += amount;
        }
        Ok(())
    }

    /// RAM / vault thumb bytes only. Does not dial the connector.
    pub fn cached_preview(
        &mut self,
        vault: &VaultSession,
        item: &MediaItem,
    ) -> Result<Option<Vec<u8>>> {
        vault.check_unlocked()?;
        let key = item.cache_key();
        if let Some(bytes) = self.previews.get(&key) {
            return Ok(Some(bytes));
        }
        if self.memory_only {
            return Ok(None);
        }
        let id = item.thumb_chunk_id();
        match vault.get_chunk(&id) {
            Ok(Some(bytes)) if !bytes.is_empty() => {
                self.previews.put(key, bytes.clone());
                Ok(Some(bytes))
            }
            Ok(Some(_)) | Ok(None) => Ok(None),
            Err(VaultError::InvalidChunk(_)) | Err(VaultError::Crypto(_)) => {
                let _ = vault.remove_chunk(&id);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// Persist a decoded still (JPEG/PNG). Rejects empty and oversize blobs.
    pub fn store_thumbnail(
        &mut self,
        vault: &VaultSession,
        item: &MediaItem,
        bytes: &[u8],
    ) -> Result<()> {
        if bytes.is_empty() || bytes.len() > CHUNK_BYTES as usize {
            return Err(VaultError::InvalidChunk("thumbnail size"));
        }
        let id = item.thumb_chunk_id();
        self.write_cache(vault, &id, bytes)?;
        self.previews.put(item.cache_key(), bytes.to_vec());
        Ok(())
    }

    /// Drop a thumb that is not a decodable image (for example an MP4 prefix).
    pub fn discard_thumbnail(&mut self, vault: &VaultSession, item: &MediaItem) -> Result<()> {
        self.previews.remove_key(&item.cache_key());
        if !self.memory_only {
            let _ = vault.remove_chunk(&item.thumb_chunk_id());
        }
        Ok(())
    }

    /// Thumbnail bytes (JPEG/PNG from connector). Cached under `thumb/{cacheKey}`.
    pub fn thumbnail<S: RemoteBytes>(
        &mut self,
        vault: &VaultSession,
        source: &mut S,
        item: &MediaItem,
    ) -> Result<Vec<u8>> {
        vault.check_unlocked()?;
        let key = item.cache_key();
        if let Some(bytes) = self.previews.get(&key) {
            return Ok(bytes);
        }
        let id = item.thumb_chunk_id();
        if !self.memory_only {
            match vault.get_chunk(&id) {
                Ok(Some(bytes)) if !bytes.is_empty() => {
                    self.previews.put(key, bytes.clone());
                    return Ok(bytes);
                }
                Ok(Some(_)) | Err(VaultError::InvalidChunk(_)) | Err(VaultError::Crypto(_)) => {
                    let _ = vault.remove_chunk(&id);
                }
                Ok(None) => {}
                Err(e) => return Err(e),
            }
        }
        let bytes = source.thumbnail(item)?;
        if bytes.is_empty() || bytes.len() > CHUNK_BYTES as usize {
            return Err(VaultError::InvalidChunk("thumbnail size"));
        }
        self.write_cache(vault, &id, &bytes)?;
        self.previews.put(key, bytes.clone());
        Ok(bytes)
    }

    /// Read decrypted bytes at `position` into `out` (MediaDataSource-style).
    ///
    /// Pulls missing chunks via [`Self::chunk`]. Never writes plaintext to disk.
    pub fn read_at<S: RemoteBytes>(
        &mut self,
        vault: &VaultSession,
        source: &mut S,
        item: &MediaItem,
        position: u64,
        out: &mut [u8],
    ) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if position >= item.size {
            return Ok(0);
        }
        let mut total = 0usize;
        let mut pos = position;
        while total < out.len() && pos < item.size {
            let index = (pos / u64::from(CHUNK_BYTES)) as u32;
            let block = self.chunk(vault, source, item, index)?;
            let start = (pos % u64::from(CHUNK_BYTES)) as usize;
            if start >= block.len() {
                return Err(VaultError::InvalidChunk("incomplete block"));
            }
            let count = (out.len() - total).min(block.len() - start);
            out[total..total + count].copy_from_slice(&block[start..start + count]);
            total += count;
            pos += count as u64;
        }
        Ok(total)
    }

    /// Assemble the full plaintext object in RAM (small images / smoke). Prefer
    /// [`Self::read_at`] for large media.
    pub fn read_all<S: RemoteBytes>(
        &mut self,
        vault: &VaultSession,
        source: &mut S,
        item: &MediaItem,
    ) -> Result<Vec<u8>> {
        if item.size > 32 * 1024 * 1024 {
            return Err(VaultError::Catalog(
                "refusing to assemble >32 MiB in RAM; use read_at".into(),
            ));
        }
        let mut buf = vec![0u8; item.size as usize];
        let n = self.read_at(vault, source, item, 0, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    /// Unpin media + thumb ciphertext for a cancelled / superseded download.
    pub fn remove_download(&mut self, vault: &VaultSession, item: &MediaItem) -> Result<()> {
        if self.memory_only {
            return Ok(());
        }
        for i in 0..item.chunks() {
            let _ = vault.remove_chunk(&vault.media_chunk_id(item, i));
        }
        let _ = vault.remove_chunk(&item.thumb_chunk_id());
        self.previews.remove_key(&item.cache_key());
        for i in 0..item.chunks() {
            self.decoded.remove_key(&vault.media_chunk_id(item, i));
        }
        Ok(())
    }

    fn write_cache(&self, vault: &VaultSession, id: &str, bytes: &[u8]) -> Result<()> {
        if self.memory_only {
            return Ok(());
        }
        match vault.put_cached_chunk(id, bytes) {
            // A full transient cache must not turn a successful read into a
            // playback error. Offline writes still report a full disk.
            Err(VaultError::Io(error)) if error.kind() == std::io::ErrorKind::StorageFull => Ok(()),
            result => result,
        }
    }
}

#[derive(Debug, Default)]
struct LruBytes {
    budget: usize,
    used: usize,
    map: HashMap<String, Vec<u8>>,
    order: VecDeque<String>,
}

impl LruBytes {
    fn new(budget: usize) -> Self {
        Self {
            budget,
            used: 0,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.used = 0;
    }

    fn contains(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        if !self.map.contains_key(key) {
            return None;
        }
        // Refresh LRU order.
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
        self.map.get(key).cloned()
    }

    fn put(&mut self, key: String, value: Vec<u8>) {
        let size = value.len();
        if let Some(old) = self.map.remove(&key) {
            self.used = self.used.saturating_sub(old.len());
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
        while self.used + size > self.budget && !self.order.is_empty() {
            if let Some(evict) = self.order.pop_front() {
                if let Some(old) = self.map.remove(&evict) {
                    self.used = self.used.saturating_sub(old.len());
                }
            }
        }
        self.used += size;
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }

    fn remove_key(&mut self, key: &str) {
        if let Some(old) = self.map.remove(key) {
            self.used = self.used.saturating_sub(old.len());
        }
        self.order.retain(|k| k != key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VaultSession;
    use std::collections::HashMap;

    struct MockSource {
        thumbs: HashMap<String, Vec<u8>>,
        chunks: HashMap<(String, u32), Vec<u8>>,
        max_range: u32,
    }

    impl RemoteBytes for MockSource {
        fn max_range(&self) -> u32 {
            self.max_range
        }

        fn thumbnail(&mut self, item: &MediaItem) -> Result<Vec<u8>> {
            self.thumbs
                .get(&item.cache_key())
                .cloned()
                .ok_or_else(|| VaultError::Catalog("no thumb".into()))
        }

        fn chunk(&mut self, item: &MediaItem, index: u32) -> Result<Vec<u8>> {
            self.chunks
                .get(&(item.cache_key(), index))
                .cloned()
                .ok_or_else(|| VaultError::Catalog("no chunk".into()))
        }
    }

    fn item(revision: &str, size: u64) -> MediaItem {
        MediaItem {
            id: 1,
            channel: 2,
            name: "a.jpg".into(),
            mime: "image/jpeg".into(),
            size,
            date: 0,
            width: 1,
            height: 1,
            duration: 0,
            revision: revision.into(),
            content_key: String::new(),
        }
    }

    #[test]
    fn chunk_roundtrip_encrypts_vault_no_plaintext_temps() {
        let dir = std::env::temp_dir().join(format!("mc-chunk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let media = item("rev-1", 1000);
        let payload = vec![0xABu8; 1000];
        let mut source = MockSource {
            thumbs: HashMap::new(),
            chunks: HashMap::from([((media.cache_key(), 0), payload.clone())]),
            max_range: 1_048_576,
        };
        let mut cache = MediaCache::new();
        let got = cache.chunk(&vault, &mut source, &media, 0).unwrap();
        assert_eq!(got, payload);

        // Only .gcm under chunks/
        for entry in std::fs::read_dir(dir.join("chunks")).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(name.ends_with(".gcm"), "{name}");
            assert!(!name.contains("plain"));
        }

        // Hit from vault after clearing RAM.
        cache.clear_memory();
        let again = cache.cached_chunk(&vault, &media, 0).unwrap().unwrap();
        assert_eq!(again, payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_length_treated_as_revision_mismatch() {
        let dir = std::env::temp_dir().join(format!("mc-rev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let media = item("rev-1", 1000);
        let mut source = MockSource {
            thumbs: HashMap::new(),
            chunks: HashMap::from([((media.cache_key(), 0), vec![1u8; 50])]),
            max_range: 1_048_576,
        };
        let mut cache = MediaCache::new();
        assert!(matches!(
            cache.chunk(&vault, &mut source, &media, 0),
            Err(VaultError::InvalidChunk(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn revision_isolates_cached_bytes() {
        let dir = std::env::temp_dir().join(format!("mc-iso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let a = item("rev-a", 8);
        let b = item("rev-b", 8);
        let mut source = MockSource {
            thumbs: HashMap::new(),
            chunks: HashMap::from([
                ((a.cache_key(), 0), vec![1u8; 8]),
                ((b.cache_key(), 0), vec![2u8; 8]),
            ]),
            max_range: CHUNK_BYTES,
        };
        let mut cache = MediaCache::new();
        assert_eq!(
            cache.chunk(&vault, &mut source, &a, 0).unwrap(),
            vec![1u8; 8]
        );
        assert_eq!(
            cache.chunk(&vault, &mut source, &b, 0).unwrap(),
            vec![2u8; 8]
        );
        assert_ne!(a.media_chunk_id(0), b.media_chunk_id(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fill_range_and_read_at_stream_in_ram() {
        let dir = std::env::temp_dir().join(format!("mc-fill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let size = CHUNK_BYTES as u64 + 50;
        let media = item("r", size);
        let mut c0 = vec![3u8; CHUNK_BYTES as usize];
        let c1 = vec![4u8; 50];
        c0[0] = 9;
        let mut source = MockSource {
            thumbs: HashMap::from([(media.cache_key(), b"THUMB".to_vec())]),
            chunks: HashMap::from([
                ((media.cache_key(), 0), c0.clone()),
                ((media.cache_key(), 1), c1.clone()),
            ]),
            max_range: 1_048_576,
        };
        let mut cache = MediaCache::new();
        cache.fill_range(&vault, &mut source, &media, 0, 2).unwrap();
        let mut out = [0u8; 4];
        let n = cache
            .read_at(&vault, &mut source, &media, 0, &mut out)
            .unwrap();
        assert_eq!(n, 4);
        assert_eq!(out[0], 9);
        let thumb = cache.thumbnail(&vault, &mut source, &media).unwrap();
        assert_eq!(thumb, b"THUMB");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
