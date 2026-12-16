//! Length-prefixed frames: `[u32 LE length][payload]`.

use crate::error::{IpcError, Result, MAX_FRAME_BYTES};
use std::io::{Read, Write};

/// Length-prefixed frame header size (u32 little-endian payload length).
pub const FRAME_LEN_SIZE: usize = 4;

/// Encode a payload length prefix (little-endian u32).
pub fn encode_frame_len(len: usize) -> Result<[u8; FRAME_LEN_SIZE]> {
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge);
    }
    Ok((len as u32).to_le_bytes())
}

/// Decode a payload length prefix.
pub fn decode_frame_len(bytes: &[u8; FRAME_LEN_SIZE]) -> Result<usize> {
    let len = u32::from_le_bytes(*bytes) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge);
    }
    Ok(len)
}

/// Write one framed payload to `w`.
pub fn write_frame<W: Write>(w: &mut W, payload: &[u8]) -> Result<()> {
    let header = encode_frame_len(payload.len())?;
    w.write_all(&header)?;
    w.write_all(payload)?;
    w.flush()?;
    Ok(())
}

fn map_read_err(e: std::io::Error) -> IpcError {
    match e.kind() {
        // Peer closed: Unix usually UnexpectedEof; Windows named pipes BrokenPipe.
        std::io::ErrorKind::UnexpectedEof
        | std::io::ErrorKind::BrokenPipe
        | std::io::ErrorKind::ConnectionReset => IpcError::Incomplete,
        _ => IpcError::Io(e),
    }
}

/// Read one framed payload from `r`.
pub fn read_frame<R: Read>(r: &mut R) -> Result<Vec<u8>> {
    let mut header = [0u8; FRAME_LEN_SIZE];
    r.read_exact(&mut header).map_err(map_read_err)?;
    let len = decode_frame_len(&header)?;
    let mut buf = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut buf).map_err(map_read_err)?;
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frame_len_roundtrip() {
        let raw = encode_frame_len(128).unwrap();
        assert_eq!(decode_frame_len(&raw).unwrap(), 128);
    }

    #[test]
    fn rejects_oversized_frame_encode() {
        assert!(matches!(
            encode_frame_len(MAX_FRAME_BYTES + 1),
            Err(IpcError::FrameTooLarge)
        ));
    }

    #[test]
    fn rejects_oversized_frame_decode() {
        let too_big = ((MAX_FRAME_BYTES as u32) + 1).to_le_bytes();
        assert!(matches!(
            decode_frame_len(&too_big),
            Err(IpcError::FrameTooLarge)
        ));
    }

    #[test]
    fn write_read_roundtrip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"hello-ipc").unwrap();
        let mut cur = Cursor::new(buf);
        let payload = read_frame(&mut cur).unwrap();
        assert_eq!(payload, b"hello-ipc");
    }

    #[test]
    fn empty_payload_roundtrip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"").unwrap();
        let mut cur = Cursor::new(buf);
        assert!(read_frame(&mut cur).unwrap().is_empty());
    }

    #[test]
    fn incomplete_header_errors() {
        let mut cur = Cursor::new(vec![1, 2]);
        assert!(matches!(read_frame(&mut cur), Err(IpcError::Incomplete)));
    }
}
