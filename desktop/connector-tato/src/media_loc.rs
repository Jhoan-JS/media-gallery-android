//! Build `upload.getFile` locations and fetch byte ranges in RAM.
//!
//! Does not write plaintext temp files for the gallery — bytes stream back over IPC as hex.
//! Logic mirrors tatotalk-cli `extract_media_location` / `upload.getFile` (CLI keeps `.part`
//! staging for its own `download` command; we intentionally skip that path here).

use tatotalk_cli::schema;
use tatotalk_cli::tl::{TLReader, TLWriter};
use tatotalk_cli::transport::PotatoConnection;
use tatotalk_cli::types;

#[derive(Debug, Clone)]
pub struct MediaLoc {
    pub location: Vec<u8>,
    pub mime: String,
    pub size: u64,
    pub filename: Option<String>,
    pub width: u32,
    pub height: u32,
    pub duration: u32,
    /// Opaque revision for IPC (ids + size) so gallery never merges mismatched ranges.
    pub revision: String,
    pub content_key: Option<String>,
}

pub fn extract_media_location(media: &[u8]) -> Result<MediaLoc, String> {
    if media.len() < 8 {
        return Err("media data is too short".into());
    }
    let ctor = u32::from_le_bytes([media[0], media[1], media[2], media[3]]);

    match ctor {
        types::C_MEDIA_PHOTO => {
            let mut r = TLReader::new(&media[4..]);
            let mflags = r.int().map_err(|e| e.to_string())?;
            if (mflags & 1) == 0 {
                return Err("photo message has no photo payload".into());
            }
            let photo = &media[8..];
            let mut pr = TLReader::new(photo);
            pr.ctor().ok();
            pr.int().ok();
            let photo_id = pr.ulong().unwrap_or(0);
            let photo_ah = pr.ulong().unwrap_or(0);
            pr.uint().ok();
            if pr.ctor().ok() != Some(types::C_VECTOR) {
                return Err("photo.sizes vector missing".into());
            }
            let n_sizes = pr.int().map_err(|e| e.to_string())?;
            let mut best: Option<(i64, i32, i64, u32, u32, u32)> = None;
            for _ in 0..n_sizes {
                let sctor = match pr.ctor() {
                    Ok(c) => c,
                    Err(_) => break,
                };
                if sctor == types::C_PHOTO_SIZE_EMPTY {
                    pr.string().ok();
                    continue;
                }
                if sctor == types::C_PHOTO_CACHED_SIZE {
                    pr.string().ok();
                    let lctor = match pr.ctor() {
                        Ok(c) => c,
                        Err(_) => break,
                    };
                    if lctor == types::C_FILE_LOCATION {
                        pr.int().ok();
                        pr.ulong().ok();
                        pr.int().ok();
                        pr.ulong().ok();
                    } else if lctor == types::C_PHOTO_SIZE_LOCATION {
                        pr.int().ok();
                        pr.int().ok();
                        pr.uint().ok();
                        pr.ulong().ok();
                        pr.ulong().ok();
                    } else {
                        break;
                    }
                    pr.uint().ok();
                    pr.uint().ok();
                    pr.bytes().ok();
                    continue;
                }
                if sctor != types::C_PHOTO_SIZE {
                    break;
                }
                let _size_type = pr.string().unwrap_or_default();
                let lctor = match pr.ctor() {
                    Ok(c) => c,
                    Err(_) => break,
                };
                let (vol_id, local_id, secret) = if lctor == types::C_FILE_LOCATION {
                    let _dc = pr.int().unwrap_or(0);
                    let vol = pr.ulong().unwrap_or(0) as i64;
                    let loc = pr.int().unwrap_or(0);
                    let sec = pr.ulong().unwrap_or(0) as i64;
                    (vol, loc, sec)
                } else if lctor == types::C_PHOTO_SIZE_LOCATION {
                    let _f1 = pr.int().ok();
                    let _f2 = pr.int().ok();
                    pr.uint().ok();
                    let v1 = pr.ulong().unwrap_or(0);
                    let v2 = pr.ulong().unwrap_or(0) as i64;
                    (photo_id as i64, (v1 >> 32) as i32, v2)
                } else {
                    break;
                };
                let w = pr.uint().unwrap_or(0);
                let h = pr.uint().unwrap_or(0);
                let size_bytes = pr.uint().unwrap_or(0);
                let px = w.saturating_mul(h);
                let better = match &best {
                    Some((_, _, _, bw, bh, _)) => px >= bw.saturating_mul(*bh),
                    None => true,
                };
                if better {
                    best = Some((vol_id, local_id, secret, w, h, size_bytes));
                }
            }
            let (vol_id, local_id, secret, width, height, size_bytes) =
                best.ok_or_else(|| "no downloadable photo size".to_string())?;
            let mut w = TLWriter::new();
            w.ctor(0x14637196); // inputFileLocation
            w.long(vol_id);
            w.int(local_id);
            w.long(secret);
            Ok(MediaLoc {
                location: w.build(),
                mime: "image/jpeg".into(),
                size: u64::from(size_bytes),
                filename: Some("photo.jpg".into()),
                width,
                height,
                duration: 0,
                revision: format!("photo:{photo_id}:{size_bytes}"),
                content_key: Some(format!("photo:{photo_id:x}:{photo_ah:x}")),
            })
        }
        types::C_MEDIA_DOCUMENT => {
            let mut r = TLReader::new(&media[4..]);
            let mflags = r.int().map_err(|e| e.to_string())?;
            if (mflags & 1) == 0 {
                return Err("document message has no file".into());
            }
            let inner = &media[8..];
            let mut dr = TLReader::new(inner);
            dr.ctor().ok();
            let doc_id = dr.ulong().unwrap_or(0) as i64;
            let doc_ah = dr.ulong().unwrap_or(0) as i64;
            dr.uint().ok();
            let mime = dr.string().unwrap_or_else(|_| "application/octet-stream".into());
            let doc_size = dr.int().unwrap_or(0).max(0) as u64;
            let filename = types::scan_document_filename(media);
            let (width, height, duration) = document_av_hints(media);
            let mut w = TLWriter::new();
            w.ctor(0x430F0724); // inputDocumentFileLocation
            w.long(doc_id);
            w.long(doc_ah);
            w.int(0);
            Ok(MediaLoc {
                location: w.build(),
                mime,
                size: doc_size,
                filename,
                width,
                height,
                duration,
                revision: format!("doc:{doc_id}:{doc_size}"),
                content_key: Some(format!("doc:{doc_id:x}:{doc_ah:x}")),
            })
        }
        other => Err(format!("unsupported media ctor 0x{other:08X}")),
    }
}

fn document_av_hints(_media: &[u8]) -> (u32, u32, u32) {
    // Attribute walking is not stable across Potato document layouts; leave 0 until
    // a dedicated parser lands. Gallery treats these as untrusted hints anyway.
    (0, 0, 0)
}

/// Fetch `[offset, offset+length)` via `upload.getFile` into RAM (no disk staging).
pub fn fetch_range(
    conn: &mut PotatoConnection,
    location: &[u8],
    offset: u64,
    length: u32,
) -> Result<Vec<u8>, String> {
    if length == 0 {
        return Ok(Vec::new());
    }
    if offset > i32::MAX as u64 {
        return Err("offset exceeds int32 upload.getFile address space".into());
    }
    let mut out = Vec::with_capacity(length as usize);
    let mut cur = offset as u32;
    let end = offset.saturating_add(u64::from(length));
    // Match gallery-ipc rpc_block (128 KiB). Larger MTProto windows are fine on
    // the wire to Telegram, but we assemble only what the IPC range asked for
    // and never forward a multi-MiB blob as one hex frame.
    const CHUNK: u32 = 128 * 1024;

    while (cur as u64) < end {
        let want = ((end - cur as u64) as u32).min(CHUNK).min(length);
        let mut wf = TLWriter::new();
        wf.ctor(
            schema::find_ctor("upload.getFile")
                .ok_or_else(|| "upload.getFile missing from schema".to_string())?,
        );
        wf.buf.extend_from_slice(location);
        wf.int(cur as i32);
        wf.int(want as i32);
        let raw = conn.invoke(&wf.build())?;
        if raw.len() < 4 {
            return Err("upload.getFile empty response".into());
        }
        let c = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        if c == types::C_MEDIA_EMPTY {
            break;
        }
        if c != 0x096A18D5 {
            return Err(format!("upload.getFile unexpected 0x{c:08X}"));
        }
        let mut rr = TLReader::new(&raw[4..]);
        rr.ctor().map_err(|e| e.to_string())?;
        rr.int().ok();
        let bytes = rr.bytes().map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            break;
        }
        let take = bytes.len().min(length as usize - out.len());
        out.extend_from_slice(&bytes[..take]);
        cur = cur.wrapping_add(bytes.len() as u32);
        if (bytes.len() as u32) < want {
            break;
        }
        if out.len() >= length as usize {
            break;
        }
    }
    Ok(out)
}
