//! Live Tato handler: AuthKey → MTProto via embedded tatotalk-cli → gallery-ipc ops.

use crate::sources::media_loc::{extract_media_location, fetch_range, is_jpeg, MediaLoc, Preview};
use gallery_ipc::{
    max_ipc_binary_bytes, validate_account, validate_channel_id, Capabilities, ChannelInfo,
    ConnectorHandler, Identity, IpcError, MediaRow, PageResult, Request, Response, Result,
};
use std::time::{Duration, Instant};
use tatotalk_cli::commands::{build_get_dialogs_req, resolve_or_name, write_input_peer};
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
    /// Resolved `upload.getFile` locations. The next 128 KiB chunks of the same
    /// file skip `messages.getHistory` (that lookup was once per chunk and stalled playback).
    file_locs: FileLocCache,
    peer_hashes: std::collections::HashMap<String, u64>,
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
            file_locs: FileLocCache::default(),
            peer_hashes: Default::default(),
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
        if let Some(&access_hash) = self.peer_hashes.get(channel) {
            return Ok((channel.to_owned(), access_hash));
        }
        self.remote(|conn| resolve_or_name(conn, channel))
    }

    fn media(&mut self, key: &MediaKey) -> Result<MediaLoc> {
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
        self.file_locs.insert(key.clone(), media.clone());
        Ok(media)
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
                && self.file_locs.contains(key)
                && offset >= *start
                && end - start <= data.len() as u64
            {
                let bytes = data[(offset - start) as usize..(end - start) as usize].to_vec();
                self.last_read = Some((key.clone(), end));
                return Ok(bytes);
            }
        }
        if !self.file_locs.contains(key) {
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
                self.file_locs.invalidate(key);
                self.window = None;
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
        let (items, entities) = types::parse_dialogs_full(&raw).map_err(|e| IpcError::Other(e))?;
        self.peer_hashes = entities
            .iter()
            .filter(|entity| entity.access_hash != 0 || entity.ptype == "chat")
            .map(|entity| {
                (
                    format!("{}_{}", entity.ptype, entity.id),
                    entity.access_hash,
                )
            })
            .collect();
        // Revalidate locations when the source's dialog list changes.
        self.file_locs = FileLocCache::default();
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
                peer_key: Some(id),
            });
        }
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
        let msgs = types::parse_messages_container(&raw).map_err(|e| IpcError::Other(e))?;

        let mut items = Vec::new();
        let mut oldest_real: Option<u32> = None;
        let mut newest_real: Option<u32> = None;
        for m in &msgs {
            oldest_real = Some(match oldest_real {
                Some(o) => o.min(m.real_id),
                None => m.real_id,
            });
            newest_real = Some(match newest_real {
                Some(n) => n.max(m.real_id),
                None => m.real_id,
            });
            if m.media_ctor == 0
                || !matches!(m.media_ctor, types::C_MEDIA_PHOTO | types::C_MEDIA_DOCUMENT)
            {
                continue;
            }
            let Some(media_bytes) =
                types::find_message_media(&raw, m.real_id).map_err(|e| IpcError::Other(e))?
            else {
                continue;
            };
            let loc = match extract_media_location(&media_bytes) {
                Ok(l) => l,
                Err(_) => continue,
            };
            // Gallery Lite catalogue: photos + videos only (skip other documents).
            if !(loc.mime.starts_with("image/") || loc.mime.starts_with("video/")) {
                continue;
            }
            let name = loc
                .filename
                .clone()
                .or_else(|| {
                    let t = m.text.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                })
                .unwrap_or_else(|| format!("msg-{}", m.real_id));
            items.push(MediaRow {
                id: m.real_id.to_string(),
                channel: channel.to_string(),
                name,
                mime: loc.mime,
                size: loc.size,
                date: i64::from(m.date_unix),
                width: loc.width,
                height: loc.height,
                duration: loc.duration,
                revision: loc.revision,
                content_key: loc.content_key,
            });
        }

        // Positive next cursor → older history (Android contract).
        // Empty message batch ⇒ exhausted (None / complete).
        let next = if msgs.is_empty() {
            None
        } else {
            oldest_real.map(|id| id.to_string())
        };
        let newest = newest_real.map(|id| id.to_string());

        Ok(Response {
            id: req.id,
            ok: true,
            error: None,
            identity: None,
            capabilities: None,
            channels: None,
            page: Some(PageResult {
                items,
                next,
                newest,
            }),
            data_hex: None,
        })
    }

    fn thumb(&mut self, req: &Request) -> Result<Response> {
        let key = self.media_key(req)?;
        let preview = self.media(&key)?.preview;
        let bytes = match preview {
            Some(Preview::Embedded(bytes)) => bytes.to_vec(),
            Some(Preview::Remote { location, size }) => {
                self.remote(|conn| fetch_range(conn, &location, 0, size))?
            }
            None => return Err(IpcError::ThumbnailUnavailable),
        };
        if !is_jpeg(&bytes) {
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

/// Small FIFO of file locations so sequential 128 KiB reads do not repeat history RPCs.
#[derive(Debug, Default)]
struct FileLocCache {
    slots: Vec<(MediaKey, MediaLoc, Instant)>,
}

impl FileLocCache {
    fn valid(&self, key: &MediaKey) -> Option<&MediaLoc> {
        self.slots
            .iter()
            .find(|(candidate, _, resolved)| {
                candidate == key && resolved.elapsed() < LOCATION_LIFETIME
            })
            .map(|(_, location, _)| location)
    }

    fn get(&self, key: &MediaKey) -> Option<MediaLoc> {
        self.valid(key).cloned()
    }

    fn contains(&self, key: &MediaKey) -> bool {
        self.valid(key).is_some()
    }

    fn insert(&mut self, key: MediaKey, location: MediaLoc) {
        self.slots.retain(|(candidate, _, resolved)| {
            candidate != &key && resolved.elapsed() < LOCATION_LIFETIME
        });
        self.slots.push((key, location, Instant::now()));
        if self.slots.len() > 32 {
            self.slots.remove(0);
        }
    }

    fn invalidate(&mut self, key: &MediaKey) {
        self.slots.retain(|(candidate, _, _)| candidate != key);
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
    use super::{aligned_window_len, FileLocCache, MediaLoc, BLOCK, MAX_WINDOW};

    fn media(tag: &[u8]) -> MediaLoc {
        MediaLoc {
            location: tag.to_vec(),
            preview: None,
            mime: "image/jpeg".into(),
            size: 1,
            filename: None,
            width: 1,
            height: 1,
            duration: 0,
            revision: "r1".into(),
            content_key: None,
        }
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
        let mut cache = FileLocCache::default();
        let first = key(1);
        cache.insert(first.clone(), media(b"loc-1"));
        assert_eq!(
            cache
                .get(&first)
                .as_ref()
                .map(|loc| loc.location.as_slice()),
            Some(&b"loc-1"[..])
        );
        cache.insert(first.clone(), media(b"loc-1b"));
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
            cache.insert(key(n), media(&[n]));
        }
        assert!(cache.slots.len() <= 32);
        assert!(cache.get(&key(0)).is_none(), "oldest location should drop");
        assert_eq!(
            cache
                .get(&key(39))
                .as_ref()
                .map(|loc| loc.location.as_slice()),
            Some(&[39][..])
        );
    }
}
