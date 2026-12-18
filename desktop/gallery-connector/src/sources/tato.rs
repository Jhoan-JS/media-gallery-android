//! Live Tato handler: AuthKey → MTProto via embedded tatotalk-cli → gallery-ipc ops.

use crate::sources::dialogs::decode_dialogs;
use crate::sources::media_loc::{
    extract_media_location, fetch_range, is_preview_image, MediaFile, Preview,
};
use gallery_ipc::{
    max_ipc_binary_bytes, validate_account, validate_channel_id, Capabilities, ChannelInfo,
    ConnectorHandler, Identity, IpcError, MediaRow, PageResult, Request, Response, Result,
};
use std::time::{Duration, Instant};
use tatotalk_cli::commands::{build_get_dialogs_req, write_input_peer};
use tatotalk_cli::schema;
use tatotalk_cli::tl::TLWriter;
use tatotalk_cli::transport::PotatoConnection;
use tatotalk_cli::types;

pub struct TatoHandler {
    conn: PotatoConnection,
    account: String,
    reconnect: bool,
    use_large_ranges: bool,
    caps: Capabilities,
    file_locs: FileLocations,
    peer_hashes: Option<std::collections::HashMap<String, u64>>,
    window: Option<(MediaKey, u64, Vec<u8>)>,
    last_read: Option<(MediaKey, u64)>,
}

const BLOCK: u64 = gallery_core::CHUNK_BYTES as u64;
const MAX_WINDOW: u64 = 1024 * 1024;
const LOCATION_LIFETIME: Duration = Duration::from_secs(60);
type MediaKey = (String, String, String);

impl TatoHandler {
    /// Dial DC using AuthKey from TATOTALK_HOME / platform paths (owned by this process).
    pub fn connect(timeout_secs: u64) -> std::result::Result<Self, String> {
        let mut conn = PotatoConnection::new(None, timeout_secs)?;
        let account = resolve_account(&mut conn)?;
        Ok(Self {
            conn,
            account,
            reconnect: false,
            use_large_ranges: true,
            caps: Capabilities::default(),
            file_locs: FileLocations::default(),
            peer_hashes: None,
            window: None,
            last_read: None,
        })
    }

    fn remote<T>(
        &mut self,
        operation: impl FnOnce(&mut PotatoConnection) -> std::result::Result<T, String>,
    ) -> Result<T> {
        if self.reconnect {
            self.conn
                .reconnect(8)
                .map_err(|_| IpcError::SourceUnavailable)?;
            self.reconnect = false;
        }
        let result = operation(&mut self.conn);
        self.conn.drain_updates();
        result.map_err(|error| {
            // The pinned client returns formatted rather than typed transport errors.
            if error.starts_with("failed to send data:")
                || error.starts_with("RPC response timed out")
            {
                self.reconnect = true;
                IpcError::SourceUnavailable
            } else if error.contains("FILE_MIGRATE_") {
                IpcError::Other("Tato media requires a different data center".into())
            } else {
                IpcError::Other(error)
            }
        })
    }

    fn check_account(&self, account: Option<&str>) -> Result<()> {
        let account = account.ok_or_else(|| IpcError::Other("account required".into()))?;
        validate_account(account)?;
        if account != self.account {
            return Err(IpcError::Other("account mismatch".into()));
        }
        Ok(())
    }

    fn peer(&mut self, channel: &str) -> Result<(String, u64)> {
        if let Some(spec) = direct_peer(&self.account, channel) {
            return Ok((spec.to_owned(), 0));
        }
        if self.peer_hashes.is_none() {
            self.channels(&self.account.clone())?;
        }
        self.peer_hashes
            .as_ref()
            .and_then(|hashes| hashes.get(channel))
            .map(|&hash| (channel.to_owned(), hash))
            .ok_or(IpcError::DialogUnavailable)
    }

    fn media(&mut self, key: &MediaKey) -> Result<MediaFile> {
        if let Some(media) = self.file_locs.get(key) {
            return Ok(media);
        }
        let msg_id = key
            .1
            .parse::<i32>()
            .ok()
            .filter(|&id| id > 0)
            .ok_or_else(|| IpcError::Other("invalid media message id".into()))?;
        let (spec, access_hash) = self.peer(&key.0)?;
        let raw = self.remote(|conn| fetch_history_at(conn, &spec, access_hash, msg_id))?;
        let media_bytes = types::find_message_media(&raw, msg_id as u32)
            .map_err(IpcError::Other)?
            .ok_or_else(|| IpcError::Other("media is no longer available".into()))?;
        let media = extract_media_location(&media_bytes).map_err(IpcError::Other)?;
        if media.revision != key.2 {
            return Err(IpcError::Other("media revision changed".into()));
        }
        self.file_locs
            .remember_active(key.clone(), media.file.clone());
        Ok(media.file)
    }

    fn media_key(&self, req: &Request) -> Result<MediaKey> {
        self.check_account(req.account.as_deref())?;
        let channel = req
            .channel
            .as_deref()
            .ok_or_else(|| IpcError::Other("channel required".into()))?;
        validate_channel_id(channel)?;
        let id = req
            .message_id
            .as_deref()
            .ok_or_else(|| IpcError::Other("message id required".into()))?;
        let revision = req
            .revision
            .as_deref()
            .ok_or_else(|| IpcError::Other("revision required".into()))?;
        gallery_ipc::validate_revision(revision)?;
        Ok((channel.into(), id.into(), revision.into()))
    }

    fn invalidate_media(&mut self, key: &MediaKey) {
        self.file_locs.invalidate(key);
        if self
            .window
            .as_ref()
            .is_some_and(|(cached, _, _)| cached == key)
        {
            self.window = None;
        }
    }

    fn thumbnail_bytes(&mut self, key: &MediaKey) -> Result<Vec<u8>> {
        let preview = self.media(key)?.preview;
        match self.preview_bytes(preview) {
            Err(IpcError::Other(error)) if error.contains("FILE_REFERENCE") => {
                self.invalidate_media(key);
                let preview = self.media(key)?.preview;
                self.preview_bytes(preview).map_err(preview_fetch_error)
            }
            result => result.map_err(preview_fetch_error),
        }
    }

    fn preview_bytes(&mut self, preview: Option<Preview>) -> Result<Vec<u8>> {
        match preview.map(Preview::prefer_embedded) {
            Some(Preview::Embedded { bytes, .. }) => Ok(bytes.to_vec()),
            Some(Preview::Remote(preview)) => {
                self.remote(|conn| fetch_range(conn, &preview.location, 0, preview.size))
            }
            None => Err(IpcError::ThumbnailUnavailable),
        }
    }

    fn range_bytes(&mut self, key: &MediaKey, offset: u64, length: u32) -> Result<Vec<u8>> {
        let end = offset
            .checked_add(u64::from(length))
            .ok_or_else(|| IpcError::Other("range exceeds file".into()))?;
        let sequential = self
            .last_read
            .as_ref()
            .is_some_and(|(prev, at)| prev == key && *at == offset);
        if let Some((window_key, start, data)) = self.window.as_ref() {
            if window_key == key
                && self.file_locs.has_active(key)
                && offset >= *start
                && end - start <= data.len() as u64
            {
                let bytes = data[(offset - start) as usize..(end - start) as usize].to_vec();
                self.last_read = Some((key.clone(), end));
                return Ok(bytes);
            }
        }
        if !self.file_locs.has_active(key) {
            self.window = None;
        }
        let media = self.media(key)?;
        if end > media.size || length == 0 || length as u64 > BLOCK || offset % BLOCK != 0 {
            return Err(IpcError::Other("range outside media bounds".into()));
        }
        let window_len = aligned_window_len(
            offset,
            media.size,
            length,
            sequential && self.use_large_ranges,
        );
        match self.remote(|conn| fetch_range(conn, &media.location, offset, window_len)) {
            Ok(data) => {
                let bytes = data[..length as usize].to_vec();
                self.last_read = Some((key.clone(), end));
                self.window = (window_len > length).then(|| (key.clone(), offset, data));
                Ok(bytes)
            }
            Err(IpcError::Other(error)) if error.contains("FILE_REFERENCE") => {
                self.invalidate_media(key);
                let current = self.media(key)?;
                if end > current.size {
                    return Err(IpcError::Other("range outside refreshed media".into()));
                }
                self.remote(|conn| fetch_range(conn, &current.location, offset, length))
            }
            Err(IpcError::Other(error))
                if window_len > length
                    && (error.contains("LIMIT_INVALID") || error.contains("OFFSET_INVALID")) =>
            {
                // Keep single-block reads working on servers that reject larger windows.
                self.use_large_ranges = false;
                self.remote(|conn| fetch_range(conn, &media.location, offset, length))
            }
            Err(IpcError::SourceUnavailable) if window_len > length => {
                self.use_large_ranges = false;
                Err(IpcError::SourceUnavailable)
            }
            Err(error) => Err(error),
        }
    }
}

impl ConnectorHandler for TatoHandler {
    fn identity(&mut self) -> Result<Identity> {
        Ok(Identity {
            account: self.account.clone(),
        })
    }

    fn capabilities(&mut self) -> Capabilities {
        self.caps.clone()
    }

    fn channels(&mut self, account: &str) -> Result<Vec<ChannelInfo>> {
        self.check_account(Some(account))?;
        let raw = self.remote(|conn| conn.invoke(&build_get_dialogs_req(200)))?;
        let (items, entities) = decode_dialogs(&raw, &self.account).map_err(IpcError::Other)?;
        let peer_hashes: std::collections::HashMap<_, _> = entities
            .iter()
            .filter(|entity| entity.access_hash != 0)
            .map(|entity| {
                (
                    format!("{}_{}", entity.ptype, entity.id),
                    entity.access_hash,
                )
            })
            .collect();
        // Revalidate locations when the source's dialog list changes.
        self.file_locs = FileLocations::default();
        self.window = None;
        self.last_read = None;
        let lookup: std::collections::HashMap<(&str, u32), &str> = entities
            .iter()
            .map(|e| ((e.ptype, e.id), e.name.as_str()))
            .collect();
        let mut out = Vec::with_capacity(items.len());
        for d in items {
            let id = format!("{}_{}", d.ptype, d.peer_id);
            let title = lookup
                .get(&(d.ptype, d.peer_id))
                .copied()
                .unwrap_or("")
                .to_string();
            out.push(ChannelInfo {
                id: id.clone(),
                title: if title.is_empty() { id.clone() } else { title },
                unavailable: direct_peer(&self.account, &id).is_none()
                    && !peer_hashes.contains_key(&id),
                peer_key: Some(id),
            });
        }
        self.peer_hashes = Some(peer_hashes);
        Ok(out)
    }

    fn page(&mut self, req: &Request) -> Result<Response> {
        let channel = req
            .channel
            .as_deref()
            .ok_or_else(|| IpcError::Other("channel required".into()))?;
        validate_channel_id(channel)?;
        self.check_account(req.account.as_deref())?;
        let limit = req.limit.unwrap_or(50).clamp(1, 100) as i32;
        let offset_id = req
            .cursor
            .as_deref()
            .filter(|c| !c.is_empty())
            .and_then(|c| c.parse::<i32>().ok())
            .unwrap_or(0);

        let (spec, access_hash) = self.peer(channel)?;

        let mut w = TLWriter::new();
        w.ctor(
            schema::find_ctor("messages.getHistory")
                .ok_or_else(|| IpcError::Other("messages.getHistory missing".into()))?,
        );
        write_input_peer(&mut w, &spec, access_hash).map_err(|e| IpcError::Other(e))?;
        w.int(offset_id);
        w.int(0);
        w.int(0);
        w.int(limit);
        w.int(0);
        w.int(0);
        w.int(0);

        let raw = self.remote(|conn| conn.invoke(&w.build()))?;
        let page = decode_catalogue_page(&raw, channel, &mut self.file_locs)?;
        Ok(Response {
            id: req.id,
            ok: true,
            error: None,
            identity: None,
            capabilities: None,
            channels: None,
            page: Some(page),
            data_hex: None,
        })
    }

    fn thumb(&mut self, req: &Request) -> Result<Response> {
        let key = self.media_key(req)?;
        let bytes = self.thumbnail_bytes(&key)?;
        if !is_preview_image(&bytes) {
            return Err(IpcError::ThumbnailUnavailable);
        }
        media_response(req.id, bytes)
    }

    fn range(&mut self, req: &Request) -> Result<Response> {
        let key = self.media_key(req)?;
        let offset = req
            .offset
            .ok_or_else(|| IpcError::Other("offset required".into()))?;
        let length = req
            .length
            .ok_or_else(|| IpcError::Other("length required".into()))?;
        media_response(req.id, self.range_bytes(&key, offset, length)?)
    }
}

fn preview_fetch_error(error: IpcError) -> IpcError {
    match error {
        // The original's location was resolved. A rejected preview-specific
        // download can still fall back to reading the original in Gallery.
        IpcError::Other(message) if !message.contains("FLOOD_WAIT") => {
            IpcError::ThumbnailUnavailable
        }
        error => error,
    }
}

fn direct_peer<'a>(account: &str, channel: &'a str) -> Option<&'a str> {
    if account.strip_prefix("tato:") == Some(channel) && channel.starts_with("user_") {
        return Some("self");
    }
    let id = channel.strip_prefix("chat_")?.parse::<u32>().ok()?;
    (id != 0).then_some(channel)
}

fn decode_catalogue_page(
    raw: &[u8],
    channel: &str,
    locations: &mut FileLocations,
) -> Result<PageResult> {
    let messages = types::parse_messages_container(raw).map_err(IpcError::Other)?;
    let mut items = Vec::new();
    let mut oldest_real: Option<u32> = None;
    let mut newest_real: Option<u32> = None;
    for message in messages {
        oldest_real = Some(oldest_real.map_or(message.real_id, |id| id.min(message.real_id)));
        newest_real = Some(newest_real.map_or(message.real_id, |id| id.max(message.real_id)));
        if !matches!(
            message.media_ctor,
            types::C_MEDIA_PHOTO | types::C_MEDIA_DOCUMENT
        ) {
            continue;
        }
        let Some(media_bytes) =
            types::find_message_media(raw, message.real_id).map_err(IpcError::Other)?
        else {
            continue;
        };
        let Ok(loc) = extract_media_location(&media_bytes) else {
            continue;
        };
        if !(loc.mime.starts_with("image/") || loc.mime.starts_with("video/")) {
            continue;
        }
        let name = loc.filename.unwrap_or_else(|| {
            let text = message.text.trim();
            if text.is_empty() {
                format!("msg-{}", message.real_id)
            } else {
                text.to_string()
            }
        });
        let id = message.real_id.to_string();
        let size = loc.file.size;
        locations.remember_page(
            (channel.to_string(), id.clone(), loc.revision.clone()),
            loc.file,
        );
        items.push(MediaRow {
            id,
            channel: channel.to_string(),
            name,
            mime: loc.mime,
            size,
            date: i64::from(message.date_unix),
            width: loc.width,
            height: loc.height,
            duration: loc.duration,
            revision: loc.revision,
            content_key: loc.content_key,
        });
    }
    // A positive cursor advances to older history. An empty batch exhausts the channel.
    Ok(PageResult {
        items,
        next: oldest_real.map(|id| id.to_string()),
        newest: newest_real.map(|id| id.to_string()),
    })
}

fn aligned_window_len(offset: u64, size: u64, length: u32, sequential: bool) -> u32 {
    if !sequential {
        return length;
    }
    let mut limit = MAX_WINDOW;
    while offset % limit != 0 {
        limit /= 2;
    }
    (size - offset).min(limit) as u32
}

fn media_response(id: u64, bytes: Vec<u8>) -> Result<Response> {
    if bytes.len() > max_ipc_binary_bytes() {
        return Err(IpcError::Other(
            "media response exceeds IPC frame budget".into(),
        ));
    }
    Ok(Response {
        id,
        ok: true,
        error: None,
        identity: None,
        capabilities: None,
        channels: None,
        page: None,
        data_hex: Some(hex::encode(bytes)),
    })
}

/// Recent catalogue pages and actively used files have independent budgets.
/// Embedded previews are capped in the parser at 128 KiB per entry.
#[derive(Debug, Default)]
struct FileLocations {
    active: FileLocCache<32>,
    pages: FileLocCache<256>,
}

impl FileLocations {
    fn get(&mut self, key: &MediaKey) -> Option<MediaFile> {
        if let Some(entry) = self.active.get(key) {
            return Some(entry.file.clone());
        }
        let entry = self.pages.get(key)?.clone();
        let file = entry.file.clone();
        // The original lookup still governs expiry when a page entry becomes active.
        self.active.insert(key.clone(), entry);
        Some(file)
    }

    fn has_active(&self, key: &MediaKey) -> bool {
        self.active.get(key).is_some()
    }

    fn remember_active(&mut self, key: MediaKey, file: MediaFile) {
        self.active.insert(key, CachedFile::new(file));
    }

    fn remember_page(&mut self, key: MediaKey, file: MediaFile) {
        self.pages.insert(key, CachedFile::new(file));
    }

    fn invalidate(&mut self, key: &MediaKey) {
        self.active.invalidate(key);
        self.pages.invalidate(key);
    }
}

#[derive(Debug, Clone)]
struct CachedFile {
    file: MediaFile,
    resolved: Instant,
}

impl CachedFile {
    fn new(file: MediaFile) -> Self {
        Self {
            file,
            resolved: Instant::now(),
        }
    }

    fn fresh(&self) -> bool {
        self.resolved.elapsed() < LOCATION_LIFETIME
    }
}

#[derive(Debug, Default)]
struct FileLocCache<const CAPACITY: usize> {
    slots: Vec<(MediaKey, CachedFile)>,
}

impl<const CAPACITY: usize> FileLocCache<CAPACITY> {
    fn get(&self, key: &MediaKey) -> Option<&CachedFile> {
        self.slots
            .iter()
            .find(|(candidate, entry)| candidate == key && entry.fresh())
            .map(|(_, entry)| entry)
    }

    fn insert(&mut self, key: MediaKey, entry: CachedFile) {
        let now = Instant::now();
        self.slots.retain(|(candidate, cached)| {
            candidate != &key && now.duration_since(cached.resolved) < LOCATION_LIFETIME
        });
        if self.slots.len() == CAPACITY {
            self.slots.remove(0);
        }
        self.slots.push((key, entry));
    }

    fn invalidate(&mut self, key: &MediaKey) {
        self.slots.retain(|(candidate, _)| candidate != key);
    }
}

fn fetch_history_at(
    conn: &mut PotatoConnection,
    spec: &str,
    access_hash: u64,
    msg_id: i32,
) -> std::result::Result<Vec<u8>, String> {
    let offset = if msg_id >= i32::MAX {
        i32::MAX
    } else {
        msg_id + 1
    };
    let mut w = TLWriter::new();
    w.ctor(
        schema::find_ctor("messages.getHistory")
            .ok_or_else(|| "messages.getHistory missing".to_string())?,
    );
    write_input_peer(&mut w, spec, access_hash)?;
    w.int(offset);
    w.int(0);
    w.int(0);
    w.int(1);
    w.int(0);
    w.int(0);
    w.int(0);
    conn.invoke(&w.build())
}

fn resolve_account(conn: &mut PotatoConnection) -> std::result::Result<String, String> {
    // users.getUsers + inputUserSelf — same identity probe as `tatotalk status`.
    let mut w = TLWriter::new();
    w.ctor(
        schema::find_ctor("users.getUsers").ok_or_else(|| "users.getUsers missing".to_string())?,
    );
    w.ctor(types::C_VECTOR).int(1).ctor(0xF7C1B13F); // inputUserSelf
    let raw = conn.invoke(&w.build())?;
    let ents = types::parse_container_entities(&raw);
    if let Some(e) = ents.first() {
        return Ok(format!("tato:user_{}", e.id));
    }
    // Fallback: opaque auth key id (never the key bytes).
    Ok(format!("tato:key_{:016x}", conn.key_id))
}

#[cfg(test)]
mod tests {
    use super::{
        aligned_window_len, decode_catalogue_page, direct_peer, preview_fetch_error, types,
        FileLocations, IpcError, MediaFile, Preview, TLWriter, BLOCK, LOCATION_LIFETIME,
        MAX_WINDOW,
    };
    use std::time::Instant;

    fn media(tag: &[u8]) -> MediaFile {
        MediaFile {
            location: tag.to_vec(),
            preview: None,
            size: 1,
        }
    }

    #[test]
    fn only_basic_chats_and_the_signed_in_user_have_hashless_routes() {
        let account = "tato:user_7";
        assert_eq!(direct_peer(account, "chat_8"), Some("chat_8"));
        assert_eq!(direct_peer(account, "user_7"), Some("self"));
        for channel in ["channel_8", "user_8", "chat_0", "chat_invalid"] {
            assert!(direct_peer(account, channel).is_none());
        }
    }

    #[test]
    fn remote_preview_rejection_allows_original_fallback_without_masking_retries() {
        assert!(matches!(
            preview_fetch_error(IpcError::Other("preview cannot be fetched".into())),
            IpcError::ThumbnailUnavailable
        ));
        assert!(matches!(
            preview_fetch_error(IpcError::SourceUnavailable),
            IpcError::SourceUnavailable
        ));
        let stale = IpcError::Other("FILE_REFERENCE_EXPIRED".into());
        assert!(matches!(
            preview_fetch_error(stale),
            IpcError::ThumbnailUnavailable
        ));
        let limited = IpcError::Other("FLOOD_WAIT_30".into());
        assert!(
            matches!(preview_fetch_error(limited), IpcError::Other(message)
            if message == "FLOOD_WAIT_30")
        );
    }

    #[test]
    fn read_ahead_preserves_demand_and_power_of_two_alignment() {
        assert_eq!(
            aligned_window_len(0, 2 * MAX_WINDOW, BLOCK as u32, false),
            BLOCK as u32
        );
        assert_eq!(
            aligned_window_len(2 * BLOCK, 2 * MAX_WINDOW, BLOCK as u32, true),
            2 * BLOCK as u32
        );
        assert_eq!(
            aligned_window_len(MAX_WINDOW, 2 * MAX_WINDOW, BLOCK as u32, true),
            MAX_WINDOW as u32
        );
        assert_eq!(
            aligned_window_len(MAX_WINDOW, MAX_WINDOW + BLOCK + 17, BLOCK as u32, true),
            BLOCK as u32 + 17
        );
    }

    fn key(n: u8) -> (String, String, String) {
        (format!("ch{n}"), format!("{n}"), format!("rev{n}"))
    }

    #[test]
    fn file_location_is_reused_until_invalidated_and_capped() {
        let mut cache = FileLocations::default();
        let first = key(1);
        cache.remember_active(first.clone(), media(b"loc-1"));
        assert_eq!(
            cache
                .get(&first)
                .as_ref()
                .map(|loc| loc.location.as_slice()),
            Some(&b"loc-1"[..])
        );
        cache.remember_active(first.clone(), media(b"loc-1b"));
        assert_eq!(
            cache
                .get(&first)
                .as_ref()
                .map(|loc| loc.location.as_slice()),
            Some(&b"loc-1b"[..])
        );
        cache.invalidate(&first);
        assert!(cache.get(&first).is_none());

        for n in 0..40u8 {
            cache.remember_active(key(n), media(&[n]));
        }
        assert!(cache.active.slots.len() <= 32);
        assert!(cache.get(&key(0)).is_none(), "oldest location should drop");
        assert_eq!(
            cache
                .get(&key(39))
                .as_ref()
                .map(|loc| loc.location.as_slice()),
            Some(&[39][..])
        );
    }

    fn page_with_embedded_previews(first: u32) -> Vec<u8> {
        let mut writer = TLWriter::new();
        writer
            .ctor(types::C_MESSAGES_MESSAGES)
            .ctor(types::C_VECTOR)
            .int(100);
        for id in first..first + 100 {
            writer
                .ctor(types::C_MESSAGE_V2)
                .int(0x200)
                .uint(id)
                .ctor(types::C_PEER_CHANNEL)
                .uint(1)
                .uint(1)
                .string("")
                .ctor(types::C_MEDIA_DOCUMENT)
                .int(1)
                .ctor(0x87232BC7)
                .long(i64::from(id))
                .long(42)
                .uint(0)
                .string("video/mp4")
                .int(10_000)
                .ctor(types::C_PHOTO_CACHED_SIZE)
                .string("m")
                .ctor(types::C_FILE_LOCATION)
                .int(3)
                .long(20)
                .int(30)
                .long(40)
                .uint(320)
                .uint(240)
                .bytes(&[0xff, 0xd8, 0xff, 0xd9]);
        }
        writer.build()
    }

    #[test]
    fn catalogue_pages_seed_preview_locations_without_evicting_active_files() {
        let mut locations = FileLocations::default();
        let channel = "channel_1";
        for first_id in [1, 101] {
            let page = decode_catalogue_page(
                &page_with_embedded_previews(first_id),
                channel,
                &mut locations,
            )
            .unwrap();
            assert_eq!(page.items.len(), 100);
            for row in page.items {
                let key = (row.channel, row.id, row.revision);
                let preview = &locations.pages.get(&key).unwrap().file.preview;
                assert!(matches!(preview, Some(Preview::Embedded { .. })));
            }
        }
        let first = (channel.into(), "1".into(), "doc:1:10000".into());
        let saved_at = locations.pages.get(&first).unwrap().resolved;
        assert!(locations.get(&first).is_some());
        assert_eq!(locations.active.get(&first).unwrap().resolved, saved_at);
        assert!(locations
            .get(&(channel.into(), "1".into(), "doc:1:other".into()))
            .is_none());
        assert!(locations
            .get(&("channel_2".into(), "1".into(), first.2.clone()))
            .is_none());

        let third = page_with_embedded_previews(201);
        decode_catalogue_page(&third, channel, &mut locations).unwrap();
        assert_eq!(locations.pages.slots.len(), 256);
        assert!(locations.pages.get(&first).is_none());
        assert!(locations.get(&first).is_some());

        let recent = (channel.into(), "300".into(), "doc:300:10000".into());
        assert!(locations.get(&recent).is_some());
        locations.invalidate(&recent);
        assert!(locations.get(&recent).is_none());
    }

    #[test]
    fn expired_page_location_is_not_promoted() {
        let mut locations = FileLocations::default();
        let key = key(1);
        locations.remember_page(key.clone(), media(b"loc"));
        locations.pages.slots[0].1.resolved = Instant::now() - LOCATION_LIFETIME;
        assert!(locations.get(&key).is_none());
        assert!(!locations.has_active(&key));
    }
}
