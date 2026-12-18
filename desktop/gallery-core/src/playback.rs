//! Video playback buffer aligned with Android Lite `BufferedMediaSource`.
//!
//! Android splits the work:
//! - `readAt` waits only for the 128 KiB chunk the demuxer asked for.
//! - `prefetch` schedules the next batch (`Source.playbackBatch()`, default 8)
//!   on the network pool. It does not run on the player thread, and it skips
//!   indexes `MediaCache.hasChunk` already has.
//!
//! This module does the same with one I/O thread (desktop IPC is a single
//! framed connection). The decoder thread never dials the connector and never
//! waits for chunks it has not asked to read yet. Plaintext stays in RAM.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Result, VaultError};
use crate::image_decode::encode_preview;
use crate::media::MediaItem;
use crate::media_cache::{MediaCache, RemoteBytes};
use crate::vault::VaultSession;
use crate::video::open_source;
use crate::{ByteSource, CHUNK_BYTES};

/// Android `Source.playbackBatch()` default.
const PLAYBACK_BATCH: u32 = 8;
/// Android `Source.playbackReaders()` default. Together with the batch this is
/// the lookahead: `(playhead / batch + readers) * batch` chunks.
const PLAYBACK_READERS: u32 = 4;
/// Android `MediaCache.VIDEO_PREVIEW_BYTES` — still extraction cap.
const VIDEO_PREVIEW_BYTES: u64 = 8 * 1024 * 1024;
/// Android `MediaCache.VIDEO_PREVIEW_MILLIS`.
const VIDEO_PREVIEW_MILLIS: u64 = 5_000;

struct BoardInner {
    chunks: HashMap<u32, Arc<Vec<u8>>>,
    order: VecDeque<u32>,
    demand: u32,
    done: bool,
    /// I/O gave up at this index. Earlier published chunks stay playable.
    failed_at: Option<(u32, String)>,
}

struct ChunkBoard {
    inner: Mutex<BoardInner>,
    cv: Condvar,
    buffered: Arc<AtomicU32>,
    prefetch: AtomicBool,
}

impl ChunkBoard {
    fn new() -> Self {
        Self {
            inner: Mutex::new(BoardInner {
                chunks: HashMap::new(),
                order: VecDeque::new(),
                demand: 0,
                done: false,
                failed_at: None,
            }),
            cv: Condvar::new(),
            buffered: Arc::new(AtomicU32::new(0)),
            prefetch: AtomicBool::new(true),
        }
    }

    fn demand(&self) -> u32 {
        self.inner.lock().expect("playback board").demand
    }

    fn is_done(&self) -> bool {
        self.inner.lock().expect("playback board").done
    }

    fn has(&self, index: u32) -> bool {
        self.inner
            .lock()
            .expect("playback board")
            .chunks
            .contains_key(&index)
    }

    fn publish(&self, index: u32, bytes: Vec<u8>) {
        let mut g = self.inner.lock().expect("playback board");
        if g.chunks.insert(index, Arc::new(bytes)).is_none() {
            self.buffered.fetch_add(1, Ordering::Relaxed);
        }
        g.order.retain(|cached| *cached != index);
        g.order.push_back(index);
        // Keep some recent demuxer reads around for audio and indices at
        // distant offsets, while capping plaintext independently of file size.
        let capacity = (PLAYBACK_BATCH * (PLAYBACK_READERS + 1)) as usize;
        if g.order.len() > capacity {
            if let Some(oldest) = g.order.pop_front() {
                g.chunks.remove(&oldest);
            }
        }
        self.cv.notify_all();
    }

    fn fail_demand(&self, demand: u32, index: u32, message: String) {
        let mut g = self.inner.lock().expect("playback board");
        if g.demand == demand && demand == index {
            g.failed_at = Some((index, message));
            self.cv.notify_all();
        }
    }

    fn mark_done(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.done = true;
            self.cv.notify_all();
        }
    }

    /// Remember the chunk the demuxer is blocked on. Wakes the I/O thread
    /// when the playhead moves (including a seek) so it stops filling a stale window.
    fn set_demand(&self, index: u32) {
        let mut g = self.inner.lock().expect("playback board");
        if g.demand == index {
            return;
        }
        g.demand = index;
        // A seek retries a chunk that previously failed.
        g.failed_at = None;
        self.cv.notify_all();
    }

    fn wait_chunk(&self, index: u32, cancel: &AtomicBool) -> Result<Arc<Vec<u8>>> {
        let mut g = self.inner.lock().expect("playback board");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(VaultError::Catalog("viewer closed".into()));
            }
            if let Some(bytes) = g.chunks.get(&index).cloned() {
                g.order.retain(|cached| *cached != index);
                g.order.push_back(index);
                return Ok(bytes);
            }
            if let Some((at, msg)) = &g.failed_at {
                if *at == index {
                    return Err(VaultError::Catalog(msg.clone()));
                }
            }
            if g.done {
                return Err(VaultError::Catalog("viewer closed".into()));
            }
            if Instant::now() >= deadline {
                return Err(VaultError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out waiting for the requested media block",
                )));
            }
            let (next, _) = self
                .cv
                .wait_timeout(g, Duration::from_millis(50))
                .expect("playback board");
            g = next;
        }
    }

    fn wait_for_change(&self, seen_demand: u32) {
        let g = self.inner.lock().expect("playback board");
        if g.done || g.demand != seen_demand {
            return;
        }
        let _ = self
            .cv
            .wait_timeout(g, Duration::from_millis(40))
            .expect("playback board");
    }
}

struct DoneGuard(Arc<ChunkBoard>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.mark_done();
    }
}

/// Demuxer-facing view. `read_at` blocks only until that chunk is published.
pub struct PlaybackRead {
    board: Arc<ChunkBoard>,
    len: u64,
    cancel: Arc<AtomicBool>,
}

impl PlaybackRead {
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    pub fn buffer(&self) -> PlaybackBuffer {
        PlaybackBuffer {
            board: Arc::clone(&self.board),
        }
    }

    /// Chunks published so far (vault hits and fresh fetches). Not cleared on eviction.
    pub fn buffered_counter(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.board.buffered)
    }
}

#[derive(Clone)]
pub struct PlaybackBuffer {
    board: Arc<ChunkBoard>,
}

impl PlaybackBuffer {
    pub fn enable_prefetch(&self) {
        self.board.prefetch.store(true, Ordering::Release);
        self.board.cv.notify_all();
    }

    pub fn progress(&self) -> (u32, u32) {
        (
            self.board.demand(),
            self.board.buffered.load(Ordering::Relaxed),
        )
    }
}

impl ByteSource for PlaybackRead {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&mut self, position: u64, out: &mut [u8]) -> Result<usize> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(VaultError::Catalog("viewer closed".into()));
        }
        if out.is_empty() || position >= self.len {
            return Ok(0);
        }
        let mut total = 0usize;
        let mut pos = position;
        while total < out.len() && pos < self.len {
            let index = (pos / u64::from(CHUNK_BYTES)) as u32;
            self.board.set_demand(index);
            let block = self.board.wait_chunk(index, &self.cancel)?;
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
}

/// Run `decode` on a side thread while this thread fills the next 128 KiB chunks.
///
/// `decode` must not touch `cache` or `remote` — those stay on the I/O thread
/// so a slow range cannot stall the decoder except for the chunk it is reading.
pub fn drive_playback<S, R, F>(
    vault: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
    cancel: Arc<AtomicBool>,
    prefetch_immediately: bool,
    decode: F,
) -> R
where
    S: RemoteBytes,
    F: FnOnce(PlaybackRead) -> R + Send,
    R: Send,
{
    let board = Arc::new(ChunkBoard::new());
    board
        .prefetch
        .store(prefetch_immediately, Ordering::Release);
    thread::scope(|scope| {
        let board_dec = Arc::clone(&board);
        let cancel_dec = Arc::clone(&cancel);
        let len = item.size;
        let handle = scope.spawn(move || {
            let _done = DoneGuard(Arc::clone(&board_dec));
            let source = PlaybackRead {
                board: board_dec,
                len,
                cancel: cancel_dec,
            };
            decode(source)
        });
        io_prefetch(vault, cache, remote, item, &board, &cancel);
        match handle.join() {
            Ok(value) => value,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

fn io_prefetch<S: RemoteBytes>(
    vault: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
    board: &ChunkBoard,
    cancel: &AtomicBool,
) {
    while !cancel.load(Ordering::Acquire) && !board.is_done() {
        let demand = board.demand();
        let end = if board.prefetch.load(Ordering::Acquire) {
            prefetch_end(demand, item.chunks())
        } else {
            item.chunks().min(demand.saturating_add(1))
        };
        let mut published = false;
        for idx in demand..end {
            if cancel.load(Ordering::Acquire) || board.is_done() {
                return;
            }
            if board.demand() != demand {
                published = true;
                break;
            }
            if board.has(idx) {
                continue;
            }
            match load_range(vault, cache, remote, item, idx) {
                Ok(bytes) => {
                    board.publish(idx, bytes);
                    published = true;
                    // Re-read the playhead before fetching further ahead.
                    break;
                }
                Err(e) => {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    // A speculative failure can only stop its own window. A
                    // changed demand must be served even if this RPC just failed.
                    board.fail_demand(demand, idx, e.to_string());
                    while !cancel.load(Ordering::Acquire)
                        && !board.is_done()
                        && board.demand() == demand
                    {
                        board.wait_for_change(demand);
                    }
                    published = true;
                    break;
                }
            }
        }
        if !published {
            if board.is_done() || cancel.load(Ordering::Acquire) {
                return;
            }
            board.wait_for_change(demand);
        }
    }
}

/// Android lookahead end, exclusive. At the start of a file this is 32 chunks
/// (`batch * readers`); it slides with the playhead the same way
/// `BufferedMediaSource.prefetch` does.
fn prefetch_end(demand: u32, chunks: u32) -> u32 {
    let end = demand
        .saturating_div(PLAYBACK_BATCH)
        .saturating_add(PLAYBACK_READERS)
        .saturating_mul(PLAYBACK_BATCH);
    chunks.min(end.max(demand.saturating_add(1)))
}

/// Vault hit, then the connector. A refused range is asked for once more before
/// the hole is fatal — a dead IPC session must not stick as `vault-only`.
fn load_range<S: RemoteBytes>(
    vault: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
    index: u32,
) -> Result<Vec<u8>> {
    match load_one(vault, cache, remote, item, index) {
        Ok(bytes) => Ok(bytes),
        Err(_) => load_one(vault, cache, remote, item, index),
    }
}

/// Vault/RAM hit first. `RemoteBytes::chunk` runs only for a range we do not have.
fn load_one<S: RemoteBytes>(
    vault: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
    index: u32,
) -> Result<Vec<u8>> {
    if let Some(bytes) = cache.cached_chunk(vault, item, index)? {
        return Ok(bytes);
    }
    cache.chunk(vault, remote, item, index)
}

/// Android `MediaCache.rememberVideoThumbnail`: one still, decrypt-in-RAM,
/// bounded by 8 MiB and 5 seconds. Does not write a plaintext temp file.
pub fn video_still_png<S: RemoteBytes>(
    vault: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
    cancel: Arc<AtomicBool>,
) -> Result<Vec<u8>> {
    if cancel.load(Ordering::Acquire) {
        return Err(VaultError::Locked);
    }
    if !item.is_video() {
        return Err(VaultError::Catalog("not a video".into()));
    }
    let source = PreviewByteSource {
        vault,
        cache,
        remote,
        item: item.clone(),
        visited: HashSet::new(),
        used: 0,
        deadline: Instant::now() + Duration::from_millis(VIDEO_PREVIEW_MILLIS),
        cancel: Arc::clone(&cancel),
    };
    let mut player = open_source(source, cancel)?;
    let frame = player
        .next_frame()?
        .ok_or_else(|| VaultError::Catalog("video still unavailable".into()))?;
    encode_preview(&frame.image)
}

struct PreviewByteSource<'a, S: RemoteBytes> {
    vault: &'a VaultSession,
    cache: &'a mut MediaCache,
    remote: &'a mut S,
    item: MediaItem,
    visited: HashSet<u32>,
    used: u64,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
}

impl<'a, S: RemoteBytes> PreviewByteSource<'a, S> {
    fn note(&mut self, index: u32) -> Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(VaultError::Locked);
        }
        if Instant::now() >= self.deadline {
            return Err(VaultError::Catalog("video still timed out".into()));
        }
        if !self.visited.insert(index) {
            return Ok(());
        }
        let expected = self
            .item
            .chunk_len(index)
            .ok_or(VaultError::InvalidChunk("chunk index"))? as u64;
        if self.used.saturating_add(expected) > VIDEO_PREVIEW_BYTES {
            return Err(VaultError::Catalog("video still byte budget".into()));
        }
        self.used += expected;
        Ok(())
    }
}

impl<'a, S: RemoteBytes> ByteSource for PreviewByteSource<'a, S> {
    fn len(&self) -> u64 {
        self.item.size
    }

    fn read_at(&mut self, position: u64, out: &mut [u8]) -> Result<usize> {
        if out.is_empty() || position >= self.item.size {
            return Ok(0);
        }
        let end = position
            .saturating_add(out.len() as u64)
            .min(self.item.size);
        let mut read = 0;
        while position + (read as u64) < end {
            let current = position + read as u64;
            let block_size = u64::from(CHUNK_BYTES);
            let index = (current / block_size) as u32;
            self.note(index)?;
            let count = (end - current).min(block_size - current % block_size) as usize;
            read += self.cache.read_at(
                self.vault,
                self.remote,
                &self.item,
                current,
                &mut out[read..read + count],
            )?;
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_rgba;
    use crate::error::{Result, VaultError};
    use crate::media::MediaItem;
    use crate::media_cache::{MediaCache, RemoteBytes};
    use crate::vault::VaultSession;
    use crate::CHUNK_BYTES;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool as StdAtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    struct MapSource {
        chunks: HashMap<u32, Vec<u8>>,
        fetched: Arc<Mutex<Vec<u32>>>,
        /// When set, `chunk` for this index blocks until the flag is true.
        block_index: Option<u32>,
        entered: Option<Arc<(Mutex<bool>, Condvar)>>,
        release: Option<Arc<(Mutex<bool>, Condvar)>>,
    }

    impl RemoteBytes for MapSource {
        fn max_range(&self) -> u32 {
            CHUNK_BYTES
        }

        fn thumbnail(&mut self, _item: &MediaItem) -> Result<Vec<u8>> {
            Err(VaultError::Catalog("no thumb".into()))
        }

        fn chunk(&mut self, _item: &MediaItem, index: u32) -> Result<Vec<u8>> {
            self.fetched.lock().expect("fetched").push(index);
            if self.block_index == Some(index) {
                if let Some(entered) = &self.entered {
                    let (lock, cv) = &**entered;
                    *lock.lock().expect("entered") = true;
                    cv.notify_all();
                }
                if let Some(release) = &self.release {
                    let (lock, cv) = &**release;
                    let mut ready = lock.lock().expect("release");
                    while !*ready {
                        ready = cv.wait(ready).expect("release");
                    }
                }
            }
            self.chunks
                .get(&index)
                .cloned()
                .ok_or_else(|| VaultError::Catalog("missing chunk".into()))
        }
    }

    /// First `chunk` call for `deny_index` fails the way an offline refill does.
    struct FlakyOnce {
        chunks: HashMap<u32, Vec<u8>>,
        deny_index: u32,
        denied: bool,
    }

    impl RemoteBytes for FlakyOnce {
        fn max_range(&self) -> u32 {
            CHUNK_BYTES
        }

        fn thumbnail(&mut self, _item: &MediaItem) -> Result<Vec<u8>> {
            Err(VaultError::Catalog("no thumb".into()))
        }

        fn chunk(&mut self, _item: &MediaItem, index: u32) -> Result<Vec<u8>> {
            if index == self.deny_index && !self.denied {
                self.denied = true;
                return Err(VaultError::Catalog("vault-only".into()));
            }
            self.chunks
                .get(&index)
                .cloned()
                .ok_or_else(|| VaultError::Catalog("missing chunk".into()))
        }
    }

    fn video_item(size: u64) -> MediaItem {
        MediaItem {
            id: 9,
            channel: 4,
            name: "clip.mp4".into(),
            mime: "video/mp4".into(),
            size,
            date: 0,
            width: 320,
            height: 240,
            duration: 4,
            revision: "rev".into(),
            content_key: String::new(),
        }
    }

    fn vault_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "play-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn speculative_failure_does_not_mark_a_new_demand_failed() {
        let board = ChunkBoard::new();
        let cancel = AtomicBool::new(false);
        board.set_demand(7);
        board.fail_demand(0, 7, "speculative read failed".into());
        board.publish(7, vec![42]);
        assert_eq!(&*board.wait_chunk(7, &cancel).unwrap(), &[42]);
    }

    #[test]
    fn read_returns_cached_chunk_while_next_fetch_is_blocked() {
        let dir = vault_dir("gate");
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = video_item(u64::from(CHUNK_BYTES) * 2);
        let chunk0 = vec![7u8; CHUNK_BYTES as usize];
        vault.put_chunk(&item.media_chunk_id(0), &chunk0).unwrap();
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let read_done = Arc::new(StdAtomicBool::new(false));
        let failed = Arc::new(StdAtomicBool::new(false));
        let watcher_entered = Arc::clone(&entered);
        let watcher_release = Arc::clone(&release);
        let watcher_done = Arc::clone(&read_done);
        let watcher_failed = Arc::clone(&failed);
        thread::spawn(move || {
            let (lock, cv) = &*watcher_entered;
            let mut flag = lock.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !*flag && Instant::now() < deadline {
                let (next, timeout) = cv.wait_timeout(flag, Duration::from_millis(50)).unwrap();
                flag = next;
                if timeout.timed_out() && Instant::now() >= deadline {
                    break;
                }
            }
            drop(flag);
            let limit = Instant::now() + Duration::from_secs(2);
            while !watcher_done.load(Ordering::Acquire) && Instant::now() < limit {
                thread::sleep(Duration::from_millis(20));
            }
            if !watcher_done.load(Ordering::Acquire) {
                watcher_failed.store(true, Ordering::Release);
            }
            let (lock, cv) = &*watcher_release;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        });

        let mut source = MapSource {
            chunks: HashMap::from([(0, chunk0.clone()), (1, vec![8u8; CHUNK_BYTES as usize])]),
            fetched: Arc::new(Mutex::new(Vec::new())),
            block_index: Some(1),
            entered: Some(entered),
            release: Some(release),
        };
        let mut cache = MediaCache::new();
        let cancel = Arc::new(AtomicBool::new(false));
        drive_playback(
            &vault,
            &mut cache,
            &mut source,
            &item,
            cancel,
            true,
            |mut read| {
                let mut out = [0u8; 4];
                read.read_at(0, &mut out).unwrap();
                assert_eq!(out[0], 7);
                read_done.store(true, Ordering::Release);
            },
        );
        assert!(
            !failed.load(Ordering::Acquire),
            "read of a cached chunk waited on the next 128 KiB fetch"
        );
        let fetched = source.fetched.lock().unwrap().clone();
        assert!(
            !fetched.contains(&0),
            "cached chunk 0 was fetched again: {fetched:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefetch_skips_ranges_already_in_the_vault() {
        let dir = vault_dir("skip");
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = video_item(u64::from(CHUNK_BYTES) * 4);
        for index in [0u32, 2] {
            let len = item.chunk_len(index).unwrap() as usize;
            vault
                .put_chunk(&item.media_chunk_id(index), &vec![index as u8; len])
                .unwrap();
        }
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let mut chunks = HashMap::new();
        for index in 0..4u32 {
            let len = item.chunk_len(index).unwrap() as usize;
            chunks.insert(index, vec![index as u8; len]);
        }
        let mut source = MapSource {
            chunks,
            fetched: Arc::clone(&fetched),
            block_index: None,
            entered: None,
            release: None,
        };
        let mut cache = MediaCache::new();
        let cancel = Arc::new(AtomicBool::new(false));
        drive_playback(
            &vault,
            &mut cache,
            &mut source,
            &item,
            cancel,
            true,
            |mut read| {
                let mut out = [0u8; 1];
                for index in 0..4u32 {
                    let pos = u64::from(index) * u64::from(CHUNK_BYTES);
                    read.read_at(pos, &mut out).unwrap();
                    assert_eq!(out[0], index as u8);
                }
            },
        );
        let mut got = fetched.lock().unwrap().clone();
        got.sort_unstable();
        got.dedup();
        assert_eq!(got, vec![1, 3], "refetched a cached range: {got:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opening_reads_the_metadata_tail_before_speculative_chunks() {
        let dir = vault_dir("open-demands");
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = video_item(u64::from(CHUNK_BYTES) * 40);
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let mut source = MapSource {
            chunks: [0, 39]
                .into_iter()
                .map(|index| (index, vec![0; CHUNK_BYTES as usize]))
                .collect(),
            fetched: Arc::clone(&fetched),
            block_index: None,
            entered: None,
            release: None,
        };
        drive_playback(
            &vault,
            &mut MediaCache::new(),
            &mut source,
            &item,
            Arc::new(AtomicBool::new(false)),
            false,
            |mut read| {
                assert_eq!(read.read_at(0, &mut [0]).unwrap(), 1);
                assert_eq!(
                    read.read_at(39 * u64::from(CHUNK_BYTES), &mut [0]).unwrap(),
                    1
                );
                assert_eq!(read.buffer().progress(), (39, 2));
            },
        );
        assert_eq!(*fetched.lock().unwrap(), [0, 39]);
        drop(vault);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prefetch_fills_an_android_batch_window_before_the_playhead_moves() {
        // Android `playbackBatch` 8 × `playbackReaders` 4 → 32 chunks from 0.
        let dir = vault_dir("ahead-window");
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let n = 40u32;
        let item = video_item(u64::from(CHUNK_BYTES) * u64::from(n));
        let mut chunks = HashMap::new();
        for index in 0..n {
            let len = item.chunk_len(index).unwrap() as usize;
            chunks.insert(index, vec![index as u8; len]);
        }
        let mut source = MapSource {
            chunks,
            fetched: Arc::new(Mutex::new(Vec::new())),
            block_index: None,
            entered: None,
            release: None,
        };
        let mut cache = MediaCache::new();
        let cancel = Arc::new(AtomicBool::new(false));
        drive_playback(
            &vault,
            &mut cache,
            &mut source,
            &item,
            cancel,
            true,
            |mut read| {
                let level = read.buffered_counter();
                let start = Instant::now();
                while level.load(Ordering::Relaxed) < 24 && start.elapsed() < Duration::from_secs(2)
                {
                    thread::sleep(Duration::from_millis(5));
                }
                let buffered = level.load(Ordering::Relaxed);
                assert!(
                    buffered >= 24,
                    "prefetch stopped at {buffered} chunks; Android keeps multiple 8-chunk batches ahead"
                );
                let mut out = [0u8; 1];
                read.read_at(0, &mut out).unwrap();
                assert_eq!(out[0], 0);
            },
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_range_is_fetched_again_instead_of_failing_the_read() {
        let dir = vault_dir("retry-range");
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = video_item(u64::from(CHUNK_BYTES) * 2);
        let mut chunks = HashMap::new();
        for index in 0..2u32 {
            let len = item.chunk_len(index).unwrap() as usize;
            chunks.insert(index, vec![index as u8 + 1; len]);
        }
        let mut source = FlakyOnce {
            chunks,
            deny_index: 1,
            denied: false,
        };
        let mut cache = MediaCache::new();
        let cancel = Arc::new(AtomicBool::new(false));
        drive_playback(
            &vault,
            &mut cache,
            &mut source,
            &item,
            cancel,
            true,
            |mut read| {
                let mut out = [0u8; 4];
                read.read_at(0, &mut out).unwrap();
                let pos = u64::from(CHUNK_BYTES);
                read.read_at(pos, &mut out)
                    .expect("miss must refill, not hard-fail");
                assert_eq!(out[0], 2);
            },
        );
        assert!(source.denied, "the refused range was never requested");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn video_still_is_a_png_and_does_not_read_every_chunk() {
        let bytes = include_bytes!("testdata_demo.mp4");
        let dir = vault_dir("still");
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = MediaItem {
            id: 1003,
            channel: 1,
            name: "demo-stream.mp4".into(),
            mime: "video/mp4".into(),
            size: bytes.len() as u64,
            date: 0,
            width: 320,
            height: 240,
            duration: 8,
            revision: "rev-demo".into(),
            content_key: String::new(),
        };
        let total = item.chunks();
        assert!(total >= 2);
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let mut chunks = HashMap::new();
        for index in 0..total {
            let start = (index as usize) * CHUNK_BYTES as usize;
            let end = (start + CHUNK_BYTES as usize).min(bytes.len());
            chunks.insert(index, bytes[start..end].to_vec());
        }
        let mut source = MapSource {
            chunks,
            fetched: Arc::clone(&fetched),
            block_index: None,
            entered: None,
            release: None,
        };
        let mut cache = MediaCache::new();
        assert!(matches!(
            video_still_png(
                &vault,
                &mut cache,
                &mut source,
                &item,
                Arc::new(AtomicBool::new(true)),
            ),
            Err(VaultError::Locked)
        ));
        assert!(fetched.lock().unwrap().is_empty());
        let png = video_still_png(
            &vault,
            &mut cache,
            &mut source,
            &item,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let image = decode_rgba(&png).unwrap();
        assert!(image.width >= 1 && image.height >= 1);
        assert!(image.width <= 384 && image.height <= 384);
        let touched = fetched.lock().unwrap().len();
        assert!(
            touched < total as usize,
            "still extraction read {touched}/{total} chunks"
        );
        cache.store_thumbnail(&vault, &item, &png).unwrap();
        let again = cache.cached_preview(&vault, &item).unwrap().unwrap();
        assert_eq!(again, png);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
