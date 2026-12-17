//! Gallery-side Tato/mock bridge: IPC client + MediaCache `RemoteBytes` adapter.
//!
//! Gallery never opens AuthKey / TATOTALK_HOME — only framed IPC.

use std::collections::HashMap;
use std::env;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use gallery_core::{
    media_cache::RemoteBytes, MediaItem, Result as CoreResult, VaultError, VaultSession,
    CHUNK_BYTES,
};
use gallery_ipc::{resolve_install_secret, GalleryClient, IpcError, PageResult};

use crate::connector_spawn::ConnectorSupervisor;

pub type SharedConnector = Arc<Mutex<ConnectorSupervisor>>;

/// Live IPC session used as the MediaCache remote.
pub struct IpcRemote {
    client: GalleryClient,
    account: String,
    /// Catalog channel id → connector channel id string.
    channel_remote: HashMap<i64, String>,
    max_range: u32,
}

impl IpcRemote {
    fn connect_until(deadline: Instant, cancel: Arc<AtomicBool>) -> CoreResult<Self> {
        let secret = resolve_install_secret().map_err(connector_error)?;
        let endpoint = env::var("GALLERY_IPC_ENDPOINT").ok();
        let mut client =
            GalleryClient::connect_until(endpoint.as_deref(), &secret, deadline, Some(cancel))
                .map_err(connector_error)?;
        let max_range = client.capabilities().max_range;
        let identity = client.identity_until(deadline).map_err(connector_error)?;
        Ok(Self {
            client,
            account: identity.account,
            channel_remote: HashMap::new(),
            max_range,
        })
    }

    pub fn connect(supervisor: &SharedConnector, cancel: Arc<AtomicBool>) -> CoreResult<Self> {
        match Self::connect_until(Instant::now() + Duration::from_secs(2), Arc::clone(&cancel)) {
            Ok(remote) => return Ok(remote),
            Err(VaultError::Connector {
                retryable: true, ..
            }) => {}
            Err(error) => return Err(error),
        }
        let deadline = Instant::now() + Duration::from_secs(28);
        loop {
            check_cancel(&cancel)?;
            if Instant::now() >= deadline {
                return Err(VaultError::Connector {
                    message: "connector startup timed out".into(),
                    retryable: true,
                });
            }
            match supervisor.try_lock() {
                Ok(mut guard) => {
                    guard
                        .ensure_connector_until(deadline, Some(Arc::clone(&cancel)))
                        .map_err(|message| VaultError::Connector {
                            message,
                            retryable: false,
                        })?;
                    break;
                }
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
                Err(TryLockError::Poisoned(_)) => {
                    return Err(VaultError::Connector {
                        message: "connector supervisor is unavailable".into(),
                        retryable: false,
                    });
                }
            }
        }
        Self::connect_until(Instant::now() + Duration::from_secs(3), cancel)
    }

    pub fn verify_account(&self, expected: &str) -> CoreResult<()> {
        if self.account != expected {
            return Err(VaultError::Connector {
                message: "Tato is connected to a different account than this vault".into(),
                retryable: false,
            });
        }
        Ok(())
    }

    pub fn register_channel(&mut self, catalog_id: i64, remote_id: String) {
        self.channel_remote.insert(catalog_id, remote_id);
    }

    fn remote_channel(&self, catalog_id: i64) -> CoreResult<&str> {
        self.channel_remote
            .get(&catalog_id)
            .map(|s| s.as_str())
            .ok_or_else(|| VaultError::Connector {
                message: format!("no remote channel for {catalog_id}"),
                retryable: true,
            })
    }

    /// Pull **all** Tato dialogs/channels and page each until the Android Lite
    /// checkpoint (history complete, or incremental scan reaches `floor`).
    ///
    /// Only `image/*` and `video/*` rows are upserted (Lite gallery catalogue).
    ///
    /// After each `commit_page`, `seed_page` runs **before** `on_progress` so the
    /// next catalogue `page` RPC waits until current-page thumbs are attempted.
    /// Android does not gate pages on thumbs (parallel ContentProvider), but
    /// desktop gallery-ipc has one handler — concurrent page+thumb starves the
    /// grid with `SourceUnavailable`.
    ///
    /// `on_progress` runs after thumbs are seeded (and once after the channel
    /// list is bound) so the UI can refresh from vault-backed previews —
    /// same progress idea as Android `SyncService` → `SYNC_CHANGED`.
    pub fn sync_catalog(
        &mut self,
        vault: &VaultSession,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(SyncProgress),
        mut seed_page: impl FnMut(&VaultSession, &mut Self, &[MediaItem]) -> CoreResult<()>,
    ) -> CoreResult<(usize, usize)> {
        check_cancel(cancel)?;
        let catalog = vault.catalog();
        catalog.bind_tato_account(&self.account)?;
        let channels = self
            .client
            .channels(&self.account)
            .map_err(connector_error)?;
        let mut media_count = 0usize;
        let mut channel_count = 0usize;
        on_progress(SyncProgress {
            channels: channels.len(),
            media: 0,
        });

        for ch in channels {
            check_cancel(cancel)?;
            let catalog_id = catalog.ensure_channel(&ch.id, &ch.title)?;
            self.register_channel(catalog_id, ch.id.clone());
            channel_count += 1;

            let mut scan = catalog.begin_sync(catalog_id)?;
            loop {
                check_cancel(cancel)?;
                let cursor = if scan.cursor > 0 {
                    Some(scan.cursor.to_string())
                } else {
                    None
                };
                let page = self
                    .client
                    .page(&self.account, &ch.id, cursor.as_deref(), Some(50))
                    .map_err(connector_error)?;
                check_cancel(cancel)?;
                let (items, page_newest, next) =
                    ingest_page(catalog_id, &page).map_err(VaultError::Catalog)?;
                media_count += items.len();
                let done = catalog.commit_page(catalog_id, &mut scan, &items, next, page_newest)?;
                // Gate the next page: seed vault thumbs while this IPC session
                // still owns the connector (no UI thumb workers contending).
                seed_page(vault, self, &items)?;
                on_progress(SyncProgress {
                    channels: channel_count,
                    media: media_count,
                });
                if done {
                    break;
                }
            }
        }
        Ok((channel_count, media_count))
    }
}

/// Snapshot after catalogue pages land in the vault DB (Android `sync_progress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncProgress {
    pub channels: usize,
    pub media: usize,
}

impl RemoteBytes for IpcRemote {
    fn max_range(&self) -> u32 {
        // Never request more than one 128 KiB block over hex IPC, even if a
        // peer advertises a larger max_range (hex of 1 MiB blows the frame cap).
        self.max_range.min(CHUNK_BYTES)
    }

    fn thumbnail(&mut self, item: &MediaItem) -> CoreResult<Vec<u8>> {
        let channel = self.remote_channel(item.channel)?.to_string();
        map_ipc(self.client.thumb(
            &self.account,
            &channel,
            &item.id.to_string(),
            &item.revision,
        ))
    }

    fn chunk(&mut self, item: &MediaItem, index: u32) -> CoreResult<Vec<u8>> {
        let length = item
            .chunk_len(index)
            .ok_or(VaultError::InvalidChunk("chunk index"))?;
        let offset = u64::from(index) * u64::from(CHUNK_BYTES);
        let channel = self.remote_channel(item.channel)?.to_string();
        map_ipc(self.client.range(
            &self.account,
            &channel,
            &item.id.to_string(),
            &item.revision,
            offset,
            length,
        ))
    }

    /// One IPC frame per 128 KiB chunk (default walk). Do not batch into a
    /// multi-MiB hex payload — that crashes the connector on FrameTooLarge.
    fn range_blocks(
        &mut self,
        item: &MediaItem,
        first: u32,
        count: u32,
    ) -> CoreResult<Vec<(u32, Vec<u8>)>> {
        if count < 1 || count > 8 {
            return Err(VaultError::InvalidChunk("invalid range"));
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let idx = first + i;
            if item.chunk_len(idx).is_none() {
                break;
            }
            out.push((idx, self.chunk(item, idx)?));
        }
        Ok(out)
    }
}

fn map_ipc(res: Result<Vec<u8>, IpcError>) -> CoreResult<Vec<u8>> {
    res.map_err(connector_error)
}

fn connector_error(error: IpcError) -> VaultError {
    if matches!(error, IpcError::ThumbnailUnavailable) {
        return VaultError::ThumbnailUnavailable;
    }
    VaultError::Connector {
        retryable: error.is_retryable_transport(),
        message: error.to_string(),
    }
}

pub fn check_cancel(cancel: &AtomicBool) -> CoreResult<()> {
    if cancel.load(Ordering::Acquire) {
        Err(VaultError::Locked)
    } else {
        Ok(())
    }
}

/// Convert an IPC page into catalog rows (images/videos only) + next cursor.
fn ingest_page(
    catalog_id: i64,
    page: &PageResult,
) -> Result<(Vec<MediaItem>, i64, Option<i64>), String> {
    let mut items = Vec::with_capacity(page.items.len());
    let mut page_newest: i64 = 0;
    for row in &page.items {
        if !(row.mime.starts_with("image/") || row.mime.starts_with("video/")) {
            continue;
        }
        let id: i64 = row
            .id
            .parse()
            .map_err(|_| format!("media id not integer: {}", row.id))?;
        page_newest = page_newest.max(id);
        items.push(MediaItem {
            id,
            channel: catalog_id,
            name: row.name.clone(),
            mime: row.mime.clone(),
            size: row.size,
            date: row.date,
            width: row.width,
            height: row.height,
            duration: row.duration,
            revision: row.revision.clone(),
            content_key: row.content_key.clone().unwrap_or_default(),
        });
    }
    if let Some(n) = page.newest.as_deref() {
        if let Ok(parsed) = n.parse::<i64>() {
            page_newest = page_newest.max(parsed);
        }
    }
    let next = match page.next.as_deref() {
        None => None,
        Some(s) if s.is_empty() || s == "-1" => None,
        Some(s) => Some(
            s.parse::<i64>()
                .map_err(|_| format!("page next not integer: {s}"))?,
        ),
    };
    Ok((items, page_newest, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gallery_ipc::MediaRow;

    #[test]
    fn ingest_keeps_images_and_videos_only() {
        let page = PageResult {
            items: vec![
                MediaRow {
                    id: "10".into(),
                    channel: "c".into(),
                    name: "a.jpg".into(),
                    mime: "image/jpeg".into(),
                    size: 1,
                    date: 1,
                    width: 1,
                    height: 1,
                    duration: 0,
                    revision: "r".into(),
                    content_key: None,
                },
                MediaRow {
                    id: "11".into(),
                    channel: "c".into(),
                    name: "doc.pdf".into(),
                    mime: "application/pdf".into(),
                    size: 1,
                    date: 1,
                    width: 0,
                    height: 0,
                    duration: 0,
                    revision: "r".into(),
                    content_key: None,
                },
                MediaRow {
                    id: "12".into(),
                    channel: "c".into(),
                    name: "v.mp4".into(),
                    mime: "video/mp4".into(),
                    size: 1,
                    date: 1,
                    width: 1,
                    height: 1,
                    duration: 1,
                    revision: "r".into(),
                    content_key: None,
                },
            ],
            next: Some("10".into()),
            newest: Some("12".into()),
        };
        let (items, newest, next) = ingest_page(7, &page).unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|i| i.is_image() || i.is_video()));
        assert_eq!(newest, 12);
        assert_eq!(next, Some(10));
    }
}
