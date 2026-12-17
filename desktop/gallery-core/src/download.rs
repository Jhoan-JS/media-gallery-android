//! Offline download queue (Android Lite `DownloadService` / `DownloadProgress` parity).
//!
//! Chunks arrive over connector IPC via [`crate::media_cache::RemoteBytes`], are written as
//! AES-GCM ciphertext through [`MediaCache`] / the vault, and never land as plaintext temps.
//! Progress is chunk-aligned (128 KiB) so pause / unlock / resume continue from a safe boundary.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::error::{Result, VaultError};
use crate::media::MediaItem;
use crate::media_cache::{MediaCache, RemoteBytes};
use crate::vault::VaultSession;
use crate::CHUNK_BYTES;

/// Stable error tokens stored in `downloads.error` (Android `DownloadService` parity).
pub const ERROR_NO_SPACE: &str = "E_DOWNLOAD_NO_SPACE";
pub const ERROR_CHANGED: &str = "E_DOWNLOAD_FILE_CHANGED";

/// Soft free-space reserve before fetching the next chunk (Android: CHUNK + 32 MiB).
const SPACE_RESERVE: u64 = CHUNK_BYTES as u64 + 32 * 1024 * 1024;

/// Queue row status (SQL `downloads.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStatus {
    Queued,
    Running,
    Paused,
    Error,
}

impl DownloadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "paused" => Some(Self::Paused),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// One downloads-tab row (joined with media metadata when present).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRow {
    pub channel: i64,
    pub id: i64,
    pub progress: u64,
    pub status: DownloadStatus,
    pub error: String,
    pub revision: String,
    pub priority: i64,
    pub added: i64,
    pub name: String,
    pub size: u64,
}

/// Live transfer snapshot for ETA / speed (Android `DownloadService.Transfer`).
#[derive(Debug, Clone)]
pub struct Transfer {
    pub channel: i64,
    pub id: i64,
    pub bytes: u64,
    pub total: u64,
    pub start_bytes: u64,
    pub started: Instant,
}

impl Transfer {
    pub fn remaining_seconds(&self) -> i64 {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        remaining_seconds(self.bytes, self.total, self.start_bytes, elapsed_ms)
    }
}

/// Pure progress helpers matching Android `DownloadProgress`.
pub fn percent(bytes: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let pct = (bytes as f64) * 100.0 / (total as f64);
    pct.clamp(0.0, 100.0) as u32
}

/// Align resume offset down to a full 128 KiB boundary (partial last block preserved when done).
pub fn resume_bytes(bytes: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    if bytes >= total {
        return total;
    }
    (bytes / u64::from(CHUNK_BYTES)) * u64::from(CHUNK_BYTES)
}

pub fn remaining_seconds(bytes: u64, total: u64, start_bytes: u64, elapsed_ms: u64) -> i64 {
    if total > 0 && bytes >= total {
        return 0;
    }
    if total == 0 || bytes <= start_bytes || elapsed_ms == 0 {
        return -1;
    }
    let gained = (bytes - start_bytes) as f64;
    let left = (total - bytes) as f64;
    let secs = left * (elapsed_ms as f64 / 1000.0) / gained;
    secs.ceil() as i64
}

/// Human size label (`1.0 MiB`) — English locale, Android Lite units.
pub fn format_bytes(bytes: u64) -> String {
    let mut value = bytes.max(0) as f64;
    let units = ["B", "KiB", "MiB", "GiB"];
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", value as u64)
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

pub fn remaining_label(seconds: i64) -> String {
    if seconds < 0 {
        "Calculating…".into()
    } else if seconds < 60 {
        "Under a minute".into()
    } else if seconds < 3600 {
        let mins = (seconds + 59) / 60;
        format!("About {mins} min")
    } else {
        let hours = seconds / 3600;
        let mins = (seconds % 3600) / 60;
        format!("About {hours} h {mins} min")
    }
}

/// Serialized offline download worker (one active transfer).
#[derive(Debug, Default)]
pub struct DownloadQueue {
    active: Option<Active>,
    /// When false, `step` is a no-op until [`Self::resume_all`] / enqueue wakes work.
    pub running: bool,
    transfer: Option<Transfer>,
}

#[derive(Debug)]
struct Active {
    channel: i64,
    id: i64,
    revision: String,
    added: i64,
    next_chunk: u32,
    start_bytes: u64,
    started: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    /// Nothing queued / paused — idle.
    Idle,
    /// Advanced one chunk (or completed an item).
    Progress,
    /// Queue still has work; caller should schedule another step.
    Continue,
}

impl DownloadQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn transfer(&self) -> Option<&Transfer> {
        self.transfer.as_ref()
    }

    /// After unlock: demote interrupted `running` rows to `queued` and optionally wake.
    pub fn on_unlock(vault: &VaultSession) -> Result<()> {
        vault.catalog().reset_running_downloads()
    }

    pub fn wake(&mut self) {
        self.running = true;
    }

    pub fn pause_all(&mut self, vault: &VaultSession) -> Result<()> {
        vault.catalog().set_download_statuses(
            &["running", "queued"],
            DownloadStatus::Paused,
            "",
        )?;
        self.clear_active();
        self.running = false;
        Ok(())
    }

    pub fn resume_all(&mut self, vault: &VaultSession) -> Result<()> {
        vault.catalog().set_download_statuses(
            &["paused", "error", "running"],
            DownloadStatus::Queued,
            "",
        )?;
        self.running = true;
        Ok(())
    }

    pub fn pause_one(&mut self, vault: &VaultSession, channel: i64, id: i64) -> Result<()> {
        vault
            .catalog()
            .set_download_status(channel, id, DownloadStatus::Paused, None, None)?;
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.channel == channel && a.id == id)
        {
            self.clear_active();
        }
        Ok(())
    }

    pub fn resume_one(&mut self, vault: &VaultSession, channel: i64, id: i64) -> Result<()> {
        vault
            .catalog()
            .set_download_status(channel, id, DownloadStatus::Queued, Some(""), None)?;
        self.running = true;
        Ok(())
    }

    /// Cancel one queue entry and discard partial ciphertext unless already offline.
    pub fn remove(
        &mut self,
        vault: &VaultSession,
        cache: &mut MediaCache,
        channel: i64,
        id: i64,
    ) -> Result<()> {
        if let Some(row) = vault.catalog().get_download(channel, id)? {
            discard_partial(vault, cache, channel, id, &row.revision, row.progress)?;
            vault.catalog().delete_download(channel, id)?;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.channel == channel && a.id == id)
        {
            self.clear_active();
        }
        Ok(())
    }

    /// Cancel entire queue (not Saved/offline media).
    pub fn cancel_all(&mut self, vault: &VaultSession, cache: &mut MediaCache) -> Result<()> {
        let rows = vault.catalog().list_downloads(10_000, 0)?;
        for row in rows {
            discard_partial(
                vault,
                cache,
                row.channel,
                row.id,
                &row.revision,
                row.progress,
            )?;
        }
        vault.catalog().clear_downloads()?;
        self.clear_active();
        self.running = false;
        Ok(())
    }

    /// Fetch one chunk (or finish an item). Call from the UI frame loop / worker.
    pub fn step<S: RemoteBytes>(
        &mut self,
        vault: &VaultSession,
        cache: &mut MediaCache,
        source: &mut S,
    ) -> Result<StepOutcome> {
        if !self.running {
            return Ok(StepOutcome::Idle);
        }

        if self.active.is_none() {
            let Some(next) = vault.catalog().next_download()? else {
                self.running = false;
                self.transfer = None;
                return Ok(StepOutcome::Idle);
            };

            let Some(item) = vault.catalog().get_media(next.channel, next.id)? else {
                discard_partial(
                    vault,
                    cache,
                    next.channel,
                    next.id,
                    &next.revision,
                    next.progress,
                )?;
                vault.catalog().delete_download(next.channel, next.id)?;
                return Ok(StepOutcome::Continue);
            };

            if item.revision != next.revision {
                discard_partial(
                    vault,
                    cache,
                    next.channel,
                    next.id,
                    &next.revision,
                    next.progress,
                )?;
            }

            let mut complete = if item.revision == next.revision {
                resume_bytes(next.progress, item.size)
            } else {
                0
            };
            let mut next_chunk = if complete >= item.size {
                item.chunks()
            } else {
                (complete / u64::from(CHUNK_BYTES)) as u32
            };
            if vault.verify_offline(&item)? {
                next_chunk = item.chunks();
                complete = item.size;
            } else if let Some(missing) = (0..next_chunk)
                .find(|&index| !vault.has_pinned_chunk(&vault.media_chunk_id(&item, index)))
            {
                next_chunk = missing;
                complete = u64::from(missing) * u64::from(CHUNK_BYTES);
            }

            vault.catalog().set_download_status(
                item.channel,
                item.id,
                DownloadStatus::Running,
                Some(""),
                Some(complete),
            )?;
            vault
                .catalog()
                .set_download_revision(item.channel, item.id, &item.revision)?;

            self.active = Some(Active {
                channel: item.channel,
                id: item.id,
                revision: item.revision.clone(),
                added: next.added,
                next_chunk,
                start_bytes: complete,
                started: Instant::now(),
            });
            self.publish(&item, complete);
        }

        let active = self.active.as_ref().expect("active set");
        let channel = active.channel;
        let id = active.id;
        let revision = active.revision.clone();
        let added = active.added;
        let next_chunk = active.next_chunk;
        let start_bytes = active.start_bytes;
        let started = active.started;

        let Some(item) = vault.catalog().get_media(channel, id)? else {
            self.fail_active(vault, ERROR_CHANGED)?;
            return Ok(StepOutcome::Idle);
        };
        if item.revision != revision {
            self.fail_active(vault, ERROR_CHANGED)?;
            return Ok(StepOutcome::Idle);
        }

        if next_chunk < item.chunks() {
            if !enough_space(vault.root(), SPACE_RESERVE) {
                self.fail_active(vault, ERROR_NO_SPACE)?;
                return Ok(StepOutcome::Idle);
            }
            match cache.download_chunk(vault, source, &item, next_chunk) {
                Ok(()) => {
                    let next = next_chunk + 1;
                    let complete = item.size.min(u64::from(next) * u64::from(CHUNK_BYTES));
                    vault
                        .catalog()
                        .update_download_progress(channel, id, added, &revision, complete)?;
                    if let Some(a) = self.active.as_mut() {
                        a.next_chunk = next;
                    }
                    self.publish(&item, complete);
                }
                Err(e) => {
                    if matches!(
                        e,
                        VaultError::Connector {
                            retryable: true,
                            ..
                        }
                    ) {
                        // The next step reconnects without moving the persisted
                        // progress or marking a temporary outage as a bad item.
                        return Err(e);
                    }
                    let msg = classify_error(&e);
                    self.fail_active(vault, &msg)?;
                    return Ok(StepOutcome::Idle);
                }
            }
        }

        let next_chunk = self
            .active
            .as_ref()
            .map(|a| a.next_chunk)
            .unwrap_or(next_chunk);
        if next_chunk >= item.chunks() {
            // Best-effort thumb pin (images); videos may lack a still — offline still marks.
            if let Ok(bytes) = cache.thumbnail(vault, source, &item) {
                let _ = vault.put_chunk(&item.thumb_chunk_id(), &bytes);
            }
            if !vault.catalog().finish_download(&item, added)? {
                self.clear_active();
                return Ok(StepOutcome::Continue);
            }
            self.clear_active();
            return Ok(StepOutcome::Continue);
        }

        let _ = (start_bytes, started);
        Ok(StepOutcome::Progress)
    }

    fn publish(&mut self, item: &MediaItem, bytes: u64) {
        let started = self
            .active
            .as_ref()
            .map(|a| a.started)
            .unwrap_or_else(Instant::now);
        let start_bytes = self.active.as_ref().map(|a| a.start_bytes).unwrap_or(bytes);
        self.transfer = Some(Transfer {
            channel: item.channel,
            id: item.id,
            bytes,
            total: item.size,
            start_bytes,
            started,
        });
    }

    fn fail_active(&mut self, vault: &VaultSession, error: &str) -> Result<()> {
        if let Some(a) = self.active.take() {
            vault.catalog().set_download_status(
                a.channel,
                a.id,
                DownloadStatus::Error,
                Some(error),
                None,
            )?;
            // Pause remaining work (Android: pause queued/running on failure).
            vault.catalog().set_download_statuses(
                &["queued", "running"],
                DownloadStatus::Paused,
                "",
            )?;
        }
        self.transfer = None;
        self.running = false;
        Ok(())
    }

    fn clear_active(&mut self) {
        self.active = None;
        self.transfer = None;
    }
}

fn discard_partial(
    vault: &VaultSession,
    cache: &mut MediaCache,
    channel: i64,
    id: i64,
    revision: &str,
    bytes: u64,
) -> Result<()> {
    let latest = vault.catalog().get_media(channel, id)?;
    if let Some(ref item) = latest {
        if item.revision == revision && vault.catalog().is_offline(item)? {
            return Ok(());
        }
    }
    if revision.is_empty() {
        if let Some(item) = latest {
            if !vault.catalog().is_offline(&item)? {
                cache.remove_download(vault, &item)?;
            }
        }
        return Ok(());
    }
    let size = bytes.min(i32::MAX as u64).max(0);
    let prefix = MediaItem {
        id,
        channel,
        name: String::new(),
        mime: "application/octet-stream".into(),
        size,
        date: 0,
        width: 0,
        height: 0,
        duration: 0,
        revision: revision.into(),
        content_key: String::new(),
    };
    for n in 0..prefix.chunks() {
        let _ = vault.remove_chunk(&vault.media_chunk_id(&prefix, n));
    }
    Ok(())
}

fn classify_error(err: &VaultError) -> String {
    let text = err.to_string();
    if matches!(err, VaultError::Io(e) if e.kind() == std::io::ErrorKind::StorageFull) {
        return ERROR_NO_SPACE.into();
    }
    if text.contains("revision") || text.contains("incomplete") {
        return ERROR_CHANGED.into();
    }
    text
}

fn enough_space(root: &std::path::Path, need: u64) -> bool {
    match available_bytes(root) {
        Some(free) => free >= need,
        None => true,
    }
}

fn available_bytes(path: &std::path::Path) -> Option<u64> {
    let dir = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    #[cfg(unix)]
    {
        available_bytes_unix(&dir)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                directory: *const u16,
                available: *mut u64,
                total: *mut u64,
                free: *mut u64,
            ) -> i32;
        }
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut available = 0;
        // The path is NUL-terminated and only the first out parameter is used.
        let result = unsafe {
            GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (result != 0).then_some(available)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        None
    }
}

#[cfg(unix)]
fn available_bytes_unix(dir: &std::path::Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c = CString::new(dir.as_os_str().as_bytes()).ok()?;
    // Minimal POSIX statvfs without taking a libc crate dep (layout matches Linux/glibc & musl).
    #[repr(C)]
    struct StatVfs {
        f_bsize: u64,
        f_frsize: u64,
        f_blocks: u64,
        f_bfree: u64,
        f_bavail: u64,
        f_files: u64,
        f_ffree: u64,
        f_favail: u64,
        f_fsid: u64,
        f_flag: u64,
        f_namemax: u64,
        _spare: [u64; 6],
    }
    extern "C" {
        fn statvfs(path: *const core::ffi::c_char, buf: *mut StatVfs) -> i32;
    }
    let mut buf = unsafe { std::mem::zeroed::<StatVfs>() };
    let rc = unsafe { statvfs(c.as_ptr(), &mut buf) };
    if rc == 0 {
        Some(buf.f_bavail.saturating_mul(buf.f_frsize))
    } else {
        None
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Re-export for catalog enqueue timestamps.
pub(crate) fn enqueue_now_ms() -> i64 {
    now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_cache::MediaCache;
    use crate::VaultSession;
    use std::collections::HashMap;

    #[test]
    fn progress_clamps_and_aligns_resume() {
        assert_eq!(percent(0, 100), 0);
        assert_eq!(percent(50, 100), 50);
        assert_eq!(percent(1001, 1000), 100);
        assert_eq!(percent(10, 0), 0);
        assert_eq!(resume_bytes(150_000, 200_000), 131_072);
        assert_eq!(resume_bytes(200_000, 200_000), 200_000);
        assert_eq!(resume_bytes(0, 200_000), 0);
    }

    #[test]
    fn remaining_uses_only_new_bytes_since_resume() {
        assert_eq!(remaining_seconds(500_000, 1_000_000, 500_000, 1000), -1);
        assert_eq!(remaining_seconds(600_000, 1_000_000, 500_000, 1000), 4);
        assert_eq!(remaining_seconds(1_000_000, 1_000_000, 500_000, 1000), 0);
        assert_eq!(remaining_seconds(500_000, 1_000_000, 0, 0), -1);
    }

    #[test]
    fn format_bytes_labels() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1_048_576), "1.0 MiB");
    }

    struct MockSource {
        chunks: HashMap<(String, u32), Vec<u8>>,
        thumbs: HashMap<String, Vec<u8>>,
        max_range: u32,
        fail_after: Option<u32>,
        fetched: u32,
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
            self.fetched += 1;
            if self.fail_after == Some(index) {
                return Err(VaultError::Catalog("simulated fail".into()));
            }
            self.chunks
                .get(&(item.cache_key(), index))
                .cloned()
                .ok_or_else(|| VaultError::Catalog("no chunk".into()))
        }
    }

    fn sample(size: u64) -> MediaItem {
        MediaItem {
            id: 9,
            channel: 3,
            name: "clip.bin".into(),
            mime: "application/octet-stream".into(),
            size,
            date: 1,
            width: 0,
            height: 0,
            duration: 0,
            revision: "rev-z".into(),
            content_key: String::new(),
        }
    }

    #[test]
    fn queue_downloads_chunks_marks_offline_ciphertext_only() {
        let dir = std::env::temp_dir().join(format!("dl-q-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = sample(CHUNK_BYTES as u64 + 40);
        vault.catalog().upsert_channel(3, "Ch", "remote-3").unwrap();
        vault.catalog().upsert_media(&item).unwrap();
        assert_eq!(
            vault.catalog().enqueue_downloads(&[item.clone()]).unwrap(),
            1
        );

        let mut c0 = vec![1u8; CHUNK_BYTES as usize];
        c0[0] = 7;
        let c1 = vec![2u8; 40];
        let mut source = MockSource {
            chunks: HashMap::from([((item.cache_key(), 0), c0), ((item.cache_key(), 1), c1)]),
            thumbs: HashMap::from([(item.cache_key(), b"TH".to_vec())]),
            max_range: 1_048_576,
            fail_after: None,
            fetched: 0,
        };
        let mut cache = MediaCache::new();
        let mut q = DownloadQueue::new();
        q.wake();

        let mut steps = 0;
        loop {
            steps += 1;
            assert!(steps < 20, "queue did not finish");
            match q.step(&vault, &mut cache, &mut source).unwrap() {
                StepOutcome::Idle => break,
                StepOutcome::Progress | StepOutcome::Continue => {}
            }
        }

        assert!(vault.catalog().is_offline(&item).unwrap());
        assert_eq!(vault.catalog().download_count().unwrap(), 0);
        assert_eq!(source.fetched, 2);
        for entry in std::fs::read_dir(dir.join("chunks")).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(name.ends_with(".gcm"), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_and_resume_keeps_chunk_aligned_progress() {
        let dir = std::env::temp_dir().join(format!("dl-pause-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = sample(CHUNK_BYTES as u64 * 2);
        vault.catalog().upsert_channel(3, "Ch", "r").unwrap();
        vault.catalog().upsert_media(&item).unwrap();
        vault.catalog().enqueue_downloads(&[item.clone()]).unwrap();

        let mut source = MockSource {
            chunks: HashMap::from([
                ((item.cache_key(), 0), vec![3u8; CHUNK_BYTES as usize]),
                ((item.cache_key(), 1), vec![4u8; CHUNK_BYTES as usize]),
            ]),
            thumbs: HashMap::from([(item.cache_key(), b"T".to_vec())]),
            max_range: CHUNK_BYTES,
            fail_after: None,
            fetched: 0,
        };
        let mut cache = MediaCache::new();
        let mut q = DownloadQueue::new();
        q.wake();
        assert!(matches!(
            q.step(&vault, &mut cache, &mut source).unwrap(),
            StepOutcome::Progress
        ));
        let row = vault.catalog().get_download(3, 9).unwrap().unwrap();
        assert_eq!(row.progress, CHUNK_BYTES as u64);
        assert_eq!(row.status, DownloadStatus::Running);

        q.pause_all(&vault).unwrap();
        assert_eq!(
            vault.catalog().get_download(3, 9).unwrap().unwrap().status,
            DownloadStatus::Paused
        );
        assert!(matches!(
            q.step(&vault, &mut cache, &mut source).unwrap(),
            StepOutcome::Idle
        ));

        q.resume_all(&vault).unwrap();
        // Finish remaining chunk + complete.
        for _ in 0..5 {
            if matches!(
                q.step(&vault, &mut cache, &mut source).unwrap(),
                StepOutcome::Idle
            ) && vault.catalog().download_count().unwrap() == 0
            {
                break;
            }
        }
        assert!(vault.catalog().is_offline(&item).unwrap());
        // First chunk should not be re-fetched from the connector (vault hit).
        assert_eq!(source.fetched, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_discards_partial_ciphertext() {
        let dir = std::env::temp_dir().join(format!("dl-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = sample(CHUNK_BYTES as u64 + 10);
        vault.catalog().upsert_channel(3, "Ch", "r").unwrap();
        vault.catalog().upsert_media(&item).unwrap();
        vault.catalog().enqueue_downloads(&[item.clone()]).unwrap();
        let mut source = MockSource {
            chunks: HashMap::from([
                ((item.cache_key(), 0), vec![9u8; CHUNK_BYTES as usize]),
                ((item.cache_key(), 1), vec![8u8; 10]),
            ]),
            thumbs: HashMap::new(),
            max_range: 1_048_576,
            fail_after: None,
            fetched: 0,
        };
        let mut cache = MediaCache::new();
        let mut q = DownloadQueue::new();
        q.wake();
        let _ = q.step(&vault, &mut cache, &mut source).unwrap();
        assert!(vault.has_chunk(&item.media_chunk_id(0)));
        q.remove(&vault, &mut cache, 3, 9).unwrap();
        assert!(!vault.has_chunk(&item.media_chunk_id(0)));
        assert_eq!(vault.catalog().download_count().unwrap(), 0);
        assert!(!vault.catalog().is_offline(&item).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unlock_resets_running_to_queued() {
        let dir = std::env::temp_dir().join(format!("dl-unlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = VaultSession::create(&dir, b"4242", None).unwrap();
        let item = sample(100);
        vault.catalog().upsert_channel(3, "Ch", "r").unwrap();
        vault.catalog().upsert_media(&item).unwrap();
        vault.catalog().enqueue_downloads(&[item.clone()]).unwrap();
        vault
            .catalog()
            .set_download_status(3, 9, DownloadStatus::Running, None, Some(0))
            .unwrap();
        DownloadQueue::on_unlock(&vault).unwrap();
        assert_eq!(
            vault.catalog().get_download(3, 9).unwrap().unwrap().status,
            DownloadStatus::Queued
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
