//! Background media work — never run connector IPC / decrypt loops on the egui thread.
//!
//! Mirrors Android Lite: thumbs decode off-UI; viewer `prepare` waits for chunk 0 only;
//! video playback prefetches the next 128 KiB chunks on an I/O thread while the
//! decoder only waits for the chunk it is reading. Cancel on leave.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use gallery_core::{
    decode_rgba, drive_playback, open_source, video_still_png, BufferedMediaSource, DownloadQueue,
    MediaCache, MediaItem, RemoteBytes, RgbaImage, StepOutcome, VaultSession, CHUNK_BYTES,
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
        pts_ms: u64,
        duration_ms: u64,
    },
    /// Decoded RGBA frame (play / seek). Session stays on the worker until [`Done`].
    VideoFrame {
        generation: JobGen,
        image: RgbaImage,
        pts_ms: u64,
        duration_ms: u64,
        buffered_chunks: u32,
    },
}

pub enum ViewerResult {
    Image(RgbaImage),
    /// Progressive H.264 decode primed (chunk-fed). Full file was **not** assembled.
    Video {
        frame: Option<RgbaImage>,
        pts_ms: u64,
        duration_ms: u64,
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

    pub fn start_thumb(&mut self, session: VaultSession, media_cache: MediaCache, item: MediaItem) {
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
        // Caller must wait until `!viewer_busy()` so the previous worker can
        // reclaim VaultSession via Done. Soft-cancel only arms the cancel flag.
        self.cancel_viewer();
        debug_assert!(
            self.viewer_rx.is_none(),
            "open_viewer while a previous viewer job still holds the session"
        );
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

    /// Ask the viewer worker to stop. Keeps `viewer_rx` so [`ViewerOutcome::Done`]
    /// can return `VaultSession` + `MediaCache` to the UI thread.
    ///
    /// Dropping the receiver here used to leak the session: the shell then saw
    /// `session == None` while still unlocked and mis-labeled it "Vault locked."
    pub fn cancel_viewer(&mut self) {
        if let Some(c) = &self.viewer_cancel {
            c.store(true, Ordering::Release);
        }
        self.viewer_gen.fetch_add(1, Ordering::AcqRel);
    }

    /// Drop the viewer receiver without reclaiming — only for real vault lock /
    /// shutdown where the in-RAM key is discarded anyway.
    pub fn discard_viewer(&mut self) {
        if let Some(c) = self.viewer_cancel.take() {
            c.store(true, Ordering::Release);
        }
        self.viewer_gen.fetch_add(1, Ordering::AcqRel);
        self.viewer_rx = None;
    }

    /// Soft-stop playback but keep the receiver so the worker can return the session.
    pub fn signal_viewer_cancel(&mut self) {
        if let Some(c) = &self.viewer_cancel {
            c.store(true, Ordering::Release);
        }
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
    if let Some(img) = cached_image_preview(session, cache, item) {
        return Some(img);
    }
    // Android `rememberVideoThumbnail(allowRemote = false)` when the bytes are
    // already in the vault (after a view, or a partial download).
    if item.is_video() && cache.has_chunk(session, item, 0) {
        if let Some(img) = store_video_still(session, cache, &mut VaultOnlyRemote, item) {
            return Some(img);
        }
    }
    let mut remote = IpcRemote::connect_from_env().ok()?;
    let _ = remote.hydrate_channels_from_catalog(session.catalog());
    if let Ok(bytes) = remote.thumbnail(item) {
        if let Ok(img) = decode_rgba(&bytes) {
            let _ = cache.store_thumbnail(session, item, &bytes);
            return Some(img);
        }
    }
    // Connector thumbs for MP4 are a file prefix, not a bitmap. Android falls
    // through to a decoded still; we do the same, fetching only the preview budget.
    if item.is_video() {
        return store_video_still(session, cache, &mut remote, item);
    }
    None
}

fn cached_image_preview(
    session: &VaultSession,
    cache: &mut MediaCache,
    item: &MediaItem,
) -> Option<RgbaImage> {
    let bytes = cache.cached_preview(session, item).ok()??;
    match decode_rgba(&bytes) {
        Ok(img) => Some(img),
        Err(_) => {
            let _ = cache.discard_thumbnail(session, item);
            None
        }
    }
}

fn store_video_still<S: RemoteBytes>(
    session: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
) -> Option<RgbaImage> {
    let png = video_still_png(session, cache, remote, item).ok()?;
    let img = decode_rgba(&png).ok()?;
    let _ = cache.store_thumbnail(session, item, &png);
    Some(img)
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
            match buf
                .prepare(&session, &mut cache, &mut VaultOnlyRemote)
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

    if cancel.load(Ordering::Acquire) {
        send_done(session, cache, ViewerResult::Failed("cancelled".into()));
        return;
    }

    // Autoplay on open (Android Lite parity): prepare once, demux once, first
    // frame ASAP, then keep playing in the same job. Do not prime+Done and force
    // the user to press Play (that used to re-prepare and reopen the demuxer).
    //
    // Android ViewerActivity shows a small indeterminate spinner — not a
    // "Preparing video…" stall label — until the first rendered frame.
    // A cache miss dials the connector (and redials if that session is refused).
    // VaultOnlyRemote is offline-only; using it here killed playback at the
    // first uncached sample with `catalog error: vault-only`.
    let mut remote = live_remote(&session);
    let _ = tx.send(ViewerOutcome::VideoProgress {
        generation,
        note: String::new(),
        buffered_chunks: count_buffered(&cache, &session, &item),
        pts_ms: 0,
        duration_ms: u64::from(item.duration).saturating_mul(1000),
    });

    if let Err(e) = ensure_prepared(&session, &mut cache, &mut remote, &item) {
        send_done(session, cache, ViewerResult::Failed(e));
        return;
    }
    if cancel.load(Ordering::Acquire) {
        send_done(session, cache, ViewerResult::Failed("cancelled".into()));
        return;
    }

    let _ = tx.send(ViewerOutcome::VideoProgress {
        generation,
        note: String::new(),
        buffered_chunks: count_buffered(&cache, &session, &item),
        pts_ms: 0,
        duration_ms: u64::from(item.duration).saturating_mul(1000),
    });

    let result = play_video_loop(
        &session,
        &mut cache,
        &mut remote,
        &item,
        Arc::clone(&cancel),
        0,
        &tx,
        generation,
    );

    let buffered = count_buffered(&cache, &session, &item);
    match result {
        Ok((pts_ms, duration_ms)) => {
            send_done(
                session,
                cache,
                ViewerResult::Video {
                    frame: None,
                    pts_ms,
                    duration_ms,
                    note: format!(
                        "Paused/ended · {pts_ms} ms · {buffered}/{} chunk(s)",
                        item.chunks()
                    ),
                    buffered_chunks: buffered,
                },
            );
        }
        Err(e) => send_done(session, cache, ViewerResult::Failed(e)),
    }
}

/// Seek to `target_ms` and decode one frame (progressive chunk reads).
pub fn start_video_seek(
    jobs: &mut MediaJobs,
    session: VaultSession,
    media_cache: MediaCache,
    item: MediaItem,
    target_ms: u64,
) -> JobGen {
    // Caller must wait until `!viewer_busy()` so the prior job can reclaim.
    jobs.cancel_viewer();
    debug_assert!(
        jobs.viewer_rx.is_none(),
        "start_video_seek while a previous viewer job still holds the session"
    );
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
        let mut remote = live_remote(&session);
        let decoded = decode_video_at_inner(
            &session,
            &mut cache,
            &mut remote,
            &item,
            Arc::clone(&cancel),
            target_ms,
            true,
            &tx,
            generation,
        );
        match decoded {
            Ok((frame, pts_ms, duration_ms, buffered)) => {
                let _ = tx.send(ViewerOutcome::VideoFrame {
                    generation,
                    image: frame.clone(),
                    pts_ms,
                    duration_ms,
                    buffered_chunks: buffered,
                });
                let _ = tx.send(ViewerOutcome::Done {
                    generation,
                    session,
                    media_cache: cache,
                    result: ViewerResult::Video {
                        frame: Some(frame),
                        pts_ms,
                        duration_ms,
                        note: format!("Seek {pts_ms} ms · {buffered}/{} chunks", item.chunks()),
                        buffered_chunks: buffered,
                    },
                });
            }
            Err(e) => {
                let _ = tx.send(ViewerOutcome::Done {
                    generation,
                    session,
                    media_cache: cache,
                    result: ViewerResult::Failed(e),
                });
            }
        }
    });
    generation
}

/// Play forward from `from_ms`, streaming decoded frames until end or cancel.
pub fn start_video_play(
    jobs: &mut MediaJobs,
    session: VaultSession,
    media_cache: MediaCache,
    item: MediaItem,
    from_ms: u64,
) -> JobGen {
    // Caller must wait until `!viewer_busy()` so the prior job can reclaim.
    jobs.cancel_viewer();
    debug_assert!(
        jobs.viewer_rx.is_none(),
        "start_video_play while a previous viewer job still holds the session"
    );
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

        let mut remote = live_remote(&session);

        // Skip IPC/vault re-fetch when open already primed chunk 0 (avoid double-prepare).
        if let Err(e) = ensure_prepared(&session, &mut cache, &mut remote, &item) {
            let _ = tx.send(ViewerOutcome::Done {
                generation,
                session,
                media_cache: cache,
                result: ViewerResult::Failed(e),
            });
            return;
        }

        let result = play_video_loop(
            &session,
            &mut cache,
            &mut remote,
            &item,
            Arc::clone(&cancel),
            from_ms,
            &tx,
            generation,
        );

        let buffered = count_buffered(&cache, &session, &item);
        match result {
            Ok((pts_ms, duration_ms)) => {
                let _ = tx.send(ViewerOutcome::Done {
                    generation,
                    session,
                    media_cache: cache,
                    result: ViewerResult::Video {
                        frame: None,
                        pts_ms,
                        duration_ms,
                        note: format!(
                            "Paused/ended · {pts_ms} ms · {buffered}/{} chunks",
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
                    result: ViewerResult::Failed(e),
                });
            }
        }
    });
    generation
}

fn decode_video_at_inner<S: gallery_core::RemoteBytes>(
    session: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
    cancel: Arc<AtomicBool>,
    target_ms: u64,
    do_seek: bool,
    tx: &Sender<ViewerOutcome>,
    generation: JobGen,
) -> std::result::Result<(RgbaImage, u64, u64, u32), String> {
    let (image, pts_ms, duration_ms, buffered) = drive_playback(
        session,
        cache,
        remote,
        item,
        Arc::clone(&cancel),
        |source| {
            let level = source.buffered_counter();
            let flag = source.cancel_flag();
            let mut player = open_source(source, flag).map_err(|e| e.to_string())?;
            let duration_ms = player
                .duration_ms()
                .max(u64::from(item.duration).saturating_mul(1000));
            let frame = if do_seek || target_ms > 0 {
                player
                    .seek_ms(target_ms)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "no frame at seek position".to_string())?
            } else {
                player
                    .next_frame()
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "no video frame decoded (need H.264/MP4)".to_string())?
            };
            Ok::<_, String>((
                frame.image,
                frame.pts_ms,
                duration_ms,
                level.load(Ordering::Relaxed),
            ))
        },
    )?;
    let _ = tx.send(ViewerOutcome::VideoProgress {
        generation,
        note: format!("Frame @ {pts_ms} ms / {duration_ms} ms · {buffered} chunk(s)"),
        buffered_chunks: buffered,
        pts_ms,
        duration_ms,
    });
    Ok((image, pts_ms, duration_ms, buffered))
}

fn play_video_loop<S: gallery_core::RemoteBytes>(
    session: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
    cancel: Arc<AtomicBool>,
    from_ms: u64,
    tx: &Sender<ViewerOutcome>,
    generation: JobGen,
) -> std::result::Result<(u64, u64), String> {
    // Snapshot before the demuxer borrows `cache` for the whole play loop.
    let buffered_at_open = count_buffered(cache, session, item);
    let _ = tx.send(ViewerOutcome::VideoProgress {
        generation,
        note: format!(
            "Playing · {} · {buffered_at_open}/{} chunk(s)",
            format_bytes_short(item.size),
            item.chunks()
        ),
        buffered_chunks: buffered_at_open,
        pts_ms: from_ms,
        duration_ms: u64::from(item.duration).saturating_mul(1000),
    });

    drive_playback(
        session,
        cache,
        remote,
        item,
        Arc::clone(&cancel),
        |source| {
            let level = source.buffered_counter();
            let flag = source.cancel_flag();
            let mut player = open_source(source, Arc::clone(&flag)).map_err(|e| e.to_string())?;
            let duration_ms = player
                .duration_ms()
                .max(u64::from(item.duration).saturating_mul(1000));
            let buffered_now = level.load(Ordering::Relaxed).max(buffered_at_open);

            // Refresh duration once the demuxer is open (catalog duration may be stale/0).
            let _ = tx.send(ViewerOutcome::VideoProgress {
                generation,
                note: format!(
                    "Playing · {} · {buffered_now}/{} chunk(s)",
                    format_bytes_short(item.size),
                    item.chunks()
                ),
                buffered_chunks: buffered_now,
                pts_ms: from_ms,
                duration_ms,
            });

            let mut last_pts = 0u64;
            if from_ms > 0 {
                match player.seek_ms(from_ms) {
                    Ok(Some(frame)) => {
                        last_pts = frame.pts_ms;
                        let _ = tx.send(ViewerOutcome::VideoFrame {
                            generation,
                            image: frame.image,
                            pts_ms: frame.pts_ms,
                            duration_ms,
                            buffered_chunks: level.load(Ordering::Relaxed),
                        });
                    }
                    Ok(None) => {}
                    Err(e) => {
                        if cancel.load(Ordering::Acquire) {
                            return Ok((last_pts, duration_ms));
                        }
                        return Err(e.to_string());
                    }
                }
            } else {
                // First decoded frame ASAP — no PTS pacing before the UI sees motion.
                match player.next_frame() {
                    Ok(Some(frame)) => {
                        last_pts = frame.pts_ms;
                        let _ = tx.send(ViewerOutcome::VideoFrame {
                            generation,
                            image: frame.image,
                            pts_ms: frame.pts_ms,
                            duration_ms,
                            buffered_chunks: level.load(Ordering::Relaxed),
                        });
                    }
                    Ok(None) => {
                        return Err("no video frame decoded (need H.264/MP4)".into());
                    }
                    Err(e) => {
                        if cancel.load(Ordering::Acquire) {
                            return Ok((last_pts, duration_ms));
                        }
                        return Err(e.to_string());
                    }
                }
            }

            let wall_start = std::time::Instant::now();
            let pts_origin = last_pts;

            while !cancel.load(Ordering::Acquire) {
                let frame = match player.next_frame() {
                    Ok(Some(frame)) => frame,
                    Ok(None) => break,
                    Err(e) => {
                        // Leave / pause sets the cancel flag while a read is in flight.
                        if cancel.load(Ordering::Acquire) {
                            break;
                        }
                        return Err(e.to_string());
                    }
                };
                // Pace to presentation timestamps (cap catch-up sleeps).
                let target =
                    wall_start + Duration::from_millis(frame.pts_ms.saturating_sub(pts_origin));
                let now = std::time::Instant::now();
                if target > now {
                    let wait = (target - now).min(Duration::from_millis(80));
                    let slice = Duration::from_millis(10);
                    let mut left = wait;
                    while left > Duration::ZERO && !cancel.load(Ordering::Acquire) {
                        let step = left.min(slice);
                        thread::sleep(step);
                        left = left.saturating_sub(step);
                    }
                }
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                last_pts = frame.pts_ms;
                if tx
                    .send(ViewerOutcome::VideoFrame {
                        generation,
                        image: frame.image,
                        pts_ms: frame.pts_ms,
                        duration_ms,
                        buffered_chunks: level.load(Ordering::Relaxed),
                    })
                    .is_err()
                {
                    break;
                }
            }
            Ok((last_pts, duration_ms))
        },
    )
}

/// Ensure chunk 0 is present. No-ops when open/play already cached it (no double-prepare).
fn ensure_prepared<S: RemoteBytes>(
    session: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
) -> std::result::Result<(), String> {
    if item.size == 0 || item.chunks() == 0 || cache.has_chunk(session, item, 0) {
        return Ok(());
    }
    BufferedMediaSource::new(item.clone())
        .prepare(session, cache, remote)
        .map_err(|e| e.to_string())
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

/// Playback remote: cache misses dial the connector, including after a refused
/// session. Not [`VaultOnlyRemote`] — that hard-fails a hole while we are online.
struct LiveRemote<S, F> {
    inner: Option<S>,
    connect: F,
}

impl<S, F> LiveRemote<S, F>
where
    F: FnMut() -> std::result::Result<S, String>,
{
    fn new(connect: F) -> Self {
        Self {
            inner: None,
            connect,
        }
    }

    fn connect_once(&mut self) -> gallery_core::Result<()> {
        if self.inner.is_some() {
            return Ok(());
        }
        match (self.connect)() {
            Ok(remote) => {
                self.inner = Some(remote);
                Ok(())
            }
            Err(e) => Err(gallery_core::VaultError::Catalog(e)),
        }
    }

    fn call<T>(
        &mut self,
        op: impl Fn(&mut S) -> gallery_core::Result<T>,
    ) -> gallery_core::Result<T> {
        if self.connect_once().is_err() {
            // The pipe may have been busy at the first dial. Try once more
            // before treating the miss as offline.
            self.inner = None;
            self.connect_once()?;
        }
        match op(self.inner.as_mut().expect("connected")) {
            Ok(value) => Ok(value),
            Err(_) => {
                // Drop the dead session and dial again. Android `MediaCache.chunk`
                // falls through to `source.chunk` / `rangeBlocks` on a cache miss;
                // a refused pipe must not stick as an offline error.
                self.inner = None;
                self.connect_once()?;
                op(self.inner.as_mut().expect("reconnected"))
            }
        }
    }
}

fn live_remote(
    session: &VaultSession,
) -> LiveRemote<IpcRemote, impl FnMut() -> std::result::Result<IpcRemote, String>> {
    let channels: Vec<(i64, String)> = session
        .catalog()
        .list_channels()
        .unwrap_or_default()
        .into_iter()
        .filter(|ch| !ch.remote_key.is_empty())
        .map(|ch| (ch.id, ch.remote_key))
        .collect();
    LiveRemote::new(move || {
        let mut remote = IpcRemote::connect_from_env()?;
        for (id, key) in &channels {
            remote.register_channel(*id, key.clone());
        }
        Ok(remote)
    })
}

impl<S, F> gallery_core::RemoteBytes for LiveRemote<S, F>
where
    S: gallery_core::RemoteBytes,
    F: FnMut() -> std::result::Result<S, String>,
{
    fn max_range(&self) -> u32 {
        CHUNK_BYTES
    }

    fn thumbnail(&mut self, item: &MediaItem) -> gallery_core::Result<Vec<u8>> {
        self.call(|remote| remote.thumbnail(item))
    }

    fn chunk(&mut self, item: &MediaItem, index: u32) -> gallery_core::Result<Vec<u8>> {
        self.call(|remote| remote.chunk(item, index))
    }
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

    fn chunk(&mut self, _item: &MediaItem, _index: u32) -> gallery_core::Result<Vec<u8>> {
        Err(gallery_core::VaultError::Catalog("vault-only".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn sample_item() -> MediaItem {
        MediaItem {
            id: 1,
            channel: 1,
            name: "photo.jpg".into(),
            mime: "image/jpeg".into(),
            size: 100,
            date: 0,
            width: 1,
            height: 1,
            duration: 0,
            revision: "r1".into(),
            content_key: String::new(),
        }
    }

    fn temp_session() -> (std::path::PathBuf, VaultSession) {
        let dir = std::env::temp_dir().join(format!(
            "gallery-ui-viewer-reclaim-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let session = VaultSession::create(&dir, b"4242", None).unwrap();
        (dir, session)
    }

    #[test]
    fn cancel_viewer_keeps_rx_so_session_is_reclaimed() {
        let (dir, session) = temp_session();
        let mut jobs = MediaJobs::new();
        let _ = jobs.open_viewer(session, MediaCache::memory_only(), sample_item());
        assert!(jobs.viewer_busy());
        jobs.cancel_viewer();
        // Soft cancel must not drop the receiver — that was the leave-video leak.
        assert!(
            jobs.viewer_busy(),
            "cancel_viewer must keep viewer_rx for VaultSession reclaim"
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut reclaimed = false;
        while Instant::now() < deadline {
            match jobs.poll_viewer() {
                Some(ViewerOutcome::Done { session, .. }) => {
                    let _ = session.catalog().setting("reclaim");
                    reclaimed = true;
                    break;
                }
                Some(_) => {}
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
        assert!(
            reclaimed,
            "cancelled viewer must return VaultSession via Done"
        );
        assert!(!jobs.viewer_busy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discard_viewer_drops_rx_for_real_lock() {
        let (dir, session) = temp_session();
        let mut jobs = MediaJobs::new();
        let _ = jobs.open_viewer(session, MediaCache::memory_only(), sample_item());
        assert!(jobs.viewer_busy());
        jobs.discard_viewer();
        assert!(!jobs.viewer_busy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_video_autoplays_first_frame_before_done() {
        // Seed vault with the faststart demo MP4 so open can prepare without IPC.
        static DEMO: &[u8] = include_bytes!("../../gallery-core/src/testdata_demo.mp4");
        let (dir, session) = temp_session();
        let item = MediaItem {
            id: 1003,
            channel: 1,
            name: "demo-stream.mp4".into(),
            mime: "video/mp4".into(),
            size: DEMO.len() as u64,
            date: 0,
            width: 320,
            height: 240,
            duration: 8,
            revision: "rev-demo".into(),
            content_key: String::new(),
        };
        for i in 0..item.chunks() {
            let start = (i as usize) * CHUNK_BYTES as usize;
            let end = (start + CHUNK_BYTES as usize).min(DEMO.len());
            session
                .put_chunk(&item.media_chunk_id(i), &DEMO[start..end])
                .unwrap();
        }

        let mut jobs = MediaJobs::new();
        let t0 = Instant::now();
        let _ = jobs.open_viewer(session, MediaCache::new(), item);
        assert!(jobs.viewer_busy());

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut saw_frame = false;
        let mut frame_at = None;
        let mut done = false;
        while Instant::now() < deadline && !done {
            match jobs.poll_viewer() {
                Some(ViewerOutcome::VideoFrame { .. }) => {
                    if !saw_frame {
                        saw_frame = true;
                        frame_at = Some(t0.elapsed());
                        // Soft-cancel after first frame — proves autoplay started
                        // without waiting for a separate Play job.
                        jobs.signal_viewer_cancel();
                    }
                }
                Some(ViewerOutcome::Done { .. }) => {
                    done = true;
                }
                Some(_) => {}
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(saw_frame, "open must emit a decoded frame (autoplay)");
        assert!(
            done,
            "cancel after first frame must reclaim session via Done"
        );
        let ms = frame_at.expect("timed").as_millis();
        // Faststart fixture + vault hits should be well under a few seconds.
        assert!(
            ms < 5_000,
            "first frame took {ms} ms — expected quick progressive open"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_range_reconnects_instead_of_vault_only() {
        let item = MediaItem {
            id: 7,
            channel: 3,
            name: "clip.mp4".into(),
            mime: "video/mp4".into(),
            size: u64::from(CHUNK_BYTES) * 4,
            date: 0,
            width: 1280,
            height: 720,
            duration: 12,
            revision: "rev".into(),
            content_key: String::new(),
        };
        let connects = std::sync::Arc::new(std::sync::Mutex::new(0u32));
        let counter = std::sync::Arc::clone(&connects);
        let mut remote = LiveRemote::new(move || {
            let mut n = counter.lock().expect("connects");
            *n += 1;
            let attempt = *n;
            drop(n);
            if attempt == 1 {
                Err("pipe busy".into())
            } else {
                Ok(ScriptedRemote {
                    fail_chunk: false,
                    bytes: b"RANGE".to_vec(),
                })
            }
        });
        let got = remote
            .chunk(&item, 3)
            .expect("online miss must fetch via connector, not vault-only");
        assert_eq!(got, b"RANGE");
        assert!(
            *connects.lock().unwrap() >= 2,
            "did not open a second connector session after the busy pipe"
        );

        let connects = std::sync::Arc::new(std::sync::Mutex::new(0u32));
        let counter = std::sync::Arc::clone(&connects);
        let mut remote = LiveRemote::new(move || {
            let mut n = counter.lock().expect("connects");
            *n += 1;
            let attempt = *n;
            drop(n);
            Ok(ScriptedRemote {
                fail_chunk: attempt == 1,
                bytes: b"RANGE".to_vec(),
            })
        });
        let got = remote
            .chunk(&item, 2)
            .expect("dropped session must refetch the range");
        assert_eq!(got, b"RANGE");
        assert!(*connects.lock().unwrap() >= 2);
    }

    struct ScriptedRemote {
        fail_chunk: bool,
        bytes: Vec<u8>,
    }

    impl gallery_core::RemoteBytes for ScriptedRemote {
        fn max_range(&self) -> u32 {
            CHUNK_BYTES
        }

        fn thumbnail(&mut self, _item: &MediaItem) -> gallery_core::Result<Vec<u8>> {
            Err(gallery_core::VaultError::Catalog("no thumb".into()))
        }

        fn chunk(&mut self, _item: &MediaItem, _index: u32) -> gallery_core::Result<Vec<u8>> {
            if self.fail_chunk {
                return Err(gallery_core::VaultError::Catalog("session dropped".into()));
            }
            Ok(self.bytes.clone())
        }
    }
}
