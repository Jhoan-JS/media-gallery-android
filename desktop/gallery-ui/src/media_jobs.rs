//! Background media work — never run connector IPC / decrypt loops on the egui thread.
//!
//! Mirrors Android Lite: thumbs decode off-UI; viewer `prepare` waits for chunk 0 only;
//! video playback prefetches the next 128 KiB chunks on an I/O thread while the
//! decoder only waits for the chunk it is reading. Cancel on leave.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use gallery_core::download::Transfer;
use gallery_core::vault::VaultAccess;
use gallery_core::{
    decode_rgba, decode_thumbnail, decode_thumbnail_from_reader, drive_playback, encode_preview,
    video_still_png, DownloadQueue, MediaCache, MediaItem, RemoteBytes, RgbaImage, SourceKind,
    StepOutcome, VaultError, VaultSession, CHUNK_BYTES,
};

use crate::ipc_bridge::{check_cancel, IpcRemote, SharedConnector};

/// Generation counter so stale jobs cannot clobber a newer viewer open.
pub type JobGen = u64;

/// Android Lite `State.gridPreviews` — two low-priority workers for grid thumbs.
const THUMB_WORKERS: usize = 2;

/// Choose whether visible tiles may fall back to reading the media itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbFetchMode {
    /// Cached or connector-provided preview.
    PreviewOnly,
    /// Generate a visible preview from the media. During sync, read vault blocks only.
    Fallback { syncing: bool },
}

struct ThumbJob {
    cancel: Arc<AtomicBool>,
    mode: ThumbFetchMode,
}

pub struct MediaJobs {
    thumb_tx: Sender<ThumbOutcome>,
    thumb_rx: Receiver<ThumbOutcome>,
    /// In-flight thumb jobs keyed by `MediaItem::cache_key`.
    thumb_inflight: HashMap<String, ThumbJob>,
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
    pub mode: ThumbFetchMode,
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
        ctx: &egui::Context,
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
        if matches!(mode, ThumbFetchMode::Fallback { .. })
            && self
                .thumb_inflight
                .values()
                .any(|job| matches!(job.mode, ThumbFetchMode::Fallback { .. }))
        {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.thumb_inflight.insert(
            key.clone(),
            ThumbJob {
                cancel: Arc::clone(&cancel),
                mode,
            },
        );
        let tx = self.thumb_tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let image = check_cancel(&cancel)
                .and_then(|()| access.open())
                .and_then(|session| {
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
                mode,
            });
            ctx.request_repaint();
        });
    }

    pub fn retain_thumbnails(&self, visible: &HashSet<String>, nearby: &HashSet<String>) {
        for (key, job) in &self.thumb_inflight {
            let keep = visible.contains(key)
                || (job.mode == ThumbFetchMode::PreviewOnly && nearby.contains(key));
            if !keep {
                job.cancel.store(true, Ordering::Release);
            }
        }
    }

    pub fn poll_thumb(&mut self) -> Option<ThumbOutcome> {
        match self.thumb_rx.try_recv() {
            Ok(mut out) => {
                if self
                    .thumb_inflight
                    .remove(&out.cache_key)
                    .is_some_and(|job| job.cancel.load(Ordering::Acquire))
                {
                    out.image = Err(VaultError::Locked);
                }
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

    pub fn cancel_thumbnails(&self) {
        for job in self.thumb_inflight.values() {
            job.cancel.store(true, Ordering::Release);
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
    if session.source_kind() == SourceKind::Local {
        return match mode {
            ThumbFetchMode::PreviewOnly => Ok(None),
            ThumbFetchMode::Fallback { .. } if item.is_video() => {
                cached_video_still(session, cache, item, cancel)
            }
            ThumbFetchMode::Fallback { .. } => {
                fetch_photo_preview(session, cache, &mut VaultOnlyRemote, item, &cancel, true)
            }
        };
    }
    let mut remote = live_remote(session, connector, Arc::clone(&cancel));
    fetch_remote_thumb_rgba(session, cache, item, &mut remote, cancel, mode)
}

/// Tato / mock remote thumb path (vault miss). Shared with unit tests.
pub(crate) fn fetch_remote_thumb_rgba<S: RemoteBytes>(
    session: &VaultSession,
    cache: &mut MediaCache,
    item: &MediaItem,
    remote: &mut S,
    cancel: Arc<AtomicBool>,
    mode: ThumbFetchMode,
) -> gallery_core::Result<Option<RgbaImage>> {
    check_cancel(&cancel)?;
    match mode {
        ThumbFetchMode::PreviewOnly => match remote.thumbnail(item) {
            Ok(bytes) => {
                let Ok(img) = decode_thumbnail(&bytes) else {
                    return Ok(None);
                };
                check_cancel(&cancel)?;
                cache.store_thumbnail(session, item, &bytes)?;
                Ok(Some(img))
            }
            Err(VaultError::ThumbnailUnavailable) => Ok(None),
            Err(error) => Err(error),
        },
        ThumbFetchMode::Fallback { syncing } if item.is_video() => {
            if syncing {
                cached_video_still(session, cache, item, cancel)
            } else {
                store_video_still(session, cache, remote, item, cancel).map(Some)
            }
        }
        ThumbFetchMode::Fallback { syncing } => {
            fetch_photo_preview(session, cache, remote, item, &cancel, syncing)
        }
    }
}

fn fetch_photo_preview<S: RemoteBytes>(
    session: &VaultSession,
    cache: &mut MediaCache,
    remote: &mut S,
    item: &MediaItem,
    cancel: &AtomicBool,
    cache_only: bool,
) -> gallery_core::Result<Option<RgbaImage>> {
    if item.size == 0 || !item.is_image() {
        return Ok(None);
    }
    let mut reader = PhotoPreviewReader {
        session,
        cache,
        remote,
        item,
        cancel,
        cache_only,
        next_chunk: 0,
        block: Vec::new(),
        consumed: 0,
        failure: None,
    };
    let result = decode_thumbnail_from_reader(&mut reader);
    match reader.failure {
        Some(VaultError::ThumbnailUnavailable) => return Ok(None),
        Some(error) => return Err(error),
        None => {}
    }
    check_cancel(cancel)?;
    let Ok(image) = result else {
        return Ok(None);
    };
    let preview = encode_preview(&image)?;
    check_cancel(cancel)?;
    cache.store_thumbnail(session, item, &preview)?;
    Ok(Some(image))
}

/// Sequential image input using vault blocks when available. A missing block
/// is fetched only on demand, and lives in this reader rather than on disk.
struct PhotoPreviewReader<'a, S> {
    session: &'a VaultSession,
    cache: &'a mut MediaCache,
    remote: &'a mut S,
    item: &'a MediaItem,
    cancel: &'a AtomicBool,
    cache_only: bool,
    next_chunk: u32,
    block: Vec<u8>,
    consumed: usize,
    failure: Option<VaultError>,
}

impl<S: RemoteBytes> PhotoPreviewReader<'_, S> {
    fn load_chunk(&mut self, length: usize) -> gallery_core::Result<Vec<u8>> {
        check_cancel(self.cancel)?;
        let block = match self
            .cache
            .cached_chunk(self.session, self.item, self.next_chunk)?
        {
            Some(block) => block,
            None if self.cache_only => return Err(VaultError::ThumbnailUnavailable),
            None => self.remote.chunk(self.item, self.next_chunk)?,
        };
        if block.len() != length {
            return Err(VaultError::InvalidChunk("incomplete photo preview block"));
        }
        check_cancel(self.cancel)?;
        Ok(block)
    }
}

impl<S: RemoteBytes> Read for PhotoPreviewReader<'_, S> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let input = self.fill_buf()?;
        let count = input.len().min(output.len());
        output[..count].copy_from_slice(&input[..count]);
        self.consume(count);
        Ok(count)
    }
}

impl<S: RemoteBytes> BufRead for PhotoPreviewReader<'_, S> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.failure.is_some() {
            return Err(io::Error::other("photo preview block unavailable"));
        }
        if self.consumed == self.block.len() {
            if self.next_chunk >= self.item.chunks() {
                return Ok(&[]);
            }
            let Some(length) = self.item.chunk_len(self.next_chunk) else {
                return Ok(&[]);
            };
            match self.load_chunk(length as usize) {
                Ok(block) => self.block = block,
                Err(error) => {
                    // Preserve the original retry class when the codec wraps io::Error.
                    self.failure = Some(error);
                    return Err(io::Error::other("photo preview block unavailable"));
                }
            }
            self.next_chunk += 1;
            self.consumed = 0;
        }
        Ok(&self.block[self.consumed..])
    }

    fn consume(&mut self, amount: usize) {
        self.consumed = (self.consumed + amount).min(self.block.len());
    }
}

fn cached_image_preview(
    session: &VaultSession,
    cache: &mut MediaCache,
    item: &MediaItem,
) -> Option<RgbaImage> {
    let bytes = cache.cached_preview(session, item).ok()??;
    match decode_thumbnail(&bytes) {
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
    cancel: Arc<AtomicBool>,
) -> gallery_core::Result<RgbaImage> {
    let bytes = video_still_png(session, cache, remote, item, Arc::clone(&cancel))?;
    check_cancel(&cancel)?;
    let img = decode_thumbnail(&bytes)?;
    cache.store_thumbnail(session, item, &bytes)?;
    Ok(img)
}

fn cached_video_still(
    session: &VaultSession,
    cache: &mut MediaCache,
    item: &MediaItem,
    cancel: Arc<AtomicBool>,
) -> gallery_core::Result<Option<RgbaImage>> {
    if !cache.has_chunk(session, item, 0) {
        return Ok(None);
    }
    match store_video_still(session, cache, &mut VaultOnlyRemote, item, cancel) {
        Ok(image) => Ok(Some(image)),
        Err(VaultError::Locked) => Err(VaultError::Locked),
        Err(_) => Ok(None),
    }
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
            let bytes = cache.read_all(&session, &mut remote, &item)?;
            let image = decode_rgba(&bytes)?;
            check_cancel(&cancel)?;
            if cached_image_preview(&session, &mut cache, &item).is_none() {
                if let Ok(preview) = encode_preview(&image) {
                    let _ = cache.store_thumbnail(&session, &item, &preview);
                }
            }
            Ok(ViewerResult::Image(image))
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
) -> LiveRemote<IpcRemote, impl FnMut() -> gallery_core::Result<IpcRemote> + '_> {
    LiveRemote::new(move || {
        check_cancel(&cancel)?;
        if session.source_kind() == SourceKind::Local {
            return Err(VaultError::InvalidChunk("local file is incomplete"));
        }
        // Tato may have synchronized new channels since this download worker
        // started. Reload the account and routes on every connection.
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
        let nonce = u64::from_le_bytes(gallery_ipc::fresh_challenge()[..8].try_into().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "gallery-ui-media-{}-{nonce:016x}",
            std::process::id(),
        ));
        std::fs::create_dir(&dir).unwrap();
        let session = VaultSession::create(&dir, b"4242", None).unwrap();
        (dir, session)
    }

    /// Local synthetic media without a connector thumbnail.
    #[derive(Default)]
    struct ChunkOnlyRemote {
        bytes: Vec<u8>,
        chunks: Vec<u32>,
        thumbs: usize,
        unavailable_chunk: Option<u32>,
    }

    impl gallery_core::RemoteBytes for ChunkOnlyRemote {
        fn max_range(&self) -> u32 {
            CHUNK_BYTES
        }

        fn thumbnail(&mut self, _item: &MediaItem) -> gallery_core::Result<Vec<u8>> {
            self.thumbs += 1;
            Err(VaultError::ThumbnailUnavailable)
        }

        fn chunk(&mut self, _item: &MediaItem, index: u32) -> gallery_core::Result<Vec<u8>> {
            self.chunks.push(index);
            if self.unavailable_chunk == Some(index) {
                return Err(VaultError::Connector {
                    message: "synthetic connector busy".into(),
                    retryable: true,
                });
            }
            let start = index as usize * CHUNK_BYTES as usize;
            let end = (start + CHUNK_BYTES as usize).min(self.bytes.len());
            self.bytes
                .get(start..end)
                .map(<[u8]>::to_vec)
                .ok_or(VaultError::InvalidChunk("synthetic chunk index"))
        }
    }

    #[test]
    fn visible_large_photo_streams_unless_syncing_and_keeps_only_the_preview_on_disk() {
        let jpeg = include_bytes!("../../gallery-core/src/testdata_demo.jpg");
        // Synthetic JPEG application segments push the encoded image over the old limit.
        let mut bytes = jpeg[..2].to_vec();
        for _ in 0..40 {
            bytes.extend_from_slice(&[0xff, 0xef, 0xff, 0xff]);
            bytes.resize(bytes.len() + 65533, 0);
        }
        bytes.extend_from_slice(&jpeg[2..]);
        assert!(bytes.len() > 2 * 1024 * 1024);
        let jpeg_chunks = bytes.len().div_ceil(CHUNK_BYTES as usize) as u32;
        // A decoder should not pull unrelated blocks after the JPEG end marker.
        bytes.resize(bytes.len() + 2 * CHUNK_BYTES as usize, 0);

        let (dir, session) = temp_session();
        let item = MediaItem {
            id: 22,
            size: bytes.len() as u64,
            ..sample_item()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut cache = MediaCache::new();
        let mut remote = ChunkOnlyRemote {
            bytes,
            ..Default::default()
        };
        for mode in [
            ThumbFetchMode::PreviewOnly,
            ThumbFetchMode::Fallback { syncing: true },
        ] {
            assert!(fetch_remote_thumb_rgba(
                &session,
                &mut cache,
                &item,
                &mut remote,
                Arc::clone(&cancel),
                mode,
            )
            .unwrap()
            .is_none());
        }
        assert!(remote.chunks.is_empty());
        cache.chunk(&session, &mut remote, &item, 0).unwrap();
        remote.chunks.clear();

        remote.unavailable_chunk = Some(1);
        assert!(matches!(
            fetch_remote_thumb_rgba(
                &session,
                &mut cache,
                &item,
                &mut remote,
                Arc::clone(&cancel),
                ThumbFetchMode::Fallback { syncing: false },
            ),
            Err(VaultError::Connector {
                retryable: true,
                ..
            })
        ));
        assert_eq!(remote.chunks, [1]);
        remote.unavailable_chunk = None;
        remote.chunks.clear();
        let img = fetch_remote_thumb_rgba(
            &session,
            &mut cache,
            &item,
            &mut remote,
            Arc::clone(&cancel),
            ThumbFetchMode::Fallback { syncing: false },
        )
        .unwrap()
        .expect("multi-chunk fallback preview");
        assert!(!img.pixels.is_empty());
        assert_eq!(
            remote.thumbs, 1,
            "fallback should not repeat the connector thumb"
        );
        assert_eq!(remote.chunks, (1..jpeg_chunks).collect::<Vec<_>>());
        let preview = cache.cached_preview(&session, &item).unwrap().unwrap();
        assert!(preview.len() <= CHUNK_BYTES as usize);
        assert!(decode_rgba(&preview).is_ok());

        drop(session);
        let reopened = VaultSession::unlock_with_pin(&dir, b"4242").unwrap();
        let mut reopened_cache = MediaCache::new();
        assert_eq!(
            reopened_cache.cached_preview(&reopened, &item).unwrap(),
            Some(preview)
        );
        assert!(reopened_cache
            .cached_chunk(&reopened, &item, 0)
            .unwrap()
            .is_some());
        assert!(reopened_cache
            .cached_chunk(&reopened, &item, 1)
            .unwrap()
            .is_none());
        assert!(cached_image_preview(&reopened, &mut reopened_cache, &item).is_some());
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_only_defers_media_ranges_for_images_and_videos() {
        let (dir, session) = temp_session();
        for mime in ["image/jpeg", "video/mp4"] {
            let mut item = sample_item();
            item.mime = mime.into();
            let mut cache = MediaCache::new();
            let preview = fetch_remote_thumb_rgba(
                &session,
                &mut cache,
                &item,
                // An attempted chunk read would fail due to an invalid length.
                &mut ChunkOnlyRemote::default(),
                Arc::new(AtomicBool::new(false)),
                ThumbFetchMode::PreviewOnly,
            )
            .unwrap();
            assert!(preview.is_none());
        }
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn visible_video_uses_cached_chunks_for_a_still_during_sync() {
        let bytes = include_bytes!("../../gallery-core/src/testdata_tiny.mp4");
        let (dir, session) = temp_session();
        let item = MediaItem {
            mime: "video/mp4".into(),
            size: bytes.len() as u64,
            ..sample_item()
        };
        let mut cache = MediaCache::new();
        let mut remote = ChunkOnlyRemote {
            bytes: bytes.to_vec(),
            ..Default::default()
        };
        for index in 0..item.chunks() {
            cache.chunk(&session, &mut remote, &item, index).unwrap();
        }
        let mut remote = ChunkOnlyRemote::default();
        let preview = fetch_remote_thumb_rgba(
            &session,
            &mut cache,
            &item,
            &mut remote,
            Arc::new(AtomicBool::new(false)),
            ThumbFetchMode::Fallback { syncing: true },
        )
        .unwrap();
        assert!(preview.is_some());
        assert!(remote.chunks.is_empty());
        assert_eq!(remote.thumbs, 0);
        assert!(cache.cached_preview(&session, &item).unwrap().is_some());
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_fallback_keeps_its_slot_until_the_result_is_ignored() {
        let mut jobs = MediaJobs::new();
        let mode = ThumbFetchMode::Fallback { syncing: false };
        let key = String::from("previously-visible");
        jobs.thumb_inflight.insert(
            key.clone(),
            ThumbJob {
                cancel: Arc::new(AtomicBool::new(false)),
                mode,
            },
        );
        jobs.thumb_tx
            .send(ThumbOutcome {
                cache_key: key.clone(),
                image: Ok(None),
                mode,
            })
            .unwrap();

        jobs.retain_thumbnails(&HashSet::new(), &HashSet::from([key]));
        assert_eq!(jobs.thumb_slots_free(), THUMB_WORKERS - 1);
        assert!(matches!(
            jobs.poll_thumb().unwrap().image,
            Err(VaultError::Locked)
        ));
        assert_eq!(jobs.thumb_slots_free(), THUMB_WORKERS);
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
        let ctx = egui::Context::default();
        let started = Instant::now();
        jobs.start_thumb(
            session.worker_access(),
            Arc::clone(&connector),
            a.clone(),
            ThumbFetchMode::PreviewOnly,
            &ctx,
        );
        jobs.start_thumb(
            session.worker_access(),
            Arc::clone(&connector),
            b.clone(),
            ThumbFetchMode::PreviewOnly,
            &ctx,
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
