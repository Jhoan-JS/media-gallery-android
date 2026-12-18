//! Compatibility for Tato dialog replies whose entity table has extra entries.

use std::collections::{HashMap, HashSet};

use tatotalk_cli::{tl::TLReader, types};
use types::{DialogItem, EntityName};

type Dialogs = (Vec<DialogItem>, Vec<EntityName>);

pub fn decode_dialogs(raw: &[u8], account: &str) -> Result<Dialogs, String> {
    if let Some(dialogs) = read_dialog_tables(raw, account) {
        return dialogs;
    }
    match types::parse_dialogs_full(raw) {
        Err(error) if error.starts_with("failed to locate chats vector") => Err(format!(
            "{error}; could not verify the dialog entity tables"
        )),
        result => result,
    }
}

fn read_dialog_tables(raw: &[u8], account: &str) -> Option<Result<Dialogs, String>> {
    let mut r = TLReader::new(raw);
    match r.ctor().ok()? {
        types::C_MESSAGES_DIALOGS => {}
        types::C_MESSAGES_DIALOGS_SLICE => {
            r.uint().ok()?;
        }
        _ => return None,
    }
    if r.ctor().ok()? != types::C_VECTOR || raw.len() % 4 != 0 {
        return None;
    }
    let count = r.uint().ok()? as usize;
    let (dialogs, messages_start) = read_dialog_headers(raw, r.pos, count)?;

    // The trailing vectors carry their own lengths. Never look for access
    // hashes in the messages: their bodies can contain the same constructors.
    let tail = &raw[messages_start + 8..];
    let (users_start, users) = tail_vector(tail, is_user)?;
    let (chats_start, chats) = tail_vector(&tail[..users_start], is_chat)?;
    if word(raw, messages_start + 4)? == 0 && chats_start != 0 {
        return None;
    }

    Some(resolve_dialogs(
        dialogs,
        account,
        [
            (&tail[chats_start..users_start], chats),
            (&tail[users_start..], users),
        ],
    ))
}

fn resolve_dialogs(
    dialogs: Vec<DialogItem>,
    account: &str,
    tables: [(&[u8], Vec<usize>); 2],
) -> Result<Dialogs, String> {
    let mut entities = HashMap::new();
    for (body, offsets) in tables {
        let mut end = body.len();
        for start in offsets {
            let record = &body[start..end];
            end = start;
            let entity = read_entity(record).ok_or("invalid entry in the dialog entity tables")?;
            if entities.insert((entity.ptype, entity.id), entity).is_some() {
                return Err("duplicate peer in the dialog entity tables".into());
            }
        }
    }

    let self_id = account
        .strip_prefix("tato:user_")
        .and_then(|id| id.parse::<u32>().ok());
    let mut relevant = Vec::with_capacity(dialogs.len());
    for dialog in &dialogs {
        let is_self = dialog.ptype == "user" && self_id == Some(dialog.peer_id);
        let entity = match entities.remove(&(dialog.ptype, dialog.peer_id)) {
            Some(entity) => entity,
            None if is_self => continue, // inputPeerSelf needs no entity entry or hash.
            None => return Err("dialog has no matching peer in the entity tables".into()),
        };
        if entity.access_hash == 0 && dialog.ptype != "chat" && !is_self {
            return Err("dialog peer has no routing hash".into());
        }
        relevant.push(entity);
    }
    Ok((dialogs, relevant))
}

fn read_dialog_headers(raw: &[u8], start: usize, count: usize) -> Option<(Vec<DialogItem>, usize)> {
    let mut items = Vec::new();
    let mut peers = HashSet::new();
    let mut pos = start;
    while let Some(ctor) = word(raw, pos) {
        if matches!(ctor, types::C_DIALOG | types::C_DIALOG_V2) {
            let mut r = TLReader::new(&raw[pos..]);
            r.ctor().ok()?;
            r.uint().ok()?;
            let ptype = match r.ctor().ok()? {
                types::C_PEER_USER => "user",
                types::C_PEER_CHAT => "chat",
                types::C_PEER_CHANNEL => "channel",
                _ => return None,
            };
            let peer_id = r.uint().ok()?;
            let top_message = r.uint().ok()?;
            r.uint().ok()?; // read inbox max ID
            r.uint().ok()?; // read outbox max ID
            let unread = r.uint().ok()?;
            let mentions = r.uint().ok()?;
            if items.len() == count || peer_id == 0 || !peers.insert((ptype, peer_id)) {
                return None;
            }
            items.push(DialogItem {
                ptype,
                peer_id,
                top_message,
                unread,
                mentions,
            });
            pos += r.pos;
            continue;
        }
        if ctor == types::C_VECTOR {
            let messages = word(raw, pos + 4)?;
            let next = word(raw, pos + 8)?;
            let looks_like_messages = if messages == 0 {
                next == types::C_VECTOR
            } else {
                matches!(
                    next,
                    types::C_MESSAGE | types::C_MESSAGE_V2 | types::C_MESSAGE_EMPTY
                )
            };
            if looks_like_messages {
                return (items.len() == count).then_some((items, pos));
            }
        }
        if pos == start && count != 0 {
            return None;
        }
        pos += 4;
    }
    None
}

/// Find a vector ending at `raw.len()` by matching its declared count to the
/// recognized record starts in that suffix. Variable entity tails are opaque.
/// Ambiguous candidates and unrecognized record layouts fail closed.
fn tail_vector(raw: &[u8], is_record: fn(u32) -> bool) -> Option<(usize, Vec<usize>)> {
    let mut offsets = Vec::new();
    let mut found = None;
    for offset in (0..raw.len()).step_by(4).rev() {
        let ctor = word(raw, offset)?;
        if is_record(ctor) {
            offsets.push(offset);
        } else if ctor == types::C_VECTOR && word(raw, offset + 4) == Some(offsets.len() as u32) {
            let first = offsets.last().copied().unwrap_or(raw.len());
            if first == offset + 8 {
                if found.is_some() {
                    return None;
                }
                found = Some((offset, offsets.clone()));
            }
        }
    }
    found.map(|(start, offsets)| {
        let relative = offsets.into_iter().map(|offset| offset - start).collect();
        (start, relative)
    })
}

fn is_chat(ctor: u32) -> bool {
    matches!(
        ctor,
        types::C_CHAT
            | types::C_CHANNEL
            | types::C_CHAT_FORBIDDEN
            | types::C_CHANNEL_FORBIDDEN
            | types::C_CHAT_EMPTY
    )
}

fn is_user(ctor: u32) -> bool {
    matches!(
        ctor,
        types::C_USER | types::C_USER_POTATO | types::C_USER_EMPTY
    )
}

fn read_entity(record: &[u8]) -> Option<EntityName> {
    let mut r = TLReader::new(record);
    let ctor = r.ctor().ok()?;
    let (ptype, id, access_hash, name) = match ctor {
        types::C_CHANNEL | types::C_CHANNEL_FORBIDDEN | types::C_CHAT | types::C_CHAT_FORBIDDEN => {
            r.uint().ok()?;
            let kind = if matches!(ctor, types::C_CHANNEL | types::C_CHANNEL_FORBIDDEN) {
                "channel"
            } else {
                "chat"
            };
            (kind, r.uint().ok()?, r.ulong().ok()?, r.string().ok()?)
        }
        types::C_CHAT_EMPTY | types::C_USER_EMPTY => {
            let kind = if ctor == types::C_CHAT_EMPTY {
                "chat"
            } else {
                "user"
            };
            (kind, r.uint().ok()?, 0, String::new())
        }
        types::C_USER_POTATO => {
            r.uint().ok()?;
            r.uint().ok()?;
            ("user", r.uint().ok()?, r.ulong().ok()?, r.string().ok()?)
        }
        types::C_USER => {
            let flags = r.uint().ok()?;
            let id = r.uint().ok()?;
            let access_hash = if flags & 1 != 0 { r.ulong().ok()? } else { 0 };
            let mut names = [String::new(), String::new(), String::new()];
            for (name, flag) in names.iter_mut().zip([2, 4, 8]) {
                if flags & flag != 0 {
                    *name = r.string().ok()?;
                }
            }
            let [first, last, username] = names;
            let name = [first, username, last]
                .into_iter()
                .find(|name| !name.trim().is_empty());
            ("user", id, access_hash, name.unwrap_or_default())
        }
        _ => return None,
    };
    (id > 0).then(|| EntityName {
        ptype,
        id,
        access_hash,
        name: name.trim().to_owned(),
    })
}

fn word(raw: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        raw.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tatotalk_cli::tl::TLWriter;

    fn envelope(ctor: u32, peers: &[(u32, u32)]) -> TLWriter {
        let mut w = TLWriter::new();
        w.ctor(ctor);
        if ctor == types::C_MESSAGES_DIALOGS_SLICE {
            w.int(200);
        }
        w.ctor(types::C_VECTOR).int(peers.len() as i32);
        for &(peer, id) in peers {
            w.ctor(types::C_DIALOG_V2).int(0).ctor(peer).uint(id);
            w.int(42).int(0).int(0).int(0).int(0);
        }
        w
    }

    fn chat(w: &mut TLWriter, kind: u32, id: u32, hash: u64, title: &str) {
        w.ctor(kind).int(0).uint(id).ulong(hash).string(title);
    }

    #[test]
    fn ten_dialogs_can_have_eleven_chat_entities() {
        let peers: Vec<_> = (1..=10).map(|id| (types::C_PEER_CHANNEL, id)).collect();
        let mut w = envelope(types::C_MESSAGES_DIALOGS, &peers);
        w.ctor(types::C_VECTOR).int(0);
        w.ctor(types::C_VECTOR).int(11);
        chat(&mut w, types::C_CHAT, 10, 0, "Extra chat");
        for id in 1..=10 {
            chat(
                &mut w,
                types::C_CHANNEL,
                id,
                1000 + u64::from(id),
                "Synthetic channel",
            );
        }
        w.ctor(types::C_VECTOR).int(0);
        let raw = w.build();
        assert!(matches!(types::parse_dialogs_full(&raw), Err(error)
            if error == "failed to locate chats vector (expected 10 chat/channel)"));
        let (items, entities) = decode_dialogs(&raw, "tato:user_99").unwrap();
        assert_eq!(items.len(), 10);
        assert_eq!(entities.len(), 10);
        for (n, entity) in entities.iter().enumerate() {
            assert_eq!(entity.ptype, "channel");
            assert_eq!(entity.id, n as u32 + 1);
            assert_eq!(entity.access_hash, n as u64 + 1001);
        }
    }

    #[test]
    fn typed_ids_and_users_are_resolved_from_the_trailing_tables() {
        let mut w = envelope(
            types::C_MESSAGES_DIALOGS_SLICE,
            &[
                (types::C_PEER_CHAT, 7),
                (types::C_PEER_CHANNEL, 7),
                (types::C_PEER_USER, 8),
                (types::C_PEER_USER, 99),
            ],
        );
        w.ctor(types::C_VECTOR)
            .int(1)
            .ctor(types::C_MESSAGE_V2)
            .int(0);
        // This vector-sized pattern matches the pinned parser's expected count
        // but belongs to a message, outside the trailing entity tables.
        w.ctor(types::C_VECTOR).int(1);
        chat(&mut w, types::C_CHANNEL, 7, 9999, "Message contents");
        w.ctor(types::C_VECTOR).int(2);
        chat(&mut w, types::C_CHAT, 7, 0, "Synthetic chat");
        chat(&mut w, types::C_CHANNEL, 7, 1234, "Synthetic channel");
        w.ctor(types::C_VECTOR).int(1);
        w.ctor(types::C_USER).int(1).uint(8).ulong(5678);
        let raw = w.build();
        let (_, pinned) = types::parse_dialogs_full(&raw).unwrap();
        assert!(pinned.iter().any(|e| e.access_hash == 9999));
        let (items, entities) = decode_dialogs(&raw, "tato:user_99").unwrap();
        assert_eq!(items.len(), 4);
        let keys: Vec<_> = entities
            .iter()
            .map(|e| (e.ptype, e.id, e.access_hash))
            .collect();
        assert_eq!(
            keys,
            [("chat", 7, 0), ("channel", 7, 1234), ("user", 8, 5678)]
        );
        assert_eq!(entities[0].name, "Synthetic chat");
        assert!(entities[2].name.is_empty());
        assert!(decode_dialogs(&raw, "tato:user_100").is_err());
        assert!(decode_dialogs(&raw[..raw.len() - 8], "tato:user_99").is_err());
    }

    #[test]
    fn rejects_missing_or_duplicate_channel_routes() {
        for [first, second] in [[7, 7], [8, 9], [7, 8]] {
            let mut w = envelope(types::C_MESSAGES_DIALOGS, &[(types::C_PEER_CHANNEL, 7)]);
            w.ctor(types::C_VECTOR).int(0);
            w.ctor(types::C_VECTOR).int(2);
            chat(&mut w, types::C_CHANNEL, first, 0, "Unroutable channel");
            chat(&mut w, types::C_CHANNEL, second, 42, "Synthetic channel");
            w.ctor(types::C_VECTOR).int(0);
            assert!(decode_dialogs(&w.build(), "tato:user_99").is_err());
        }
    }

    #[test]
    fn preserves_known_forbidden_channel_prefix() {
        let mut w = envelope(types::C_MESSAGES_DIALOGS, &[(types::C_PEER_CHANNEL, 7)]);
        w.ctor(types::C_VECTOR).int(0);
        w.ctor(types::C_VECTOR).int(1);
        chat(
            &mut w,
            types::C_CHANNEL_FORBIDDEN,
            7,
            1234,
            "Synthetic channel",
        );
        w.ctor(types::C_VECTOR).int(0);
        let (_, entities) = decode_dialogs(&w.build(), "tato:user_99").unwrap();
        assert_eq!(entities.len(), 1);
        assert_eq!(
            (entities[0].ptype, entities[0].id, entities[0].access_hash),
            ("channel", 7, 1234)
        );
    }
}
