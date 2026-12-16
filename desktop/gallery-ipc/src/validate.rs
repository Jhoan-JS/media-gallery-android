//! Treat every connector field as untrusted: lengths, offsets, revisions, sizes.

use crate::error::{IpcError, Result, MAX_FRAME_BYTES};
use crate::proto::{Capabilities, ChannelInfo, MediaRow, PageResult, Response};
use gallery_core::CHUNK_BYTES;

/// Reject oversized declared frame lengths before allocating.
pub fn validate_frame_len(len: usize) -> Result<()> {
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge);
    }
    Ok(())
}

/// Protocol-2 style range: offset aligned to `rpc_block`, length ≤ `max_range`.
pub fn validate_range(offset: u64, length: u32, caps: &Capabilities) -> Result<()> {
    if caps.rpc_block == 0 {
        return Err(IpcError::Untrusted("rpc_block must be non-zero".into()));
    }
    if offset % u64::from(caps.rpc_block) != 0 {
        return Err(IpcError::Untrusted(format!(
            "offset {offset} not aligned to rpc_block {}",
            caps.rpc_block
        )));
    }
    if length == 0 {
        return Err(IpcError::Untrusted("range length must be > 0".into()));
    }
    if length > caps.max_range {
        return Err(IpcError::Untrusted(format!(
            "range length {length} exceeds max_range {}",
            caps.max_range
        )));
    }
    // Prefer Android CHUNK as the alignment baseline when caps claim protocol ≥ 2.
    if caps.protocol >= 2 && caps.rpc_block != CHUNK_BYTES {
        return Err(IpcError::Untrusted(format!(
            "protocol {} rpc_block must be {CHUNK_BYTES}, got {}",
            caps.protocol, caps.rpc_block
        )));
    }
    Ok(())
}

pub fn validate_revision(revision: &str) -> Result<()> {
    if revision.is_empty() {
        return Err(IpcError::Untrusted("revision must be non-empty".into()));
    }
    if revision.len() > 256 {
        return Err(IpcError::Untrusted("revision too long".into()));
    }
    Ok(())
}

pub fn validate_channel_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 256 {
        return Err(IpcError::Untrusted("invalid channel id".into()));
    }
    Ok(())
}

pub fn validate_account(account: &str) -> Result<()> {
    if account.is_empty() || account.len() > 256 {
        return Err(IpcError::Untrusted("invalid account id".into()));
    }
    Ok(())
}

fn validate_media_row(row: &MediaRow) -> Result<()> {
    validate_channel_id(&row.channel)?;
    if row.id.is_empty() || row.id.len() > 256 {
        return Err(IpcError::Untrusted("invalid media id".into()));
    }
    validate_revision(&row.revision)?;
    if row.mime.is_empty() || row.mime.len() > 128 {
        return Err(IpcError::Untrusted("invalid mime".into()));
    }
    if row.name.len() > 1024 {
        return Err(IpcError::Untrusted("name too long".into()));
    }
    // size is u64; reject absurd values that would break later allocation plans.
    const MAX_MEDIA_SIZE: u64 = 64 * 1024 * 1024 * 1024; // 64 GiB soft cap
    if row.size > MAX_MEDIA_SIZE {
        return Err(IpcError::Untrusted("media size too large".into()));
    }
    Ok(())
}

fn validate_channel_info(ch: &ChannelInfo) -> Result<()> {
    validate_channel_id(&ch.id)?;
    if ch.title.len() > 1024 {
        return Err(IpcError::Untrusted("channel title too long".into()));
    }
    if let Some(pk) = &ch.peer_key {
        if pk.len() > 256 {
            return Err(IpcError::Untrusted("peer_key too long".into()));
        }
    }
    Ok(())
}

/// Validate a successful RPC response body from an untrusted connector.
pub fn validate_response(resp: &Response, caps: &Capabilities) -> Result<()> {
    if !resp.ok {
        return Ok(());
    }
    if let Some(id) = &resp.identity {
        validate_account(&id.account)?;
    }
    if let Some(c) = &resp.capabilities {
        if c.protocol == 0 {
            return Err(IpcError::Untrusted("capabilities.protocol must be ≥ 1".into()));
        }
        if c.max_range == 0 || c.max_range > 16 * 1024 * 1024 {
            return Err(IpcError::Untrusted("capabilities.max_range out of bounds".into()));
        }
        if c.rpc_block == 0 {
            return Err(IpcError::Untrusted("capabilities.rpc_block must be non-zero".into()));
        }
        // Cross-check against negotiated session caps when present.
        if c.max_range > caps.max_range {
            return Err(IpcError::Untrusted(
                "response capabilities.max_range exceeds session".into(),
            ));
        }
    }
    if let Some(channels) = &resp.channels {
        if channels.len() > 10_000 {
            return Err(IpcError::Untrusted("too many channels".into()));
        }
        for ch in channels {
            validate_channel_info(ch)?;
        }
    }
    if let Some(page) = &resp.page {
        validate_page(page)?;
    }
    if let Some(hex_data) = &resp.data_hex {
        // Hex is already the wire form; it must fit inside one framed payload.
        if hex_data.len() > MAX_FRAME_BYTES {
            return Err(IpcError::Untrusted("data_hex too large".into()));
        }
        if hex_data.len() % 2 != 0 {
            return Err(IpcError::Untrusted("data_hex not even length".into()));
        }
        if !hex_data.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(IpcError::Untrusted("data_hex not hexadecimal".into()));
        }
        let nbytes = hex_data.len() / 2;
        if nbytes > caps.max_range as usize {
            return Err(IpcError::Untrusted(
                "returned byte length exceeds max_range".into(),
            ));
        }
        if nbytes > crate::error::max_ipc_binary_bytes() {
            return Err(IpcError::Untrusted(
                "returned byte length exceeds IPC hex frame budget".into(),
            ));
        }
    }
    Ok(())
}

fn validate_page(page: &PageResult) -> Result<()> {
    if page.items.len() > 500 {
        return Err(IpcError::Untrusted("page too large".into()));
    }
    for row in &page.items {
        validate_media_row(row)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_range_ok() {
        let caps = Capabilities::default();
        validate_range(0, 131_072, &caps).unwrap();
        validate_range(131_072, 131_072, &caps).unwrap();
    }

    #[test]
    fn default_max_range_is_one_rpc_block() {
        let caps = Capabilities::default();
        assert_eq!(caps.max_range, CHUNK_BYTES);
        assert_eq!(caps.rpc_block, CHUNK_BYTES);
        assert!(caps.max_range as usize <= crate::error::max_ipc_binary_bytes());
    }

    #[test]
    fn misaligned_offset_rejected() {
        let caps = Capabilities::default();
        assert!(matches!(
            validate_range(1, 131_072, &caps),
            Err(IpcError::Untrusted(_))
        ));
    }

    #[test]
    fn oversized_range_rejected() {
        let caps = Capabilities::default();
        assert!(matches!(
            validate_range(0, caps.max_range + 1, &caps),
            Err(IpcError::Untrusted(_))
        ));
    }

    #[test]
    fn empty_revision_rejected() {
        assert!(matches!(
            validate_revision(""),
            Err(IpcError::Untrusted(_))
        ));
    }
}
