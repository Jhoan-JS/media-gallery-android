//! Compatibility for Tato dialog replies whose entity table has extra entries.

use std::collections::{HashMap, HashSet};

use tatotalk_cli::{tl::TLReader, types};
use types::{DialogItem, EntityName};

type Dialogs = (Vec<DialogItem>, Vec<EntityName>);

enum DialogError {
    Boundary(&'static str),
    Invalid(&'static str),
}

enum DialogTables {
    Verified(Dialogs),
    OpaqueMessages(Dialogs),
}

enum MessageVector {
    Known,
    Opaque,
    Invalid,
}

pub fn decode_dialogs(raw: &[u8], account: &str) -> Result<Dialogs, String> {
    let stage = match read_dialog_tables(raw, account) {
        Ok(DialogTables::Verified(dialogs)) => return Ok(dialogs),
        Ok(DialogTables::OpaqueMessages((dialogs, mut routes))) => {
            let (legacy_dialogs, legacy_entities) = types::parse_dialogs_full(raw)
                .map_err(|_| "could not corroborate dialog headers [messages-vector]")?;
            if !same_dialog_headers(&dialogs, &legacy_dialogs) {
                return Err("disagreeing dialog headers [messages-vector]".into());
            }
            // A bounded terminal table and the legacy reader must agree on
            // each individual route. Titles come from the terminal table.
            let legacy_routes = routes_for_dialogs(&dialogs, legacy_entities, account)
                .map_err(|error| format!("{error} [messages-vector]"))?;
            let legacy: HashMap<_, _> = legacy_routes
                .into_iter()
                .map(|e| ((e.ptype, e.id), e.access_hash))
                .collect();
            routes.retain(|route| legacy.get(&(route.ptype, route.id)) == Some(&route.access_hash));
            return Ok((dialogs, routes));
        }
        Err(DialogError::Invalid(error)) => return Err(error.into()),
        Err(DialogError::Boundary(stage)) => stage,
    };
    match types::parse_dialogs_full(raw) {
        Ok((dialogs, entities)) => {
            let routes = routes_for_dialogs(&dialogs, entities, account)
                .map_err(|error| format!("{error} [{stage}]"))?;
            if dialogs.iter().any(|dialog| {
                needs_hash(dialog, account)
                    && !routes.iter().any(|entity| same_peer(dialog, entity))
            }) {
                return Err(format!("could not verify all dialog routes [{stage}]"));
            }
            Ok((dialogs, routes))
        }
        Err(error) if error.starts_with("failed to locate chats vector") => Err(format!(
            "{error}; could not verify the dialog entity tables [{stage}]"
        )),
        Err(error) => Err(error),
    }
}

fn same_dialog_headers(primary: &[DialogItem], alternate: &[DialogItem]) -> bool {
    primary.len() == alternate.len()
        && primary.iter().zip(alternate).all(|(a, b)| {
            (a.ptype, a.peer_id, a.top_message) == (b.ptype, b.peer_id, b.top_message)
        })
}

fn read_dialog_tables(raw: &[u8], account: &str) -> Result<DialogTables, DialogError> {
    const HEADER: DialogError = DialogError::Boundary("dialog-envelope");
    let mut r = TLReader::new(raw);
    match r.ctor().map_err(|_| HEADER)? {
        types::C_MESSAGES_DIALOGS => {}
        types::C_MESSAGES_DIALOGS_SLICE => {
            r.uint().map_err(|_| HEADER)?;
        }
        _ => return Err(HEADER),
    }
    if r.ctor().map_err(|_| HEADER)? != types::C_VECTOR || raw.len() % 4 != 0 {
        return Err(HEADER);
    }
    let count = r.uint().map_err(|_| HEADER)? as usize;
    let (dialogs, end_of_headers, early_vector) =
        read_dialog_headers(raw, r.pos, count).ok_or(DialogError::Boundary("dialog-headers"))?;

    // A Message subtype does not affect the trailing entity tables. Check for
    // a plausible message vector boundary and keep message bodies opaque.
    let tail = &raw[end_of_headers..];
    let users = tail_vectors(tail, is_user)?;
    if users.is_empty() {
        return Err(DialogError::Boundary("users-vector"));
    }
    let mut candidates = Vec::new();
    let mut opaque_pairs = 0;
    let mut opaque_routes = Vec::new();
    let mut failure = DialogError::Boundary("chats-vector");
    for users in users {
        let chat_region = &tail[..users.start];
        for chats in tail_vectors(chat_region, is_chat)? {
            let tables = [
                (&chat_region[chats.start..], &chats),
                (&tail[users.start..], &users),
            ];
            let prefix = &chat_region[..chats.start];
            let messages = message_vector(prefix);
            if !matches!(messages, MessageVector::Known) {
                if matches!(failure, DialogError::Boundary(_)) {
                    failure = DialogError::Boundary("messages-vector");
                }
                if matches!(messages, MessageVector::Opaque) {
                    opaque_pairs += 1;
                    if opaque_pairs == 1 {
                        opaque_routes =
                            resolve_dialogs(&dialogs, account, tables).unwrap_or_default();
                    }
                }
                continue;
            }
            match resolve_dialogs(&dialogs, account, tables) {
                Ok(entities) => candidates.push(entities),
                Err(error) => failure = DialogError::Invalid(error),
            }
        }
    }
    if candidates.is_empty() && matches!(failure, DialogError::Boundary("messages-vector")) {
        if early_vector {
            return Err(DialogError::Invalid(
                "ambiguous dialog headers [messages-vector]",
            ));
        }
        if opaque_pairs == 0 {
            return Err(DialogError::Invalid(
                "could not validate the messages vector [messages-vector]",
            ));
        }
        if opaque_pairs > 1 {
            // Competing table candidates can't supply hashes.
            // Basic chats and verified self can still use their declared IDs.
            opaque_routes.clear();
        }
        return Ok(DialogTables::OpaqueMessages((dialogs, opaque_routes)));
    }
    let best = candidates
        .iter()
        .enumerate()
        .max_by_key(|(_, routes)| routes.len())
        .map(|(index, _)| index)
        .ok_or(failure)?;
    let routes = candidates.swap_remove(best);
    if candidates
        .iter()
        .any(|other| !contains_routes(&routes, other))
    {
        return Err(DialogError::Invalid("ambiguous dialog entity tables"));
    }
    Ok(DialogTables::Verified((dialogs, routes)))
}

fn contains_routes(full: &[EntityName], subset: &[EntityName]) -> bool {
    // Both candidates list routes in dialog order. Only prefer a superset that
    // agrees on every route in the smaller candidate; never combine tables.
    let mut routes = full.iter();
    subset.iter().all(|entity| {
        routes.by_ref().any(|route| {
            (route.ptype, route.id, route.access_hash, &route.name)
                == (entity.ptype, entity.id, entity.access_hash, &entity.name)
        })
    })
}

fn same_peer(dialog: &DialogItem, entity: &EntityName) -> bool {
    (dialog.ptype, dialog.peer_id) == (entity.ptype, entity.id)
}

fn needs_hash(dialog: &DialogItem, account: &str) -> bool {
    dialog.ptype == "channel"
        || (dialog.ptype == "user"
            && account
                .strip_prefix("tato:user_")
                .and_then(|id| id.parse().ok())
                != Some(dialog.peer_id))
}

fn message_vector(raw: &[u8]) -> MessageVector {
    // A vector-shaped object inside an opaque message body must never upgrade
    // an unknown outer message vector to the known-message path.
    let Some(start) = (0..raw.len())
        .step_by(4)
        .find(|&offset| word(raw, offset) == Some(types::C_VECTOR))
    else {
        return MessageVector::Invalid;
    };
    let vector = &raw[start..];
    let Some(count) = word(vector, 4) else {
        return MessageVector::Invalid;
    };
    if count == 0 {
        return if vector.len() == 8 {
            MessageVector::Known
        } else {
            MessageVector::Invalid
        };
    }
    if count as usize > (vector.len() - 8) / 4 {
        return MessageVector::Invalid;
    }
    if word(vector, 8).is_some_and(is_message) {
        MessageVector::Known
    } else if opaque_vector_at(vector) {
        MessageVector::Opaque
    } else {
        MessageVector::Invalid
    }
}

fn opaque_vector_at(raw: &[u8]) -> bool {
    let (Some(count), Some(first)) = (word(raw, 4), word(raw, 8)) else {
        return false;
    };
    count > 0
        && count as usize <= (raw.len() - 8) / 4
        && first != 0
        && first != types::C_VECTOR
        && !matches!(first, types::C_DIALOG | types::C_DIALOG_V2)
        && !is_chat(first)
        && !is_user(first)
}

fn resolve_dialogs(
    dialogs: &[DialogItem],
    account: &str,
    tables: [(&[u8], &EntityVector); 2],
) -> Result<Vec<EntityName>, &'static str> {
    let mut entities = Vec::new();
    for (body, table) in tables {
        let mut end = body.len();
        for &start in &table.offsets {
            let record = &body[start..end];
            end = start;
            entities.push(read_entity(record).ok_or("invalid entry in the dialog entity tables")?);
        }
    }

    routes_for_dialogs(dialogs, entities, account)
}

fn routes_for_dialogs(
    dialogs: &[DialogItem],
    entities: Vec<EntityName>,
    account: &str,
) -> Result<Vec<EntityName>, &'static str> {
    let mut by_peer = HashMap::new();
    for entity in entities {
        if by_peer.insert((entity.ptype, entity.id), entity).is_some() {
            return Err("duplicate peer in the dialog entity tables");
        }
    }
    let mut relevant = Vec::with_capacity(dialogs.len());
    let mut peers = HashSet::new();
    for dialog in dialogs {
        if dialog.peer_id == 0
            || !matches!(dialog.ptype, "chat" | "channel" | "user")
            || !peers.insert((dialog.ptype, dialog.peer_id))
        {
            return Err("invalid or duplicate dialog peer");
        }
        if let Some(entity) = by_peer.remove(&(dialog.ptype, dialog.peer_id)) {
            if entity.access_hash != 0 || !needs_hash(dialog, account) {
                relevant.push(entity);
            }
        }
    }
    Ok(relevant)
}

fn read_dialog_headers(
    raw: &[u8],
    start: usize,
    count: usize,
) -> Option<(Vec<DialogItem>, usize, bool)> {
    let mut items = Vec::new();
    let mut peers = HashSet::new();
    let mut pos = start;
    let mut early_vector = false;
    while items.len() < count {
        let ctor = word(raw, pos)?;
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
            if peer_id == 0 || !peers.insert((ptype, peer_id)) {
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
        if pos == start {
            return None;
        }
        // If the declared dialog count hasn't been satisfied at an identifiable
        // messages vector, never scan into its message bodies for more dialogs.
        if ctor == types::C_VECTOR {
            let size = word(raw, pos + 4)?;
            let first = word(raw, pos + 8)?;
            if (size == 0 && first == types::C_VECTOR) || (size != 0 && is_message(first)) {
                return None;
            }
            early_vector |= opaque_vector_at(&raw[pos..]);
        }
        pos += 4;
    }
    Some((items, pos, early_vector))
}

fn is_message(ctor: u32) -> bool {
    // The pinned schema lists these separately from the legacy C_MESSAGE_V2.
    // A dialog's latest message can be a service event or a Tato message tip.
    const MESSAGE_SERVICE: u32 = 0x9E19A1F6;
    const MESSAGE_TIP: u32 = 0x1BF84D13;
    matches!(
        ctor,
        types::C_MESSAGE
            | types::C_MESSAGE_V2
            | types::C_MESSAGE_EMPTY
            | MESSAGE_SERVICE
            | MESSAGE_TIP
    )
}

struct EntityVector {
    start: usize,
    offsets: Vec<usize>,
}

/// Match suffix vectors to their own declared counts. A nested marker can
/// produce multiple candidates; only verified, agreeing routes are accepted.
fn tail_vectors(raw: &[u8], is_record: fn(u32) -> bool) -> Result<Vec<EntityVector>, DialogError> {
    const MAX_CANDIDATES: usize = 8;
    let mut offsets = Vec::new();
    let mut found = Vec::new();
    for offset in (0..raw.len()).step_by(4).rev() {
        let Some(ctor) = word(raw, offset) else {
            break;
        };
        if is_record(ctor) {
            offsets.push(offset);
        } else if ctor == types::C_VECTOR && word(raw, offset + 4) == Some(offsets.len() as u32) {
            let first = offsets.last().copied().unwrap_or(raw.len());
            if first == offset + 8 {
                if found.len() == MAX_CANDIDATES {
                    return Err(DialogError::Invalid("ambiguous dialog entity tables"));
                }
                found.push(EntityVector {
                    start: offset,
                    offsets: offsets.iter().map(|start| start - offset).collect(),
                });
            }
        }
    }
    Ok(found)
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
    fn service_message_does_not_hide_the_trailing_dialog_tables() {
        let peers: Vec<_> = (1..=10).map(|id| (types::C_PEER_CHANNEL, id)).collect();
        let mut w = envelope(types::C_MESSAGES_DIALOGS, &peers);
        let service = tatotalk_cli::schema::find_ctor("messageService").unwrap();
        assert_eq!(service, 0x9E19A1F6);
        w.ctor(types::C_VECTOR).int(1).ctor(service).int(0);
        w.ctor(types::C_VECTOR).int(11);
        for id in 1..=11 {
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
        assert_eq!(entities.last().unwrap().access_hash, 1010);

        let issue = decode_dialogs(&raw[..raw.len() - 8], "tato:user_99").unwrap_err();
        assert!(issue.ends_with("[users-vector]"));
    }

    #[test]
    fn message_tip_can_precede_partial_dialog_tables() {
        let tip = tatotalk_cli::schema::find_ctor("messageTip").unwrap();
        assert_eq!(tip, 0x1BF84D13);
        let raw = reply_with_unlisted_user(tip);

        // The dependency finds the chat table, but the user metadata is absent.
        // Partial sync must come from the validated tables, not the legacy scan.
        assert!(types::parse_dialogs_full(&raw).is_ok());
        let (dialogs, routes) = decode_dialogs(&raw, "tato:user_99").unwrap();
        assert_eq!(dialogs.len(), 2);
        assert_eq!(routes.len(), 1);
        assert_eq!(
            (routes[0].ptype, routes[0].id, routes[0].access_hash),
            ("channel", 7, 1234)
        );
    }

    #[test]
    fn opaque_message_keeps_a_corroborated_partial_route() {
        let raw = reply_with_unlisted_user(0xABCD1234);
        let (dialogs, routes) = decode_dialogs(&raw, "tato:user_99").unwrap();
        assert_eq!(dialogs.len(), 2);
        assert_eq!(routes.len(), 1);
        assert_eq!(
            (routes[0].ptype, routes[0].id, routes[0].access_hash),
            ("channel", 7, 1234)
        );
    }

    #[test]
    fn a_false_chat_table_inside_an_opaque_message_cannot_supply_a_route() {
        let mut w = envelope(
            types::C_MESSAGES_DIALOGS,
            &[
                (types::C_PEER_CHANNEL, 7),
                (types::C_PEER_CHAT, 7),
                (types::C_PEER_USER, 99),
            ],
        );
        w.ctor(types::C_VECTOR).int(1).ctor(0xABCD1234).int(42);
        w.ctor(types::C_VECTOR).int(1);
        chat(&mut w, types::C_CHANNEL, 7, 9999, "Message contents");
        w.ctor(types::C_VECTOR).int(1);
        chat(&mut w, types::C_CHANNEL, 7, 1234, "Synthetic channel");
        w.ctor(types::C_VECTOR).int(0);
        let raw = w.build();
        let (_, legacy) = types::parse_dialogs_full(&raw).unwrap();
        assert!(legacy.iter().any(|entry| entry.access_hash == 9999));
        let (dialogs, routes) = decode_dialogs(&raw, "tato:user_99").unwrap();
        assert_eq!(dialogs.len(), 3);
        assert!(routes.is_empty());
    }

    #[test]
    fn competing_terminal_tables_do_not_supply_hashes_even_if_legacy_agrees() {
        let mut w = envelope(
            types::C_MESSAGES_DIALOGS,
            &[
                (types::C_PEER_CHANNEL, 7),
                (types::C_PEER_CHANNEL, 8),
                (types::C_PEER_USER, 99),
            ],
        );
        w.ctor(types::C_VECTOR).int(1).ctor(0xABCD1234).int(42);
        // A known-looking vector within the opaque payload is not the outer vector.
        w.ctor(types::C_VECTOR)
            .int(1)
            .ctor(types::C_MESSAGE_V2)
            .int(42);
        w.ctor(types::C_VECTOR).int(2);
        chat(&mut w, types::C_CHANNEL, 7, 9999, "Message contents");
        w.ctor(types::C_VECTOR).int(1);
        chat(&mut w, types::C_CHANNEL, 8, 1234, "Synthetic channel");
        w.ctor(types::C_VECTOR).int(0);
        let raw = w.build();
        let (_, legacy) = types::parse_dialogs_full(&raw).unwrap();
        assert!(legacy.iter().any(|entry| entry.access_hash == 9999));
        let (dialogs, routes) = decode_dialogs(&raw, "tato:user_99").unwrap();
        assert_eq!(dialogs.len(), 3);
        assert!(routes.is_empty());
    }

    #[test]
    fn an_impossible_message_count_or_truncated_tables_do_not_supply_hashes() {
        let mut raw = reply_with_unlisted_user(0xABCD1234);
        let messages_count = 4 + 8 + 2 * 36 + 4;
        raw[messages_count..messages_count + 4].copy_from_slice(&1000_u32.to_le_bytes());
        assert_eq!(
            decode_dialogs(&raw, "tato:user_99").unwrap_err(),
            "could not validate the messages vector [messages-vector]"
        );
        assert!(decode_dialogs(&raw[..raw.len() - 8], "tato:user_99").is_err());
    }

    #[test]
    fn an_inflated_dialog_count_cannot_promote_an_embedded_dialog_header() {
        let mut w = envelope(types::C_MESSAGES_DIALOGS, &[(types::C_PEER_CHANNEL, 7)]);
        w.ctor(types::C_VECTOR).int(1).ctor(0xABCD1234).int(42);
        w.ctor(types::C_DIALOG_V2)
            .int(0)
            .ctor(types::C_PEER_CHAT)
            .uint(7);
        w.int(42).int(0).int(0).int(0).int(0);
        w.ctor(types::C_VECTOR).int(1).ctor(0xABCD1234).int(42);
        w.ctor(types::C_VECTOR).int(1);
        chat(&mut w, types::C_CHANNEL, 7, 1234, "Synthetic channel");
        w.ctor(types::C_VECTOR).int(0);
        let mut raw = w.build();
        raw[8..12].copy_from_slice(&2_u32.to_le_bytes());
        assert_eq!(types::parse_dialogs_full(&raw).unwrap().0.len(), 2);
        assert_eq!(
            decode_dialogs(&raw, "tato:user_99").unwrap_err(),
            "ambiguous dialog headers [messages-vector]"
        );
    }

    fn reply_with_unlisted_user(first_message: u32) -> Vec<u8> {
        let mut w = envelope(
            types::C_MESSAGES_DIALOGS,
            &[(types::C_PEER_CHANNEL, 7), (types::C_PEER_USER, 8)],
        );
        w.ctor(types::C_VECTOR)
            .int(1)
            .ctor(first_message)
            .int(42)
            .int(0);
        w.ctor(types::C_VECTOR).int(1);
        chat(&mut w, types::C_CHANNEL, 7, 1234, "Synthetic channel");
        w.ctor(types::C_VECTOR).int(0);
        w.build()
    }

    #[test]
    fn nested_entity_vector_is_rejected_as_a_candidate_when_it_lacks_a_dialog_route() {
        let mut w = envelope(
            types::C_MESSAGES_DIALOGS,
            &[
                (types::C_PEER_CHANNEL, 7),
                (types::C_PEER_USER, 8),
                (types::C_PEER_USER, 9),
            ],
        );
        w.ctor(types::C_VECTOR).int(0);
        w.ctor(types::C_VECTOR).int(2);
        chat(&mut w, types::C_CHANNEL, 7, 1234, "Synthetic channel");
        chat(&mut w, types::C_CHANNEL, 99, 4321, "Extra channel");
        w.ctor(types::C_VECTOR).int(2);
        w.ctor(types::C_USER).int(1).uint(8).ulong(5678);
        // A vector-shaped sequence in the opaque tail of the first user.
        w.ctor(types::C_VECTOR).int(1);
        w.ctor(types::C_USER).int(1).uint(9).ulong(8765);
        let (_, entities) = decode_dialogs(&w.build(), "tato:user_99").unwrap();
        let keys: Vec<_> = entities
            .iter()
            .map(|e| (e.ptype, e.id, e.access_hash))
            .collect();
        assert_eq!(
            keys,
            [("channel", 7, 1234), ("user", 8, 5678), ("user", 9, 8765)]
        );
    }

    #[test]
    fn legacy_parser_success_cannot_hide_an_unroutable_dialog() {
        let mut w = envelope(types::C_MESSAGES_DIALOGS, &[(types::C_PEER_CHANNEL, 7)]);
        w.ctor(types::C_VECTOR).int(0);
        w.ctor(types::C_VECTOR).int(1);
        chat(&mut w, types::C_CHANNEL, 8, 1234, "Unrelated channel");
        // No terminal users vector, so only the pinned parser finds a table.
        let raw = w.build();
        assert!(types::parse_dialogs_full(&raw).is_ok());
        assert_eq!(
            decode_dialogs(&raw, "tato:user_99").unwrap_err(),
            "could not verify all dialog routes [users-vector]"
        );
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
        let (other_dialogs, other_entities) = decode_dialogs(&raw, "tato:user_100").unwrap();
        assert_eq!(other_dialogs.len(), items.len());
        assert!(!other_entities
            .iter()
            .any(|e| e.ptype == "user" && e.id == 99));
        assert!(decode_dialogs(&raw[..raw.len() - 8], "tato:user_99").is_err());
    }

    #[test]
    fn keeps_missing_dialogs_without_inventing_routes() {
        let mut w = envelope(
            types::C_MESSAGES_DIALOGS,
            &[
                (types::C_PEER_CHANNEL, 7),
                (types::C_PEER_CHANNEL, 8),
                (types::C_PEER_CHANNEL, 9),
                (types::C_PEER_CHAT, 7),
                (types::C_PEER_USER, 99),
                (types::C_PEER_USER, 6),
            ],
        );
        w.ctor(types::C_VECTOR).int(0);
        w.ctor(types::C_VECTOR).int(2);
        chat(&mut w, types::C_CHANNEL, 7, 42, "Routable channel");
        chat(&mut w, types::C_CHANNEL, 8, 0, "Unroutable channel");
        w.ctor(types::C_VECTOR).int(0);
        let (items, entities) = decode_dialogs(&w.build(), "tato:user_99").unwrap();
        assert_eq!(items.len(), 6);
        assert_eq!(entities.len(), 1);
        assert_eq!(
            (entities[0].ptype, entities[0].id, entities[0].access_hash),
            ("channel", 7, 42)
        );
    }

    #[test]
    fn rejects_duplicate_channel_routes() {
        let mut w = envelope(types::C_MESSAGES_DIALOGS, &[(types::C_PEER_CHANNEL, 7)]);
        w.ctor(types::C_VECTOR).int(0);
        w.ctor(types::C_VECTOR).int(2);
        chat(&mut w, types::C_CHANNEL, 7, 11, "Synthetic channel");
        chat(&mut w, types::C_CHANNEL, 7, 42, "Duplicate channel");
        w.ctor(types::C_VECTOR).int(0);
        assert!(decode_dialogs(&w.build(), "tato:user_99").is_err());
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
