//! JSON codec inside length-prefixed frames.

use crate::error::{IpcError, Result, MAX_FRAME_BYTES};
use crate::frame::{read_frame, write_frame};
use crate::proto::Envelope;
use std::io::{Read, Write};

/// Serialize `env` and return the framed JSON payload (without writing).
pub fn encode_envelope(env: &Envelope) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(env).map_err(|e| IpcError::BadPayload(e.to_string()))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge);
    }
    Ok(payload)
}

pub fn send_envelope<W: Write>(w: &mut W, env: &Envelope) -> Result<()> {
    let payload = encode_envelope(env)?;
    write_frame(w, &payload)
}

pub fn recv_envelope<R: Read>(r: &mut R) -> Result<Envelope> {
    let payload = read_frame(r)?;
    serde_json::from_slice(&payload).map_err(|e| IpcError::BadPayload(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Response, Envelope};

    #[test]
    fn encode_rejects_oversized_hex_response() {
        let huge = "ab".repeat(MAX_FRAME_BYTES); // 2 * MAX_FRAME_BYTES chars
        let env = Envelope::Response(Response {
            id: 1,
            ok: true,
            error: None,
            identity: None,
            capabilities: None,
            channels: None,
            page: None,
            data_hex: Some(huge),
        });
        assert!(matches!(encode_envelope(&env), Err(IpcError::FrameTooLarge)));
    }
}
