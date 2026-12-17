//! Gallery-side Tato/mock bridge: IPC client + MediaCache `RemoteBytes` adapter.
//!
//! Gallery never opens AuthKey / TATOTALK_HOME — only framed IPC.

use std::collections::HashMap;
use std::env;

use gallery_core::{
    media_cache::RemoteBytes, Catalog, MediaCache, MediaItem, Result as CoreResult, VaultError,
    VaultSession, CHUNK_BYTES,
};
use gallery_ipc::{resolve_install_secret, GalleryClient, IpcError, PageResult};

/// Live IPC session used as the MediaCache remote.
pub struct IpcRemote {
    client: GalleryClient,
    account: String,
    /// Catalog channel id → connector channel id string.
    channel_remote: HashMap<i64, String>,
    max_range: u32,
}

impl IpcRemote {
    /// Connect using auto-managed IPC secret (or `GALLERY_IPC_SECRET` override).
    pub fn connect_from_env() -> Result<Self, String> {
        let secret = resolve_install_secret().map_err(|e| e.to_string())?;
        let endpoint = env::var("GALLERY_IPC_ENDPOINT").ok();
        let mut client =
            GalleryClient::connect(endpoint.as_deref(), &secret).map_err(|e| e.to_string())?;
        let max_range = client.capabilities().max_range;
        let identity = client.identity().map_err(|e| e.to_string())?;
        Ok(Self {
            client,
            account: identity.account,
            channel_remote: HashMap::new(),
            max_range,
        })
    }

    pub fn account(&self) -> &str {
        &self.account
    }

    pub fn register_channel(&mut self, catalog_id: i64, remote_id: String) {
        self.channel_remote.insert(catalog_id, remote_id);
    }

    fn remote_channel(&self, catalog_id: i64) -> CoreResult<&str> {
        self.channel_remote
            .get(&catalog_id)
            .map(|s| s.as_str())
            .ok_or_else(|| VaultError::Catalog(format!("no remote channel for {catalog_id}")))
    }

    /// Pull **all** Tato dialogs/channels and page each until the Android Lite
    /// checkpoint (history complete, or incremental scan reaches `floor`).
    ///
    /// Only `image/*` and `video/*` rows are upserted (Lite gallery catalogue).
    /// Thumbs are **not** prefetched — the Library grid loads them on demand.
    pub fn sync_catalog(
        &mut self,
        vault: &VaultSession,
        _cache: &mut MediaCache,
    ) -> Result<(usize, usize), String> {
        let channels = self
            .client
            .channels(&self.account)
            .map_err(|e| e.to_string())?;
        let catalog = vault.catalog();
        let mut media_count = 0usize;
        let mut channel_count = 0usize;

        for ch in channels {
            let catalog_id = catalog
                .ensure_channel(&ch.id, &ch.title)
                .map_err(|e| e.to_string())?;
            self.register_channel(catalog_id, ch.id.clone());
            channel_count += 1;

            let mut scan = catalog
                .begin_sync(catalog_id)
                .map_err(|e| e.to_string())?;
            loop {
                let cursor = if scan.cursor > 0 {
                    Some(scan.cursor.to_string())
                } else {
                    None
                };
                let page = self
                    .client
                    .page(&self.account, &ch.id, cursor.as_deref(), Some(50))
                    .map_err(|e| e.to_string())?;
                let (items, page_newest, next) =
                    ingest_page(catalog_id, &page).map_err(|e| e.to_string())?;
                media_count += items.len();
                let done = catalog
                    .commit_page(catalog_id, &mut scan, &items, next, page_newest)
                    .map_err(|e| e.to_string())?;
                if done {
                    break;
                }
            }
        }
        let _ = catalog.set_setting("tato_account", &self.account);
        Ok((channel_count, media_count))
    }

    /// Reload channel remote map from catalog after unlock.
    pub fn hydrate_channels_from_catalog(&mut self, catalog: &Catalog) -> CoreResult<()> {
        for ch in catalog.list_channels()? {
            if !ch.remote_key.is_empty() {
                self.channel_remote.insert(ch.id, ch.remote_key);
            }
        }
        Ok(())
    }
}

impl RemoteBytes for IpcRemote {
    fn max_range(&self) -> u32 {
        // Never request more than one 128 KiB block over hex IPC, even if a
        // peer advertises a larger max_range (hex of 1 MiB blows the frame cap).
        self.max_range.min(CHUNK_BYTES)
    }

    fn thumbnail(&mut self, item: &MediaItem) -> CoreResult<Vec<u8>> {
        let channel = self.remote_channel(item.channel)?.to_string();
        map_ipc(
            self.client
                .thumb(&self.account, &channel, &item.id.to_string(), &item.revision),
        )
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
    res.map_err(|e| VaultError::Catalog(e.to_string()))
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
