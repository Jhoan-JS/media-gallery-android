//! Background media work — never run connector IPC / decrypt loops on the egui thread.
//!
//! Mirrors Android Lite: thumbs decode off-UI; viewer `prepare` waits for chunk 0 only;
//! video playback prefetches the next 128 KiB chunks on an I/O thread while the
//! decoder only waits for the chunk it is reading. Cancel on leave.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use gallery_core::download::Transfer;
use gallery_core::vault::VaultAccess;
use gallery_core::{
    decode_rgba, drive_playback, video_still_png, DownloadQueue, MediaCache, MediaItem,
    RemoteBytes, RgbaImage, SourceKind, StepOutcome, VaultError, VaultSession, CHUNK_BYTES,
};

use crate::ipc_bridge::{check_cancel, IpcRemote, SharedConnector};

/// Generation counter so stale jobs cannot clobber a newer viewer open.
pub type JobGen = u64;

/// Android Lite `State.gridPreviews` — two low-priority workers for grid thumbs.
const THUMB_WORKERS: usize = 2;

/// Soft attempts per item while Sync holds the connector for a catalogue page.
const PAGE_THUMB_ATTEMPTS: u8 = 3;

/// Whether a grid thumb job may dial the connector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbFetchMode {
    /// Vault / RAM first, then live IPC (normal Library browsing).
    Live,
    /// Vault / RAM only — used while Sync page-gates thumbs so UI workers do not
    /// fight the single connector handler (`SourceUnavailable` after 5s).
    VaultOnly,
}

pub struct MediaJobs {
    thumb_tx: Sender<ThumbOutcome>,
    thumb_rx: Receiver<ThumbOutcome>,
    /// In-flight thumb jobs keyed by `MediaItem::cache_key` (cancel flags).
    thumb_inflight: HashMap<String, Arc<AtomicBool>>,
    viewer_rx: Option<Receiver<ViewerOutcome>>,
    viewer_cancel: Option<Arc<AtomicBool>>,
    viewer_closed: Option<Arc<AtomicBool>>,
    video: Option<Arc<Mutex<VideoMailbox>>>,
    viewer_gen: JobGen,
    download_rx: Option<Receiver<DownloadOutcome>>,
    download_tx: Option<Sender<DownloadCommand>>,
    background_cancel: Arc<AtomicBool>,
}

pub struct ThumbOutcome {
    pub cache_key: String,
    pub image: gallery_core::Result<Option<RgbaImage>>,
}

pub enum ViewerOutcome {
    Done {
        generation: JobGen,
        result: ViewerResult,
    },
    Video(VideoUpdate),
}

pub struct VideoUpdate {
    pub generation: JobGen,
    pub frame: Option<RgbaImage>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub buffering: bool,
    pub ended: bool,
}

struct VideoMailbox {
    playing: bool,
    seek: Option<(u64, bool)>,
    render_size: (u32, u32),
    volume: f32,
    update: Option<VideoUpdate>,
}

impl VideoMailbox {
    fn set_update(&mut self, mut update: VideoUpdate) {
        // Keep only the latest frame across egui paints. A clock update may
        // arrive between receiving a frame and the next paint.
        if update.frame.is_none() {
            update.frame = self
                .update
                .as_mut()
                .and_then(|previous| previous.frame.take());
        }
        self.update = Some(update);
    }
}

pub enum ViewerResult {
    Image(RgbaImage),
    Stopped,
    Failed(String),
}

pub struct DownloadOutcome {
    pub transfer: Option<Transfer>,
    pub running: bool,
    pub notice: Option<String>,
}

pub enum DownloadCommand {
    Enqueue(MediaItem),
    PauseAll,
    ResumeAll,
    CancelAll,
    Pause(i64, i64),
    Resume(i64, i64),
    Cancel(i64, i64),
    Prioritize(i64, i64),
    RemoveOffline(MediaItem),
}

impl MediaJobs {
    pub fn new() -> Self {
        let (thumb_tx, thumb_rx) = mpsc::channel();
        Self {
            thumb_tx,
            thumb_rx,
            thumb_inflight: HashMap::new(),
            viewer_rx: None,
            viewer_cancel: None,
            viewer_closed: None,
            video: None,
            viewer_gen: 0,
            download_rx: None,
            download_tx: None,
            background_cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn background_cancel(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.background_cancel)
    }

    pub fn thumb_busy(&self) -> bool {
        !self.thumb_inflight.is_empty()
    }

    /// Free slots in the grid-preview pool (Android `gridPreviews` size = 2).
    pub fn thumb_slots_free(&self) -> usize {
        THUMB_WORKERS.saturating_sub(self.thumb_inflight.len())
    }

    pub fn thumb_inflight(&self, cache_key: &str) -> bool {
        self.thumb_inflight.contains_key(cache_key)
    }

    pub fn viewer_busy(&self) -> bool {
        self.viewer_rx.is_some()
    }

    pub fn start_thumb(
        &mut self,
        access: VaultAccess,
        connector: SharedConnector,
        item: MediaItem,
        mode: ThumbFetchMode,
    ) {
        // Keep IPC free while the viewer owns the connector path.
        if self.viewer_busy() {
            return;
        }
        let key = item.cache_key();
        if self.thumb_inflight.contains_key(&key) {
            return;
        }
        if self.thumb_inflight.len() >= THUMB_WORKERS {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.thumb_inflight.insert(key.clone(), Arc::clone(&cancel));
        let tx = self.thumb_tx.clone();
        thread::spawn(move || {
            let image = access.open().and_then(|session| {
                fetch_thumb_rgba(
                    &session,
                    &mut MediaCache::new(),
                    &item,
                    connector,
                    Arc::clone(&cancel),
                    mode,
                )
            });
            let image = if cancel.load(Ordering::Acquire) {
                Err(VaultError::Locked)
            } else {
                image
            };
            let _ = tx.send(ThumbOutcome {
                cache_key: key,
                image,
            });
        });
    }

    pub fn poll_thumb(&mut self) -> Option<ThumbOutcome> {
        match self.thumb_rx.try_recv() {
            Ok(out) => {
                self.thumb_inflight.remove(&out.cache_key);
                Some(out)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => None,
        }
    }

    pub fn open_viewer(
        &mut self,
        access: VaultAccess,
        connector: SharedConnector,
        item: MediaItem,
        initial_position_ms: u64,
        playing: bool,
        volume: f32,
        ctx: eframe::egui::Context,
    ) -> JobGen {
        debug_assert!(!self.viewer_busy());
        self.cancel_thumbnails();
        self.viewer_gen += 1;
        let generation = self.viewer_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.viewer_cancel = Some(Arc::clone(&cancel));
        let closed = Arc::new(AtomicBool::new(false));
        self.viewer_closed = Some(Arc::clone(&closed));
        let (tx, rx) = mpsc::channel();
        self.viewer_rx = Some(rx);
        let video = item.is_video().then(|| {
            Arc::new(Mutex::new(VideoMailbox {
                playing,
                seek: (initial_position_ms > 0).then_some((initial_position_ms, false)),
                render_size: (0, 0),
                volume,
                update: None,
            }))
        });
        self.video = video.clone();
        thread::spawn(move || {
            run_viewer_job(
                generation, access, connector, item, cancel, closed, tx, video, ctx,
            );
        });
        generation
    }

    fn cancel_thumbnails(&mut self) {
        for cancel in self.thumb_inflight.values() {
            cancel.store(true, Ordering::Release);
        }
        // Outcomes still arrive on `thumb_rx`; `poll_thumb` clears the slots.
    }

    pub fn cancel_viewer(&mut self) {
        if let Some(closed) = &self.viewer_closed {
            closed.store(true, Ordering::Release);
        }
        if let Some(cancel) = &self.viewer_cancel {
            cancel.store(true, Ordering::Release);
        }
    }

    pub fn set_video_playing(&self, playing: bool) {
        if let Some(video) = &self.video {
            video.lock().expect("video mailbox").playing = playing;
        }
    }

    pub fn set_video_render_size(&self, width: u32, height: u32) {
        if let Some(video) = &self.video {
            video.lock().expect("video mailbox").render_size = (width, height);
        }
    }

    pub fn seek_video(&self, position_ms: u64) {
        if let Some(video) = &self.video {
            let mut mailbox = video.lock().expect("video mailbox");
            mailbox.seek = Some((position_ms, true));
            mailbox.update = None;
        }
    }

    pub fn set_video_volume(&self, volume: f32) {
        if let Some(video) = &self.video {
            video.lock().expect("video mailbox").volume = volume;
        }
    }

    pub fn poll_viewer(&mut self) -> Option<ViewerOutcome> {
        let rx = self.viewer_rx.as_ref()?;
        match rx.try_recv() {
            Ok(out) => {
                self.viewer_rx = None;
                self.viewer_cancel = None;
                self.viewer_closed = None;
                self.video = None;
                Some(out)
            }
            Err(mpsc::TryRecvError::Empty) => self
                .video
                .as_ref()
                .and_then(|video| video.lock().expect("video mailbox").update.take())
                .map(ViewerOutcome::Video),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.viewer_rx = None;
                self.viewer_cancel = None;
                self.viewer_closed = None;
                self.video = None;
                None
            }
        }
    }

    pub fn start_downloads(
        &mut self,
        access: VaultAccess,
        connector: SharedConnector,
        ctx: eframe::egui::Context,
    ) {
        if self.download_tx.is_some() {
            return;
        }
        let (tx, commands) = mpsc::channel();
        let (outcomes, rx) = mpsc::channel();
        self.download_tx = Some(tx);
        self.download_rx = Some(rx);
        let cancel = self.background_cancel();
        thread::spawn(move || {
            let emit = |outcome| {
                let sent = outcomes.send(outcome).is_ok();
                ctx.request_repaint();
                sent
            };
            if let Err(error) = run_downloads(access, connector, cancel, commands, &emit) {
                if matches!(error, VaultError::Locked) {
                    return;
                }
                emit(DownloadOutcome {
                    transfer: None,
                    running: false,
                    notice: Some(format!("Download error: {error}")),
                });
            }
        });
    }

    pub fn download_command(&self, command: DownloadCommand) -> bool {
        self.download_tx
            .as_ref()
            .is_some_and(|tx| tx.send(command).is_ok())
    }

    pub fn poll_download(&mut self) -> Option<DownloadOutcome> {
        match self.download_rx.as_ref()?.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.download_rx = None;
                self.download_tx = None;
                None
            }
        }
    }
}

impl Drop for MediaJobs {
    fn drop(&mut self) {
        self.cancel_thumbnails();
        self.cancel_viewer();
        self.background_cancel.store(true, Ordering::Release);
    }
}

fn run_downloads(
    access: VaultAccess,
    connector: SharedConnector,
    cancel: Arc<AtomicBool>,
    commands: Receiver<DownloadCommand>,
    emit: impl Fn(DownloadOutcome) -> bool,
) -> gallery_core::Result<()> {
    let session = access.open()?;
    let _guard = loop {
        check_cancel(&cancel)?;
        if let Some(guard) = session.try_download_worker()? {
            break guard;
        }
        thread::sleep(Duration::from_millis(20));
    };
    DownloadQueue::on_unlock(&session)?;
    let mut queue = DownloadQueue::new();
    let mut cache = MediaCache::new();
    let mut remote = live_remote(&session, connector, Arc::clone(&cancel));
    let mut command = None;
    queue.wake();
    let mut last_emit = std::time::Instant::now();
    let mut failures = 0;
    while !cancel.load(Ordering::Acquire) {
        let mut notice = None;
        for action in command.take().into_iter().chain(commands.try_iter()) {
            check_cancel(&cancel)?;
            notice = Some(
                apply_download(&session, &mut cache, &mut queue, action)
                    .unwrap_or_else(|error| format!("Download error: {error}")),
            );
            failures = 0;
        }
        let mut delay = None;
        let step = if queue.running {
            match queue.step(&session, &mut cache, &mut remote) {
                Ok(step) => {
                    failures = 0;
                    step
                }
                Err(VaultError::Connector {
                    ref message,
                    retryable: true,
                }) if failures < 2 => {
                    failures += 1;
                    notice = Some(format!("Reconnecting downloads: {message}"));
                    delay = Some(Duration::from_millis(500 * failures));
                    StepOutcome::Progress
                }
                Err(error) => {
                    queue.running = false;
                    notice = Some(format!("Download error: {error}"));
                    StepOutcome::Idle
                }
            }
        } else {
            StepOutcome::Idle
        };
        if notice.is_some()
            || step != StepOutcome::Progress
            || last_emit.elapsed() >= Duration::from_millis(120)
        {
            let outcome = DownloadOutcome {
                transfer: queue.transfer().cloned(),
                running: queue.running,
                notice,
            };
            last_emit = std::time::Instant::now();
            if !emit(outcome) {
                return Ok(());
            }
        }
        if let Some(delay) =
            delay.or_else(|| (!queue.running).then_some(Duration::from_millis(100)))
        {
            match commands.recv_timeout(delay) {
                Ok(action) => command = Some(action),
                Err(mpsc::RecvTimeoutError::Timeout) if !queue.running => {
                    // Wait for work without redrawing an idle queue.
                    while !cancel.load(Ordering::Acquire) {
                        match commands.recv_timeout(Duration::from_millis(100)) {
                            Ok(action) => {
                                command = Some(action);
                                break;
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }
    Ok(())
}

fn apply_download(
    session: &VaultSession,
    cache: &mut MediaCache,
    queue: &mut DownloadQueue,
    command: DownloadCommand,
) -> gallery_core::Result<String> {
    use DownloadCommand::*;
    let notice = match command {
        Enqueue(item) => {
            let catalog = session.catalog();
            if session.verify_offline(&item)? {
                return Ok("Already saved offline.".into());
            }
            if catalog.enqueue_downloads(&[item])? == 0 {
                return Ok("This item changed or could not be queued.".into());
            }
            queue.wake();
            "Added to Downloads."
        }
        PauseAll => {
            queue.pause_all(session)?;
            "Downloads paused."
        }
        ResumeAll => {
            queue.resume_all(session)?;
            "Downloads resumed."
        }
        CancelAll => {
            queue.cancel_all(session, cache)?;
            "Queue cancelled."
        }
        Pause(ch, id) => {
            queue.pause_one(session, ch, id)?;
            "Download paused."
        }
        Resume(ch, id) => {
            queue.resume_one(session, ch, id)?;
            "Download resumed."
        }
        Cancel(ch, id) => {
            queue.remove(session, cache, ch, id)?;
            "Download cancelled."
        }
        Prioritize(ch, id) => {
            if !session.catalog().prioritize_download(ch, id)? {
                return Ok("Download could no longer be moved.".into());
            }
            queue.wake();
            "Moved to front of queue."
        }
        RemoveOffline(item) => {
            if session.source_kind() == SourceKind::Local {
                return Ok("This file is stored in the local vault.".into());
            }
            session.remove_saved_offline(&item)?;
            "Offline copy removed."
        }
    };
    Ok(notice.into())
}

fn fetch_thumb_rgba(
    session: &VaultSession,
    cache: &mut MediaCache,
    item: &MediaItem,
    connector: SharedConnector,
    cancel: Arc<AtomicBool>,
    mode: ThumbFetchMode,
) -> gallery_core::Result<Option<RgbaImage>> {
    if let Some(img) = cached_image_preview(session, cache, item) {
        return Ok(Some(img));
    }
    if item.is_video() && cache.has_chunk(session, item, 0) {
        if let Ok(img) = store_video_still(session, cache, &mut VaultOnlyRemote, item) {
            return Ok(Some(img));
        }
    }
    if mode == ThumbFetchMode::VaultOnly {
        // Sync owns the connector for page → thumbs. Miss = not seeded yet —
        // Locked → Ignore so the tile stays default (not “No preview”) and the
        // next paint requeues after Sync writes the vault thumb.
        return Err(VaultError::Locked);
    }
    if session.source_kind() == SourceKind::Local {
        return if item.is_video() {
            Ok(None)
        } else {
            let bytes = cache.read_all(session, &mut VaultOnlyRemote, item)?;
            decode_rgba(&bytes).map(Some)
        };
    }
    let mut remote = live_remote(session, connector, Arc::clone(&cancel));
    fetch_remote_thumb_rgba(session, cache, item, &mut remote, cancel)
}

/// Seed vault thumbs for one catalogue page before Sync fetches the next page.
///
/// Desktop-only gate: Android `SyncService` keeps paging while `PreviewRequests`
/// loads thumbs in parallel, but gallery-ipc has a single handler — concurrent
/// `page` + `thumb` yields `SourceUnavailable` and starves the grid. Best-effort:
/// permanent absence / hard errors do not abort Sync.
pub fn seed_page_thumbs<S: RemoteBytes>(
    session: &VaultSession,
    remote: &mut S,
    items: &[MediaItem],
    cancel: &Arc<AtomicBool>,
) -> gallery_core::Result<()> {
    let mut cache = MediaCache::new();
    for item in items {
        check_cancel(cancel)?;
        if cache.cached_preview(session, item)?.is_some() {
            continue;
        }
        let mut attempt = 0u8;
        loop {
            check_cancel(cancel)?;
            match fetch_remote_thumb_rgba(
                session,
                &mut cache,
                item,
                remote,
                Arc::clone(cancel),
            ) {
                Ok(Some(_)) | Ok(None) => break,
                Err(VaultError::Locked) => return Err(VaultError::Locked),
                Err(VaultError::Connector {
                    retryable: false, ..
                }) => break,
                Err(_) if attempt + 1 >= PAGE_THUMB_ATTEMPTS => break,
                Err(_) => {
                    attempt = attempt.saturating_add(1);
                    thread::sleep(crate::thumb_policy::soft_backoff(attempt));
                }
            }
        }
    }
    Ok(())
}

/// Tato / mock remote thumb path (vault miss). Shared with unit tests.
fn fetch_remote_thumb_rgba<S: RemoteBytes>(
    session: &VaultSession,
    cache: &mut MediaCache,
    item: &MediaItem,
    remote: &mut S,
    cancel: Arc<AtomicBool>,
) -> gallery_core::Result<Option<RgbaImage>> {
    match remote.thumbnail(item) {
        Ok(bytes) => {
            if let Ok(img) = decode_rgba(&bytes) {
                cache.store_thumbnail(session, item, &bytes)?;
                return Ok(Some(img));
            }
            // Corrupt / non-image thumb bytes — drop and fall through like Android.
            let _ = cache.discard_thumbnail(session, item);
        }
        Err(VaultError::ThumbnailUnavailable) => {}
        Err(error) => return Err(error),
    }
    if item.is_video() {
        check_cancel(&cancel)?;
        return store_video_still(session, cache, remote, item).map(Some);
    }
    // Android MediaCache.thumbnail: small images fall back to chunk 0 when the
    // remote preview is missing so the grid does not stay on a permanent blank.
    if item.size > 0 && item.size <= u64::from(CHUNK_BYTES) {
        check_cancel(&cancel)?;
        match cache.chunk(session, remote, item, 0) {
            Ok(bytes) => {
                if let Ok(img) = decode_rgba(&bytes) {
                    let _ = cache.store_thumbnail(session, item, &bytes);
                    return Ok(Some(img));
                }
            }
            Err(VaultError::ThumbnailUnavailable) => {}
            Err(error) => return Err(error),
        }
    }
    // True absence — UI soft-retries (PreviewRequests re-request on rebind).
    Ok(None)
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
) -> gallery_core::Result<RgbaImage> {
    let png = video_still_png(session, cache, remote, item)?;
    let img = decode_rgba(&png)?;
    cache.store_thumbnail(session, item, &png)?;
    Ok(img)
}

fn run_viewer_job(
    generation: JobGen,
    access: VaultAccess,
    connector: SharedConnector,
    item: MediaItem,
    cancel: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    tx: Sender<ViewerOutcome>,
    video: Option<Arc<Mutex<VideoMailbox>>>,
    ctx: eframe::egui::Context,
) {
    let result = access.open().and_then(|session| {
        check_cancel(&cancel)?;
        let mut cache = MediaCache::new();
        let mut remote = live_remote(&session, connector, Arc::clone(&cancel));
        if let Some(video) = video {
            drive_playback(
                &session,
                &mut cache,
                &mut remote,
                &item,
                Arc::clone(&cancel),
                false,
                |source| play_video(generation, &video, source, &ctx),
            )
            .map(|()| ViewerResult::Stopped)
        } else {
            cache
                .read_all(&session, &mut remote, &item)
                .and_then(|bytes| decode_rgba(&bytes))
                .map(ViewerResult::Image)
        }
    });
    let result = match result {
        Ok(result) => result,
        Err(_) if closed.load(Ordering::Acquire) => ViewerResult::Stopped,
        Err(error) => ViewerResult::Failed(error.to_string()),
    };
    let _ = tx.send(ViewerOutcome::Done { generation, result });
    ctx.request_repaint();
}

fn play_video(
    generation: JobGen,
    mailbox: &Mutex<VideoMailbox>,
    source: gallery_core::playback::PlaybackRead,
    ctx: &eframe::egui::Context,
) -> gallery_core::Result<()> {
    let cancel = source.cancel_flag();
    let buffer = source.buffer();
    let mut player = gallery_core::video::open_playback(source, Arc::clone(&cancel))?;
    let mut requested_seek = None;
    let mut applied_playing = false;
    let mut applied_volume = -1.0;
    let mut ended = false;
    let opened_at = std::time::Instant::now();
    let mut saw_frame = false;
    let mut last_status = None;
    while !cancel.load(Ordering::Acquire) {
        let (playing, volume, seek, (width, height)) = {
            let mut mailbox = mailbox.lock().expect("video mailbox");
            (
                mailbox.playing,
                mailbox.volume,
                mailbox.seek.take(),
                mailbox.render_size,
            )
        };
        player.set_render_size(width, height);
        requested_seek = seek.or(requested_seek);
        let duration_ms = player.duration_ms();
        if duration_ms > 0 && saw_frame {
            if let Some((target, nearest)) = requested_seek.take() {
                let target = target.min(duration_ms.saturating_sub(1));
                if nearest {
                    player.seek_near_ms(target)?;
                } else {
                    player.seek_ms(target)?;
                }
                ended = false;
            }
        }
        if applied_volume != volume {
            player.set_volume(volume)?;
            applied_volume = volume;
        }
        if applied_playing != playing {
            player.set_playing(playing)?;
            applied_playing = playing;
        }

        let frame = player.poll_frame()?;
        if !saw_frame {
            if frame.is_some() {
                saw_frame = true;
                buffer.enable_prefetch();
            } else if playing && opened_at.elapsed() >= Duration::from_secs(30) {
                let (requested_block, blocks_read) = buffer.progress();
                let state = if duration_ms == 0 {
                    "metadata pending"
                } else {
                    "metadata ready"
                };
                return Err(VaultError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("first frame timed out ({state}, block {requested_block}, {blocks_read} blocks ready)"),
                )));
            }
        }
        let mut mailbox = mailbox.lock().expect("video mailbox");
        let seeking = requested_seek.is_some() || mailbox.seek.is_some() || player.is_seeking();
        let is_ended = !seeking && player.is_ended();
        if is_ended && !ended {
            mailbox.playing = false;
            applied_playing = false;
        }
        ended = is_ended;
        let frame = frame
            .filter(|_| mailbox.seek.is_none())
            .map(|frame| frame.image);
        let position_ms = player.position_ms();
        let duration_ms = player.duration_ms();
        let buffering = seeking || player.is_buffering();
        let status = (position_ms / 50, duration_ms, buffering, ended, playing);
        let changed = frame.is_some() || last_status != Some(status);
        if changed {
            mailbox.set_update(VideoUpdate {
                generation,
                frame,
                position_ms,
                duration_ms,
                buffering,
                ended,
            });
            last_status = Some(status);
        }
        drop(mailbox);
        if changed {
            ctx.request_repaint();
        }
        thread::sleep(Duration::from_millis(if playing { 10 } else { 30 }));
    }
    Ok(())
}

/// Playback remote: cache misses dial the connector, including after a refused
/// session. Not [`VaultOnlyRemote`] — that hard-fails a hole while we are online.
struct LiveRemote<S, F> {
    inner: Option<S>,
    connect: F,
}

impl<S, F> LiveRemote<S, F>
where
    F: FnMut() -> gallery_core::Result<S>,
{
    fn new(connect: F) -> Self {
        Self {
            inner: None,
            connect,
        }
    }

    fn call<T>(
        &mut self,
        op: impl Fn(&mut S) -> gallery_core::Result<T>,
    ) -> gallery_core::Result<T> {
        if self.inner.is_none() {
            self.inner = Some((self.connect)()?);
        }
        match op(self.inner.as_mut().expect("connected")) {
            Err(VaultError::Connector {
                retryable: true, ..
            }) => {
                self.inner = None;
                self.inner = Some((self.connect)()?);
                op(self.inner.as_mut().expect("reconnected"))
            }
            result => result,
        }
    }
}

fn live_remote(
    session: &VaultSession,
    connector: SharedConnector,
    cancel: Arc<AtomicBool>,
) -> LiveRemote<IpcRemote, impl FnMut() -> gallery_core::Result<IpcRemote>> {
    let access = session.worker_access();
    let local = session.source_kind() == SourceKind::Local;
    LiveRemote::new(move || {
        check_cancel(&cancel)?;
        if local {
            return Err(VaultError::InvalidChunk("local file is incomplete"));
        }
        // Tato may have synchronized new channels since this download worker
        // started. Reload the account and routes on every connection.
        let session = access.open()?;
        let expected =
            session
                .catalog()
                .setting("tato_account")?
                .ok_or_else(|| VaultError::Connector {
                    message: "Connect Tato to verify this vault's source account.".into(),
                    retryable: false,
                })?;
        let mut remote = IpcRemote::connect(&connector, Arc::clone(&cancel))?;
        remote.verify_account(&expected)?;
        for channel in session.catalog().list_channels()? {
            remote.register_channel(channel.id, channel.remote_key);
        }
        Ok(remote)
    })
}

impl<S, F> gallery_core::RemoteBytes for LiveRemote<S, F>
where
    S: gallery_core::RemoteBytes,
    F: FnMut() -> gallery_core::Result<S>,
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

    /// Remote that refuses thumbnails but serves chunk 0 (post-sync miss path).
    struct ChunkOnlyRemote {
        bytes: Vec<u8>,
    }

    impl gallery_core::RemoteBytes for ChunkOnlyRemote {
        fn max_range(&self) -> u32 {
            CHUNK_BYTES
        }

        fn thumbnail(&mut self, _item: &MediaItem) -> gallery_core::Result<Vec<u8>> {
            Err(VaultError::ThumbnailUnavailable)
        }

        fn chunk(&mut self, _item: &MediaItem, index: u32) -> gallery_core::Result<Vec<u8>> {
            if index == 0 {
                Ok(self.bytes.clone())
            } else {
                Err(VaultError::InvalidChunk("only chunk 0"))
            }
        }
    }

    #[test]
    fn fetch_thumb_uses_chunk0_when_thumbnail_unavailable() {
        // Fixture JPEG only — no account media. Android MediaCache.thumbnail parity.
        let jpeg = include_bytes!("../../gallery-core/src/testdata_demo.jpg");
        let (dir, session) = temp_session();
        let item = MediaItem {
            id: 22,
            channel: 1,
            name: "via-fetch.jpg".into(),
            mime: "image/jpeg".into(),
            size: jpeg.len() as u64,
            date: 0,
            width: 1,
            height: 1,
            duration: 0,
            revision: "ff".into(),
            content_key: String::new(),
        };
        assert!(item.size <= u64::from(CHUNK_BYTES));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut cache = MediaCache::new();
        let mut remote = ChunkOnlyRemote {
            bytes: jpeg.to_vec(),
        };
        let img = fetch_remote_thumb_rgba(&session, &mut cache, &item, &mut remote, cancel)
            .unwrap()
            .expect("chunk0 fallback preview");
        assert!(!img.pixels.is_empty());
        assert!(
            cache.cached_preview(&session, &item).unwrap().is_some(),
            "fallback preview should be vault-cached for later paints"
        );
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn seed_page_thumbs_writes_vault_before_next_page() {
        // Fixture JPEG only — no account media. Page-gate seeds vault for UI.
        let jpeg = include_bytes!("../../gallery-core/src/testdata_demo.jpg");
        let (dir, session) = temp_session();
        let item = MediaItem {
            id: 31,
            channel: 1,
            name: "page-seed.jpg".into(),
            mime: "image/jpeg".into(),
            size: jpeg.len() as u64,
            date: 0,
            width: 1,
            height: 1,
            duration: 0,
            revision: "seed".into(),
            content_key: String::new(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut remote = ChunkOnlyRemote {
            bytes: jpeg.to_vec(),
        };
        seed_page_thumbs(&session, &mut remote, &[item.clone()], &cancel).unwrap();
        let mut cache = MediaCache::new();
        assert!(
            cache.cached_preview(&session, &item).unwrap().is_some(),
            "Sync must vault-seed thumbs before the next catalogue page"
        );
        // Vault-only paint path must succeed without dialing IPC.
        let img = fetch_thumb_rgba(
            &session,
            &mut cache,
            &item,
            Arc::new(Mutex::new(crate::connector_spawn::ConnectorSupervisor::new())),
            Arc::clone(&cancel),
            ThumbFetchMode::VaultOnly,
        )
        .unwrap()
        .expect("vault-only mode reads the seeded thumb");
        assert!(!img.pixels.is_empty());
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vault_only_miss_is_ignore_not_no_preview() {
        let (dir, session) = temp_session();
        let item = sample_item();
        let cancel = Arc::new(AtomicBool::new(false));
        let err = fetch_thumb_rgba(
            &session,
            &mut MediaCache::new(),
            &item,
            Arc::new(Mutex::new(crate::connector_spawn::ConnectorSupervisor::new())),
            cancel,
            ThumbFetchMode::VaultOnly,
        )
        .expect_err("unseded vault-only miss");
        assert!(matches!(err, VaultError::Locked));
        assert_eq!(
            crate::thumb_policy::disposition_for_thumb_result(&Err(err), 0),
            crate::thumb_policy::ThumbDisposition::Ignore
        );
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thumb_pool_runs_two_jobs_and_hits_vault_without_ipc() {
        // Timing/cache only — bundled fixture JPEG, no account media.
        let jpeg = include_bytes!("../../gallery-core/src/testdata_demo.jpg");
        let (dir, session) = temp_session();
        let a = MediaItem {
            id: 11,
            channel: 1,
            name: "a.jpg".into(),
            mime: "image/jpeg".into(),
            size: jpeg.len() as u64,
            date: 0,
            width: 1,
            height: 1,
            duration: 0,
            revision: "ta".into(),
            content_key: String::new(),
        };
        let b = MediaItem {
            id: 12,
            channel: 1,
            name: "b.jpg".into(),
            mime: "image/jpeg".into(),
            size: jpeg.len() as u64,
            date: 0,
            width: 1,
            height: 1,
            duration: 0,
            revision: "tb".into(),
            content_key: String::new(),
        };
        session.put_chunk(&a.thumb_chunk_id(), jpeg).unwrap();
        session.put_chunk(&b.thumb_chunk_id(), jpeg).unwrap();

        let connector = Arc::new(Mutex::new(
            crate::connector_spawn::ConnectorSupervisor::new(),
        ));
        let mut jobs = MediaJobs::new();
        let started = Instant::now();
        jobs.start_thumb(
            session.worker_access(),
            Arc::clone(&connector),
            a.clone(),
            ThumbFetchMode::Live,
        );
        jobs.start_thumb(
            session.worker_access(),
            Arc::clone(&connector),
            b.clone(),
            ThumbFetchMode::Live,
        );
        assert_eq!(jobs.thumb_slots_free(), 0);
        assert!(jobs.thumb_inflight(&a.cache_key()));
        assert!(jobs.thumb_inflight(&b.cache_key()));

        let mut got = 0u8;
        let deadline = Instant::now() + Duration::from_secs(5);
        while got < 2 && Instant::now() < deadline {
            if let Some(out) = jobs.poll_thumb() {
                assert!(out.image.ok().flatten().is_some(), "vault thumb decode");
                got += 1;
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(got, 2, "both vault-cached thumbs should complete");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "vault hit must not take multi-second IPC path"
        );
        assert!(!jobs.thumb_busy());
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn viewer_uses_an_independent_vault_connection_and_stops_on_back() {
        let (dir, session) = temp_session();
        let connector = Arc::new(Mutex::new(
            crate::connector_spawn::ConnectorSupervisor::new(),
        ));
        let mut jobs = MediaJobs::new();
        jobs.open_viewer(
            session.worker_access(),
            connector,
            sample_item(),
            0,
            true,
            1.,
            eframe::egui::Context::default(),
        );
        session
            .catalog()
            .set_setting("while-viewing", "yes")
            .unwrap();
        jobs.cancel_viewer();

        let deadline = Instant::now() + Duration::from_secs(5);
        while jobs.viewer_busy() && Instant::now() < deadline {
            jobs.poll_viewer();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!jobs.viewer_busy());
        assert_eq!(
            session
                .catalog()
                .setting("while-viewing")
                .unwrap()
                .as_deref(),
            Some("yes")
        );
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_video_autoplays_and_accepts_seek_pause_and_resume() {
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
        let connector = Arc::new(Mutex::new(
            crate::connector_spawn::ConnectorSupervisor::new(),
        ));
        let generation = jobs.open_viewer(
            session.worker_access(),
            connector,
            item,
            0,
            true,
            0.,
            eframe::egui::Context::default(),
        );
        let first = wait_video(&mut jobs, |u| u.frame.is_some());
        assert_eq!(first.generation, generation);
        jobs.seek_video(2_000);
        jobs.seek_video(5_000);
        wait_video(&mut jobs, |u| {
            !u.buffering && (3_900..6_800).contains(&u.position_ms)
        });
        jobs.set_video_playing(false);
        thread::sleep(Duration::from_millis(150));
        let paused = wait_video(&mut jobs, |u| !u.buffering).position_ms;
        let deadline = Instant::now() + Duration::from_millis(200);
        let mut still_paused = paused;
        while Instant::now() < deadline {
            if let Some(ViewerOutcome::Video(update)) = jobs.poll_viewer() {
                still_paused = update.position_ms;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            paused.abs_diff(still_paused) < 100,
            "position advanced while paused"
        );
        jobs.set_video_playing(true);
        wait_video(&mut jobs, |u| u.position_ms > still_paused + 100);
        jobs.seek_video(7_500);
        wait_video_for(&mut jobs, "end of stream", |u| u.ended);
        jobs.seek_video(0);
        jobs.set_video_playing(true);
        wait_video_for(&mut jobs, "replay", |u| {
            !u.ended && !u.buffering && (100..1_500).contains(&u.position_ms)
        });
        jobs.cancel_viewer();
        let deadline = Instant::now() + Duration::from_secs(5);
        while jobs.viewer_busy() && Instant::now() < deadline {
            jobs.poll_viewer();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!jobs.viewer_busy(), "viewer failed to stop");
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn wait_video(jobs: &mut MediaJobs, condition: impl Fn(&VideoUpdate) -> bool) -> VideoUpdate {
        wait_video_for(jobs, "play or seek", condition)
    }

    fn wait_video_for(
        jobs: &mut MediaJobs,
        stage: &str,
        condition: impl Fn(&VideoUpdate) -> bool,
    ) -> VideoUpdate {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut last = None;
        while Instant::now() < deadline {
            match jobs.poll_viewer() {
                Some(ViewerOutcome::Video(update)) if condition(&update) => return update,
                Some(ViewerOutcome::Done {
                    result: ViewerResult::Failed(error),
                    ..
                }) => panic!("video failed: {error}"),
                Some(ViewerOutcome::Video(update)) => {
                    last = Some((
                        update.position_ms,
                        update.duration_ms,
                        update.buffering,
                        update.ended,
                    ));
                    thread::sleep(Duration::from_millis(10));
                }
                _ => thread::sleep(Duration::from_millis(10)),
            }
        }
        panic!(
            "video never reached {stage}; last (position, duration, buffering, ended): {last:?}"
        );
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
                return Err(VaultError::Connector {
                    message: "session dropped".into(),
                    retryable: true,
                });
            }
            Ok(self.bytes.clone())
        }
    }
}
