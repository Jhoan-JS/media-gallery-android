//! Gallery-side Tato/mock bridge: IPC client + MediaCache `RemoteBytes` adapter.
//!
//! Gallery never opens AuthKey / TATOTALK_HOME — only framed IPC.

use std::collections::HashMap;
use std::env;

use gallery_core::{
    media_cache::RemoteBytes, Catalog, MediaCache, MediaItem, Result as CoreResult, VaultError,
    VaultSession, CHUNK_BYTES,
};
use gallery_ipc::{GalleryClient, InstallSecret, IpcError};

/// Live IPC session used as the MediaCache remote.
pub struct IpcRemote {
    client: GalleryClient,
    account: String,
    /// Catalog channel id → connector channel id string.
    channel_remote: HashMap<i64, String>,
    max_range: u32,
}

impl IpcRemote {
    pub fn connect_from_env() -> Result<Self, String> {
        let secret_hex = env::var("GALLERY_IPC_SECRET")
            .map_err(|_| "GALLERY_IPC_SECRET (64 hex chars) is required".to_string())?;
        let secret = InstallSecret::from_hex(&secret_hex).map_err(|e| e.to_string())?;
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

    /// Pull channels + first page into the SQLCipher catalog; prefetch thumbs into MediaCache.
    pub fn sync_catalog(
        &mut self,
        vault: &VaultSession,
        cache: &mut MediaCache,
        limit_channels: usize,
    ) -> Result<(usize, usize), String> {
        let channels = self
            .client
            .channels(&self.account)
            .map_err(|e| e.to_string())?;
        let catalog = vault.catalog();
        let mut media_count = 0usize;
        let mut channel_count = 0usize;

        for ch in channels.into_iter().take(limit_channels.max(1)) {
            let catalog_id = catalog
                .ensure_channel(&ch.id, &ch.title)
                .map_err(|e| e.to_string())?;
            self.register_channel(catalog_id, ch.id.clone());
            channel_count += 1;

            let page = self
                .client
                .page(&self.account, &ch.id, None, Some(50))
                .map_err(|e| e.to_string())?;
            for row in page.items {
                let id: i64 = row
                    .id
                    .parse()
                    .map_err(|_| format!("media id not integer: {}", row.id))?;
                let item = MediaItem {
                    id,
                    channel: catalog_id,
                    name: row.name,
                    mime: row.mime,
                    size: row.size,
                    date: row.date,
                    width: row.width,
                    height: row.height,
                    duration: row.duration,
                    revision: row.revision,
                    content_key: row.content_key.unwrap_or_default(),
                };
                catalog.upsert_media(&item).map_err(|e| e.to_string())?;
                media_count += 1;
                // Best-effort thumb prefetch (encrypted into vault).
                let _ = cache.thumbnail(vault, self, &item);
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
        self.max_range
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

    fn range_blocks(
        &mut self,
        item: &MediaItem,
        first: u32,
        count: u32,
    ) -> CoreResult<Vec<(u32, Vec<u8>)>> {
        if count < 1 || count > 8 {
            return Err(VaultError::InvalidChunk("invalid range"));
        }
        let offset = u64::from(first) * u64::from(CHUNK_BYTES);
        let mut length = 0u32;
        for i in 0..count {
            match item.chunk_len(first + i) {
                Some(n) => length = length.saturating_add(n),
                None => break,
            }
        }
        if length == 0 || length > self.max_range {
            return Err(VaultError::InvalidChunk("invalid range length"));
        }
        let channel = self.remote_channel(item.channel)?.to_string();
        let bytes = map_ipc(self.client.range(
            &self.account,
            &channel,
            &item.id.to_string(),
            &item.revision,
            offset,
            length,
        ))?;
        let mut out = Vec::new();
        let mut cursor = 0usize;
        for i in 0..count {
            let Some(n) = item.chunk_len(first + i) else {
                break;
            };
            let n = n as usize;
            if cursor + n > bytes.len() {
                return Err(VaultError::InvalidChunk("incomplete range"));
            }
            out.push((first + i, bytes[cursor..cursor + n].to_vec()));
            cursor += n;
        }
        if cursor != bytes.len() {
            return Err(VaultError::InvalidChunk("range length mismatch"));
        }
        Ok(out)
    }
}

fn map_ipc(res: Result<Vec<u8>, IpcError>) -> CoreResult<Vec<u8>> {
    res.map_err(|e| VaultError::Catalog(e.to_string()))
}
