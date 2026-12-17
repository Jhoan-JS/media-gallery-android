//! Live Tato handler: AuthKey → MTProto via embedded tatotalk-cli → gallery-ipc ops.

use crate::sources::media_loc::{extract_media_location, fetch_range};
use gallery_ipc::{
    max_ipc_binary_bytes, validate_account, validate_channel_id, Capabilities, ChannelInfo,
    ConnectorHandler, Identity, IpcError, MediaRow, PageResult, Request, Response, Result,
};
use tatotalk_cli::commands::{build_get_dialogs_req, resolve_or_name, write_input_peer};
use tatotalk_cli::schema;
use tatotalk_cli::tl::TLWriter;
use tatotalk_cli::transport::PotatoConnection;
use tatotalk_cli::types;

pub struct TatoHandler {
    conn: PotatoConnection,
    account: String,
    caps: Capabilities,
    /// Resolved `upload.getFile` locations. The next 128 KiB chunks of the same
    /// file skip `messages.getHistory` (that lookup was once per chunk and stalled playback).
    file_locs: FileLocCache,
}

impl TatoHandler {
    /// Dial DC using AuthKey from TATOTALK_HOME / platform paths (owned by this process).
    pub fn connect(timeout_secs: u64) -> std::result::Result<Self, String> {
        let mut conn = PotatoConnection::new(None, timeout_secs)?;
        let account = resolve_account(&mut conn)?;
        Ok(Self {
            conn,
            account,
            caps: Capabilities::default(),
            file_locs: FileLocCache::default(),
        })
    }

    pub fn account(&self) -> &str {
        &self.account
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
        validate_account(account)?;
        if account != self.account {
            return Err(IpcError::Other("account mismatch".into()));
        }
        let raw = self
            .conn
            .invoke(&build_get_dialogs_req(200))
            .map_err(|e| IpcError::Other(e))?;
        let (items, entities) = types::parse_dialogs_full(&raw).map_err(|e| IpcError::Other(e))?;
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
                title: if title.is_empty() {
                    id.clone()
                } else {
                    title
                },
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
        if let Some(account) = req.account.as_deref() {
            validate_account(account)?;
            if account != self.account {
                return Err(IpcError::Other("account mismatch".into()));
            }
        }
        let limit = req.limit.unwrap_or(50).clamp(1, 100) as i32;
        let offset_id = req
            .cursor
            .as_deref()
            .filter(|c| !c.is_empty())
            .and_then(|c| c.parse::<i32>().ok())
            .unwrap_or(0);

        let (spec, access_hash) =
            resolve_or_name(&mut self.conn, channel).map_err(|e| IpcError::Other(e))?;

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

        let raw = self
            .conn
            .invoke(&w.build())
            .map_err(|e| IpcError::Other(e))?;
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
            let Some(media_bytes) = types::find_message_media(&raw, m.real_id)
                .map_err(|e| IpcError::Other(e))?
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
        // Best-effort: first aligned block (or 64 KiB) of the media body.
        let length = self.caps.rpc_block.min(65_536).max(4_096);
        fetch_bytes(self, req, 0, length)
    }

    fn range(&mut self, req: &Request) -> Result<Response> {
        let offset = req
            .offset
            .ok_or_else(|| IpcError::Other("offset required".into()))?;
        let length = req
            .length
            .ok_or_else(|| IpcError::Other("length required".into()))?;
        fetch_bytes(self, req, offset, length)
    }
}

fn fetch_bytes(
    handler: &mut TatoHandler,
    req: &Request,
    offset: u64,
    length: u32,
) -> Result<Response> {
    let channel = req
        .channel
        .as_deref()
        .ok_or_else(|| IpcError::Other("channel required".into()))?;
    let message_id = req
        .message_id
        .as_deref()
        .ok_or_else(|| IpcError::Other("message_id required".into()))?;
    let revision = req
        .revision
        .as_deref()
        .ok_or_else(|| IpcError::Other("revision required".into()))?;
    validate_channel_id(channel)?;

    let msg_id: i32 = message_id
        .parse()
        .map_err(|_| IpcError::Other("message_id must be an integer".into()))?;

    let key = (
        channel.to_string(),
        message_id.to_string(),
        revision.to_string(),
    );
    // One retry: a stale file reference is dropped and resolved again.
    let mut bytes = None;
    let mut last_err: Option<String> = None;
    for _attempt in 0..2 {
        let location = match handler.file_locs.get(&key) {
            Some(loc) => loc,
            None => {
                let loc = resolve_location(handler, channel, revision, msg_id)?;
                handler.file_locs.insert(key.clone(), loc.clone());
                loc
            }
        };
        match fetch_range(&mut handler.conn, &location, offset, length) {
            Ok(buf) => {
                bytes = Some(buf);
                break;
            }
            Err(e) => {
                last_err = Some(e);
                handler.file_locs.invalidate(&key);
            }
        }
    }
    let mut bytes = bytes.ok_or_else(|| {
        IpcError::Other(
            last_err.unwrap_or_else(|| format!("upload.getFile failed for message {message_id}")),
        )
    })?;
    // If MTProto returned more than asked (or a buggy length), never put a
    // multi-MiB hex blob into one IPC frame — trim to the requested window and
    // refuse anything that still exceeds the preferred hex budget.
    let want = length as usize;
    if bytes.len() > want {
        bytes.truncate(want);
    }
    if bytes.len() > max_ipc_binary_bytes() {
        return Err(IpcError::Other(format!(
            "range payload {} bytes exceeds IPC hex frame budget {}",
            bytes.len(),
            max_ipc_binary_bytes()
        )));
    }
    Ok(Response {
        id: req.id,
        ok: true,
        error: None,
        identity: None,
        capabilities: None,
        channels: None,
        page: None,
        data_hex: Some(hex::encode(bytes)),
    })
}

fn resolve_location(
    handler: &mut TatoHandler,
    channel: &str,
    revision: &str,
    msg_id: i32,
) -> Result<Vec<u8>> {
    let (spec, access_hash) =
        resolve_or_name(&mut handler.conn, channel).map_err(|e| IpcError::Other(e))?;
    let raw = fetch_history_at(&mut handler.conn, &spec, access_hash, msg_id)
        .map_err(|e| IpcError::Other(e))?;
    let media_bytes = types::find_message_media(&raw, msg_id as u32)
        .map_err(|e| IpcError::Other(e))?
        .ok_or_else(|| IpcError::Other(format!("media not found for message {msg_id}")))?;
    let loc = extract_media_location(&media_bytes).map_err(|e| IpcError::Other(e))?;
    if loc.revision != revision {
        return Err(IpcError::Other(format!(
            "revision mismatch: got {}, expected {revision}",
            loc.revision
        )));
    }
    Ok(loc.location)
}

/// Small FIFO of file locations so sequential 128 KiB reads do not repeat history RPCs.
#[derive(Debug, Default)]
struct FileLocCache {
    slots: Vec<((String, String, String), Vec<u8>)>,
}

impl FileLocCache {
    fn get(&self, key: &(String, String, String)) -> Option<Vec<u8>> {
        self.slots
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, loc)| loc.clone())
    }

    fn insert(&mut self, key: (String, String, String), location: Vec<u8>) {
        self.slots.retain(|(k, _)| k != &key);
        self.slots.push((key, location));
        if self.slots.len() > 32 {
            self.slots.remove(0);
        }
    }

    fn invalidate(&mut self, key: &(String, String, String)) {
        self.slots.retain(|(k, _)| k != key);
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
    use super::FileLocCache;

    fn key(n: u8) -> (String, String, String) {
        (format!("ch{n}"), format!("{n}"), format!("rev{n}"))
    }

    #[test]
    fn file_location_is_reused_until_invalidated_and_capped() {
        let mut cache = FileLocCache::default();
        let first = key(1);
        cache.insert(first.clone(), b"loc-1".to_vec());
        assert_eq!(cache.get(&first).as_deref(), Some(&b"loc-1"[..]));
        cache.insert(first.clone(), b"loc-1b".to_vec());
        assert_eq!(cache.get(&first).as_deref(), Some(&b"loc-1b"[..]));
        cache.invalidate(&first);
        assert!(cache.get(&first).is_none());

        for n in 0..40u8 {
            cache.insert(key(n), vec![n]);
        }
        assert!(cache.slots.len() <= 32);
        assert!(cache.get(&key(0)).is_none(), "oldest location should drop");
        assert_eq!(cache.get(&key(39)).as_deref(), Some(&[39][..]));
    }
}
