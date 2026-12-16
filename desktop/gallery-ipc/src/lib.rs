//! Gallery ↔ connector IPC contract stubs.
//!
//! Transport (Unix domain sockets on Linux, named pipes on Windows) and mutual
//! auth land in a later phase. This crate only defines message shapes so the
//! gallery UI can compile against a stable surface without linking network code.

use gallery_core::CHUNK_BYTES;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Protocol revision for framed RPC (aligned with Android Lite protocol ideas).
pub const PROTOCOL_VERSION: u32 = 1;

/// Length-prefixed frame header size (u32 little-endian payload length).
pub const FRAME_LEN_SIZE: usize = 4;

/// Soft upper bound for a single IPC payload during early development.
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("frame exceeds MAX_FRAME_BYTES ({MAX_FRAME_BYTES})")]
    FrameTooLarge,
    #[error("incomplete frame")]
    Incomplete,
}

/// High-level ops that mirror the Android Tato provider contract.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorOp {
    Identity,
    Capabilities,
    Channels,
    Page,
    Thumb,
    Range,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Capabilities {
    pub protocol: u32,
    pub max_range: u32,
    pub rpc_block: u32,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            protocol: 2,
            max_range: 1_048_576,
            rpc_block: CHUNK_BYTES,
        }
    }
}

/// Placeholder request envelope (serialization only in Phase 0).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub op: ConnectorOp,
    pub account: Option<String>,
}

/// Placeholder response envelope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Response {
    pub ok: bool,
    pub detail: String,
}

/// Encode a payload length prefix (little-endian u32).
pub fn encode_frame_len(len: usize) -> Result<[u8; FRAME_LEN_SIZE], IpcError> {
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge);
    }
    Ok((len as u32).to_le_bytes())
}

/// Decode a payload length prefix.
pub fn decode_frame_len(bytes: &[u8; FRAME_LEN_SIZE]) -> Result<usize, IpcError> {
    let len = u32::from_le_bytes(*bytes) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge);
    }
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_len_roundtrip() {
        let raw = encode_frame_len(128).unwrap();
        assert_eq!(decode_frame_len(&raw).unwrap(), 128);
    }

    #[test]
    fn rejects_oversized_frame() {
        assert!(matches!(
            encode_frame_len(MAX_FRAME_BYTES + 1),
            Err(IpcError::FrameTooLarge)
        ));
    }
}
