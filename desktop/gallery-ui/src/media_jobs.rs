//! Background media work — never run connector IPC / decrypt loops on the egui thread.
//!
//! Mirrors Android Lite: thumbs decode off-UI; viewer `prepare` waits for chunk 0 only;
//! video reads stream 128 KiB ranges on demand and cancel on leave.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use gallery_core::{
    decode_rgba, BufferedMediaSource, DownloadQueue, MediaCache, MediaItem, RgbaImage,
    StepOutcome, VaultSession, CHUNK_BYTES,
};

use crate::ipc_bridge::IpcRemote;

/// Generation counter so stale jobs cannot clobber a newer viewer open.
pub type JobGen = u64;

pub struct MediaJobs {
    thumb_rx: Option<Receiver<ThumbOutcome>>,
    thumb_busy: bool,
    viewer_rx: Option<Receiver<ViewerOutcome>>,
    viewer_cancel: Option<Arc<AtomicBool>>,
    viewer_gen: Arc<AtomicU64>,
    download_rx: Option<Receiver<DownloadOutcome>>,
    download_busy: bool,
}

pub struct ThumbOutcome {
    pub session: VaultSession,
    pub media_cache: MediaCache,
    pub cache_key: String,
    pub image: Option<RgbaImage>,
}

pub enum ViewerOutcome {
    /// Session returned after a cancelled / finished job.
    Done {
        generation: JobGen,
        session: VaultSession,
        media_cache: MediaCache,
        result: ViewerResult,
    },
    /// Progressive video status while the session stays on the worker.
    VideoProgress {
        generation: JobGen,
        note: String,
        buffered_chunks: u32,
        playhead_bytes: u64,
    },
}

pub enum ViewerResult {
    Image(RgbaImage),
    /// Progressive video primed (chunk 0 + optional poster). Full file was **not** fetched.
    Video {
        poster: Option<RgbaImage>,
        note: String,
        buffered_chunks: u32,
    },
    Failed(String),
}

pub struct DownloadOutcome {
    pub session: VaultSession,
    pub media_cache: MediaCache,
    pub queue: DownloadQueue,
    pub step: Result<StepOutcome, String>,
}

impl MediaJobs {
    pub fn new() -> Self {
        Self {
            thumb_rx: None,
            thumb_busy: false,
            viewer_rx: None,
            viewer_cancel: None,
            viewer_gen: Arc::new(AtomicU64::new(0)),
            download_rx: None,
            download_busy: false,
        }
    }

    pub fn thumb_busy(&self) -> bool {
        self.thumb_busy
    }

    pub fn viewer_busy(&self) -> bool {
        self.viewer_rx.is_some()
    }

    pub fn start_thumb(
        &mut self,
        session: VaultSession,
        media_cache: MediaCache,
        item: MediaItem,
    ) {
        if self.thumb_busy {
            // Caller keeps session; we only start when idle.
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.thumb_rx = Some(rx);
        self.thumb_busy = true;
        let key = item.cache_key();
        thread::spawn(move || {
            let mut cache = media_cache;
            let image = fetch_thumb_rgba(&session, &mut cache, &item);
            let _ = tx.send(ThumbOutcome {
                session,
                media_cache: cache,
                cache_key: key,
                image,
            });
        });
    }

    pub fn poll_thumb(&mut self) -> Option<ThumbOutcome> {
        let rx = self.thumb_rx.as_ref()?;
        match rx.try_recv() {
            Ok(out) => {
                self.thumb_rx = None;
                self.thumb_busy = false;
                Some(out)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.thumb_rx = None;
                self.thumb_busy = false;
                None
            }
        }
    }

    pub fn open_viewer(
        &mut self,
        session: VaultSession,
        media_cache: MediaCache,
        item: MediaItem,
    ) -> JobGen {
        self.cancel_viewer();
        let generation = self.viewer_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.viewer_cancel = Some(Arc::clone(&cancel));
        let (tx, rx) = mpsc::channel();
        self.viewer_rx = Some(rx);
        thread::spawn(move || {
            run_viewer_job(generation, session, media_cache, item, cancel, tx);
        });
        generation
    }

    pub fn cancel_viewer(&mut self) {
        if let Some(c) = self.viewer_cancel.take() {
            c.store(true, Ordering::Release);
        }
        self.viewer_gen.fetch_add(1, Ordering::AcqRel);
        // Drop receiver — worker still returns session via a send that may fail; see reclaim.
        self.viewer_rx = None;
    }

    pub fn poll_viewer(&mut self) -> Option<ViewerOutcome> {
        let rx = self.viewer_rx.as_ref()?;
        match rx.try_recv() {
            Ok(out) => {
                if matches!(out, ViewerOutcome::Done { .. }) {
                    self.viewer_rx = None;
                    self.viewer_cancel = None;
                }
                Some(out)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.viewer_rx = None;
                self.viewer_cancel = None;
                None
            }
        }
    }

    /// One download step on a worker thread (keeps Connect/Library responsive).
    pub fn start_download_step(
        &mut self,
        session: VaultSession,
        media_cache: MediaCache,
        queue: DownloadQueue,
    ) {
        if self.download_busy {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.download_rx = Some(rx);
        self.download_busy = true;
        thread::spawn(move || {
            let mut cache = media_cache;
            let mut queue = queue;
            let step = match IpcRemote::connect_from_env() {
                Ok(mut remote) => {
                    let _ = remote.hydrate_channels_from_catalog(session.catalog());
                    queue
                        .step(&session, &mut cache, &mut remote)
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(format!("connector IPC unavailable: {e}")),
            };
            let _ = tx.send(DownloadOutcome {
                session,
                media_cache: cache,
                queue,
                step,
            });
        });
    }

    pub fn poll_download(&mut self) -> Option<DownloadOutcome> {
        let rx = self.download_rx.as_ref()?;
        match rx.try_recv() {
            Ok(out) => {
                self.download_rx = None;
                self.download_busy = false;
                Some(out)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.download_rx = None;
                self.download_busy = false;
                None
            }
        }
    }

    pub fn download_busy(&self) -> bool {
        self.download_busy
    }
}

fn fetch_thumb_rgba(
    session: &VaultSession,
    cache: &mut MediaCache,
    item: &MediaItem,
) -> Option<RgbaImage> {
    let bytes = match cache.thumbnail(session, &mut VaultOnlyRemote, item) {
        Ok(b) => b,
        Err(_) => {
            let mut remote = IpcRemote::connect_from_env().ok()?;
            let _ = remote.hydrate_channels_from_catalog(session.catalog());
            cache.thumbnail(session, &mut remote, item).ok()?
        }
    };
    decode_rgba(&bytes).ok()
}

fn run_viewer_job(
    generation: JobGen,
    session: VaultSession,
    mut cache: MediaCache,
    item: MediaItem,
    cancel: Arc<AtomicBool>,
    tx: Sender<ViewerOutcome>,
) {
    let send_done = |session: VaultSession, cache: MediaCache, result: ViewerResult| {
        let _ = tx.send(ViewerOutcome::Done {
            generation,
            session,
            media_cache: cache,
            result,
        });
    };

    if cancel.load(Ordering::Acquire) {
        send_done(session, cache, ViewerResult::Failed("cancelled".into()));
        return;
    }

    if item.is_video() {
        run_video_job(generation, session, cache, item, cancel, tx);
        return;
    }

    // Images: progressive prepare + assemble (still capped by MediaCache::read_all).
    let mut source = match open_remote(&session) {
        Ok(s) => s,
        Err(e) => {
            // Vault-only fallback for offline images.
            let buf = BufferedMediaSource::new(item.clone());
            match buf.prepare(&session, &mut cache, &mut VaultOnlyRemote)
                .and_then(|_| cache.read_all(&session, &mut VaultOnlyRemote, &item))
            {
                Ok(bytes) => match decode_rgba(&bytes) {
                    Ok(img) => send_done(session, cache, ViewerResult::Image(img)),
                    Err(e2) => send_done(
                        session,
                        cache,
                        ViewerResult::Failed(format!("{e}; decode: {e2}")),
                    ),
                },
                Err(_) => send_done(session, cache, ViewerResult::Failed(e)),
            }
            return;
        }
    };

    let buf = BufferedMediaSource::new(item.clone());
    // Wire cancel into closed flag.
    let flag = buf.cancel_flag();
    thread::spawn({
        let cancel = Arc::clone(&cancel);
        let flag = Arc::clone(&flag);
        move || {
            while !cancel.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(50));
            }
            flag.store(true, Ordering::Release);
        }
    });

    if let Err(e) = buf.prepare(&session, &mut cache, &mut source) {
        send_done(session, cache, ViewerResult::Failed(e.to_string()));
        return;
    }
    if cancel.load(Ordering::Acquire) {
        send_done(session, cache, ViewerResult::Failed("cancelled".into()));
        return;
    }

    let bytes = match cache.read_all(&session, &mut source, &item) {
        Ok(b) => b,
        Err(e) => {
            send_done(session, cache, ViewerResult::Failed(e.to_string()));
            return;
        }
    };
    match decode_rgba(&bytes) {
        Ok(img) => send_done(session, cache, ViewerResult::Image(img)),
        Err(e) => send_done(
            session,
            cache,
            ViewerResult::Failed(format!(
                "Loaded {} bytes via decrypt-in-RAM but decode failed: {e}",
                bytes.len()
            )),
        ),
    }
}

fn run_video_job(
    generation: JobGen,
    session: VaultSession,
    mut cache: MediaCache,
    item: MediaItem,
    cancel: Arc<AtomicBool>,
    tx: Sender<ViewerOutcome>,
) {
    let send_done = |session: VaultSession, cache: MediaCache, result: ViewerResult| {
        let _ = tx.send(ViewerOutcome::Done {
            generation,
            session,
            media_cache: cache,
            result,
        });
    };

    let mut remote = match open_remote(&session) {
        Ok(r) => Some(r),
        Err(_) => None,
    };

    let mut buf = BufferedMediaSource::new(item.clone());
    buf.set_read_ahead(true);
    buf.set_ahead_chunks(2);
    let flag = buf.cancel_flag();
    if cancel.load(Ordering::Acquire) {
        flag.store(true, Ordering::Release);
        send_done(session, cache, ViewerResult::Failed("cancelled".into()));
        return;
    }

    // Android `BufferedMediaSource.prepare`: await chunk 0 only — never the whole file.
    let prep = match remote.as_mut() {
        Some(remote) => buf.prepare(&session, &mut cache, remote),
        None => buf.prepare(&session, &mut cache, &mut VaultOnlyRemote),
    };
    if let Err(e) = prep {
        send_done(session, cache, ViewerResult::Failed(e.to_string()));
        return;
    }
    if cancel.load(Ordering::Acquire) {
        send_done(session, cache, ViewerResult::Failed("cancelled".into()));
        return;
    }

    // Prime a tiny read-ahead window (≤2 chunks) like Lite playbackReaders — still not full prefetch.
    let mut scratch = [0u8; 4];
    let _ = match remote.as_mut() {
        Some(remote) => buf.read_at(&session, &mut cache, remote, 0, &mut scratch),
        None => buf.read_at(&session, &mut cache, &mut VaultOnlyRemote, 0, &mut scratch),
    };

    let poster = fetch_thumb_rgba(&session, &mut cache, &item);
    let buffered = count_buffered(&cache, &session, &item);
    let _ = tx.send(ViewerOutcome::VideoProgress {
        generation,
        note: format!(
            "Ready · chunk 0 prepared · {buffered} chunk(s) buffered · seek/play fetches 128 KiB on demand"
        ),
        buffered_chunks: buffered,
        playhead_bytes: 0,
    });

    send_done(
        session,
        cache,
        ViewerResult::Video {
            poster,
            note: format!(
                "Streaming playback ready ({}). {}/{} chunk(s) in vault/RAM — full file only via Save offline.",
                format_bytes_short(item.size),
                buffered,
                item.chunks()
            ),
            buffered_chunks: buffered,
        },
    );
}

/// Demand-fetch one playhead window (seek/play). Does not walk the whole object.
pub fn start_video_range(
    jobs: &mut MediaJobs,
    session: VaultSession,
    media_cache: MediaCache,
    item: MediaItem,
    position: u64,
) -> JobGen {
    jobs.cancel_viewer();
    let generation = jobs.viewer_gen.fetch_add(1, Ordering::AcqRel) + 1;
    let cancel = Arc::new(AtomicBool::new(false));
    jobs.viewer_cancel = Some(Arc::clone(&cancel));
    let (tx, rx) = mpsc::channel();
    jobs.viewer_rx = Some(rx);
    thread::spawn(move || {
        let mut cache = media_cache;
        if cancel.load(Ordering::Acquire) {
            let _ = tx.send(ViewerOutcome::Done {
                generation,
                session,
                media_cache: cache,
                result: ViewerResult::Failed("cancelled".into()),
            });
            return;
        }
        let mut buf = BufferedMediaSource::new(item.clone());
        buf.set_read_ahead(true);
        buf.set_ahead_chunks(2);
        let mut remote = open_remote(&session).ok();
        let mut scratch = vec![0u8; CHUNK_BYTES as usize];
        let read = match remote.as_mut() {
            Some(r) => buf.read_at(&session, &mut cache, r, position, &mut scratch),
            None => buf.read_at(&session, &mut cache, &mut VaultOnlyRemote, position, &mut scratch),
        };
        let buffered = count_buffered(&cache, &session, &item);
        match read {
            Ok(n) => {
                let _ = tx.send(ViewerOutcome::VideoProgress {
                    generation,
                    note: format!(
                        "Seek {} · read {n} B · {buffered} chunk(s) buffered",
                        format_bytes_short(position)
                    ),
                    buffered_chunks: buffered,
                    playhead_bytes: position.saturating_add(n as u64),
                });
                let _ = tx.send(ViewerOutcome::Done {
                    generation,
                    session,
                    media_cache: cache,
                    result: ViewerResult::Video {
                        poster: None,
                        note: format!(
                            "On-demand range ok · playhead {} · {buffered}/{} chunks · leave cancels",
                            format_bytes_short(position),
                            item.chunks()
                        ),
                        buffered_chunks: buffered,
                    },
                });
            }
            Err(e) => {
                let _ = tx.send(ViewerOutcome::Done {
                    generation,
                    session,
                    media_cache: cache,
                    result: ViewerResult::Failed(e.to_string()),
                });
            }
        }
    });
    generation
}

fn count_buffered(cache: &MediaCache, vault: &VaultSession, item: &MediaItem) -> u32 {
    let mut n = 0u32;
    for i in 0..item.chunks() {
        if cache.has_chunk(vault, item, i) {
            n += 1;
        }
    }
    n
}

fn format_bytes_short(n: u64) -> String {
    gallery_core::format_bytes(n)
}

fn open_remote(session: &VaultSession) -> Result<IpcRemote, String> {
    let mut remote = IpcRemote::connect_from_env()?;
    remote
        .hydrate_channels_from_catalog(session.catalog())
        .map_err(|e| e.to_string())?;
    Ok(remote)
}

/// Remote that never fetches — vault/RAM hits only.
struct VaultOnlyRemote;

impl gallery_core::RemoteBytes for VaultOnlyRemote {
    fn max_range(&self) -> u32 {
        CHUNK_BYTES
    }

    fn thumbnail(&mut self, _item: &MediaItem) -> gallery_core::Result<Vec<u8>> {
        Err(gallery_core::VaultError::Catalog("vault-only".into()))
    }

    fn chunk(
        &mut self,
        _item: &MediaItem,
        _index: u32,
    ) -> gallery_core::Result<Vec<u8>> {
        Err(gallery_core::VaultError::Catalog("vault-only".into()))
    }
}
