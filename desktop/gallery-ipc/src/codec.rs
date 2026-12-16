//! JSON codec inside length-prefixed frames.

use crate::error::{IpcError, Result};
use crate::frame::{read_frame, write_frame};
use crate::proto::Envelope;
use std::io::{Read, Write};

pub fn send_envelope<W: Write>(w: &mut W, env: &Envelope) -> Result<()> {
    let payload = serde_json::to_vec(env).map_err(|e| IpcError::BadPayload(e.to_string()))?;
    write_frame(w, &payload)
}

pub fn recv_envelope<R: Read>(r: &mut R) -> Result<Envelope> {
    let payload = read_frame(r)?;
    serde_json::from_slice(&payload).map_err(|e| IpcError::BadPayload(e.to_string()))
}
