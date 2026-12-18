//! Build `upload.getFile` locations and fetch byte ranges in RAM.
//!
//! Does not write plaintext temp files for the gallery — bytes stream back over IPC as hex.
//! Logic mirrors tatotalk-cli `extract_media_location` / `upload.getFile` (CLI keeps `.part`
//! staging for its own `download` command; we intentionally skip that path here).

use tatotalk_cli::schema;
use tatotalk_cli::tl::{TLReader, TLWriter};
use tatotalk_cli::transport::PotatoConnection;
use tatotalk_cli::types;

#[derive(Debug)]
pub struct MediaLoc {
    pub file: MediaFile,
    pub mime: String,
    pub filename: Option<String>,
    pub width: u32,
    pub height: u32,
    pub duration: u32,
    /// Opaque revision for IPC (ids + size) so gallery never merges mismatched ranges.
    pub revision: String,
    pub content_key: Option<String>,
}

/// The bounded subset of a catalogue row needed for thumb and range requests.
#[derive(Debug, Clone)]
pub struct MediaFile {
    pub location: Vec<u8>,
    pub preview: Option<Preview>,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub enum Preview {
    Embedded {
        bytes: std::sync::Arc<[u8]>,
        fallback: Option<RemotePreview>,
    },
    Remote(RemotePreview),
}

#[derive(Debug, Clone)]
pub struct RemotePreview {
    pub location: Vec<u8>,
    pub size: u32,
}

impl Preview {
    pub fn prefer_embedded(self) -> Self {
        match self {
            Self::Embedded {
                bytes,
                fallback: Some(fallback),
            } if gallery_core::decode_thumbnail(&bytes).is_err() => Self::Remote(fallback),
            preview => preview,
        }
    }
}

const MAX_PREVIEW: u32 = gallery_core::CHUNK_BYTES;
const PREFERRED_PHOTO_PREVIEW_EDGE: u32 = 640;
const MAX_PHOTO_PREVIEW_EDGE: u32 = 1280;

fn photo_preview_priority(width: u32, height: u32, size: usize) -> Option<(bool, u32, u32)> {
    let edge = width.max(height);
    if width == 0
        || height == 0
        || edge > MAX_PHOTO_PREVIEW_EDGE
        || size == 0
        || size > MAX_PREVIEW as usize
    {
        return None;
    }
    let pixels = width * height;
    // Keep the existing preference for the largest regular preview. Beyond
    // 640px, use the smallest representation that fits the same byte budget.
    Some(if edge <= PREFERRED_PHOTO_PREVIEW_EDGE {
        (true, pixels, 0)
    } else {
        (false, u32::MAX - pixels, MAX_PREVIEW - size as u32)
    })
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
            let mut embedded_thumb = None;
            let mut remote_thumb = None;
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
                    let width = pr.uint().map_err(|error| error.to_string())?;
                    let height = pr.uint().map_err(|error| error.to_string())?;
                    let bytes = pr.bytes().map_err(|error| error.to_string())?;
                    if let Some(priority) = photo_preview_priority(width, height, bytes.len()) {
                        if embedded_thumb
                            .as_ref()
                            .is_none_or(|(current, _)| priority > *current)
                            && is_preview_image(&bytes)
                        {
                            embedded_thumb = Some((priority, bytes.into()));
                        }
                    }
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
                if let Some(priority) = photo_preview_priority(w, h, size_bytes as usize) {
                    if remote_thumb
                        .as_ref()
                        .is_none_or(|(current, _)| priority > *current)
                    {
                        remote_thumb = Some((
                            priority,
                            RemotePreview {
                                location: photo_location(vol_id, local_id, secret),
                                size: size_bytes,
                            },
                        ));
                    }
                }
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
            Ok(MediaLoc {
                file: MediaFile {
                    location: photo_location(vol_id, local_id, secret),
                    preview: match (embedded_thumb, remote_thumb) {
                        (Some(((false, ..), _)), Some(((true, ..), remote))) => {
                            Some(Preview::Remote(remote))
                        }
                        (Some((_, bytes)), remote) => Some(Preview::Embedded {
                            bytes,
                            fallback: remote.map(|(_, preview)| preview),
                        }),
                        (None, remote) => remote.map(|(_, preview)| Preview::Remote(preview)),
                    },
                    size: u64::from(size_bytes),
                },
                mime: "image/jpeg".into(),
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
            let document_ctor = dr.ctor().map_err(|error| error.to_string())?;
            let doc_id = dr.long().map_err(|error| error.to_string())?;
            let doc_ah = dr.long().map_err(|error| error.to_string())?;
            dr.uint().map_err(|error| error.to_string())?;
            let mime = dr
                .string()
                .map_err(|error| error.to_string())?
                .trim()
                .to_ascii_lowercase();
            let doc_size = dr.int().map_err(|error| error.to_string())?;
            if doc_size <= 0 {
                return Err("Tato media length is outside the supported range".into());
            }
            let doc_size = doc_size as u64;
            let preview = if document_ctor == 0x87232BC7 {
                document_preview(&mut dr)
            } else {
                None
            };
            let filename = types::scan_document_filename(media);
            let mime = gallery_mime(&mime, filename.as_deref())
                .ok_or_else(|| "unsupported Tato media type".to_owned())?;
            let mut w = TLWriter::new();
            w.ctor(0x430F0724); // inputDocumentFileLocation
            w.long(doc_id);
            w.long(doc_ah);
            w.int(0);
            Ok(MediaLoc {
                file: MediaFile {
                    location: w.build(),
                    preview,
                    size: doc_size,
                },
                mime,
                filename,
                // Document attribute layout varies with the Tato schema revision.
                width: 0,
                height: 0,
                duration: 0,
                revision: format!("doc:{doc_id}:{doc_size}"),
                content_key: Some(format!("doc:{doc_id:x}:{doc_ah:x}")),
            })
        }
        other => Err(format!("unsupported media ctor 0x{other:08X}")),
    }
}

/// The known legacy document layout has one PhotoSize immediately after size.
fn document_preview(reader: &mut TLReader<'_>) -> Option<Preview> {
    let kind = reader.ctor().ok()?;
    if !matches!(kind, types::C_PHOTO_SIZE | types::C_PHOTO_CACHED_SIZE) {
        return None;
    }
    reader.string().ok()?;
    if reader.ctor().ok()? != types::C_FILE_LOCATION {
        return None;
    }
    reader.int().ok()?; // dc_id, routing stays on the selected connector connection.
    let volume = reader.long().ok()?;
    let local = reader.int().ok()?;
    let secret = reader.long().ok()?;
    let width = reader.uint().ok()?;
    let height = reader.uint().ok()?;
    if !(1..=640).contains(&width) || !(1..=640).contains(&height) {
        return None;
    }
    if kind == types::C_PHOTO_CACHED_SIZE {
        let bytes = reader.bytes().ok()?;
        if bytes.len() > MAX_PREVIEW as usize || !is_preview_image(&bytes) {
            return None;
        }
        return Some(Preview::Embedded {
            bytes: bytes.into(),
            fallback: None,
        });
    }
    let size = reader.uint().ok()?;
    if !(1..=MAX_PREVIEW).contains(&size) {
        return None;
    }
    Some(Preview::Remote(RemotePreview {
        location: photo_location(volume, local, secret),
        size,
    }))
}

fn photo_location(volume: i64, local: i32, secret: i64) -> Vec<u8> {
    let mut writer = TLWriter::new();
    writer.ctor(0x14637196); // inputFileLocation
    writer.long(volume);
    writer.int(local);
    writer.long(secret);
    writer.build()
}

/// Recognize the two preview formats that Gallery decodes. The image decoder
/// still validates the payload, including before falling back from an embedded preview.
pub fn is_preview_image(bytes: &[u8]) -> bool {
    (bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9]))
        || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

fn gallery_mime(declared: &str, name: Option<&str>) -> Option<String> {
    if declared.starts_with("image/") || declared.starts_with("video/") {
        return Some(declared.to_owned());
    }
    let extension = name?.rsplit_once('.')?.1.to_ascii_lowercase();
    let mime = match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        _ => return None,
    };
    Some(mime.into())
}

/// Fetch `[offset, offset+length)` via `upload.getFile` into RAM (no disk staging).
pub fn fetch_range(
    conn: &mut PotatoConnection,
    location: &[u8],
    offset: u64,
    length: u32,
) -> Result<Vec<u8>, String> {
    if length == 0 || length > 1024 * 1024 || offset > i32::MAX as u64 {
        return Err("invalid upload.getFile range".into());
    }
    let request_len = length.max(gallery_core::CHUNK_BYTES).next_power_of_two();
    if offset % u64::from(request_len) != 0 {
        return Err("unaligned upload.getFile range".into());
    }
    let mut request = TLWriter::new();
    request.ctor(
        schema::find_ctor("upload.getFile")
            .ok_or_else(|| "upload.getFile missing from schema".to_string())?,
    );
    request.buf.extend_from_slice(location);
    request.int(offset as i32);
    request.int(request_len as i32);
    let raw = conn.invoke(&request.build())?;
    let mut reader = TLReader::new(&raw);
    match reader.ctor().map_err(|error| error.to_string())? {
        0x096A18D5 => {}
        ctor => return Err(format!("upload.getFile unexpected 0x{ctor:08X}")),
    }
    reader.ctor().map_err(|error| error.to_string())?;
    reader.int().map_err(|error| error.to_string())?;
    let mut bytes = reader.bytes().map_err(|error| error.to_string())?;
    if bytes.len() < length as usize {
        return Err("upload.getFile returned an incomplete range".into());
    }
    bytes.truncate(length as usize);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video_with_thumbnail(document_ctor: u32, embedded: Option<&[u8]>) -> Vec<u8> {
        let mut writer = TLWriter::new();
        writer
            .ctor(types::C_MEDIA_DOCUMENT)
            .int(1)
            .ctor(document_ctor)
            .long(16)
            .long(42)
            .uint(0)
            .string("video/mp4")
            .int(122_000);
        writer
            .ctor(if embedded.is_some() {
                types::C_PHOTO_CACHED_SIZE
            } else {
                types::C_PHOTO_SIZE
            })
            .string("m")
            .ctor(types::C_FILE_LOCATION)
            .int(3)
            .long(20)
            .int(30)
            .long(40)
            .uint(320)
            .uint(240);
        if let Some(bytes) = embedded {
            writer.bytes(bytes);
        } else {
            writer.uint(8_000);
        }
        writer.build()
    }

    #[test]
    fn known_video_document_exposes_its_remote_and_embedded_thumbnails() {
        let document = extract_media_location(&video_with_thumbnail(0x87232BC7, None)).unwrap();
        assert_ne!(document.file.location, photo_location(20, 30, 40));
        assert!(
            matches!(document.file.preview, Some(Preview::Remote(RemotePreview { location, size: 8_000 }))
            if location == photo_location(20, 30, 40))
        );

        for fixture in [gallery_ipc::DEMO_JPEG, gallery_ipc::DEMO_PNG] {
            let embedded =
                extract_media_location(&video_with_thumbnail(0x87232BC7, Some(fixture))).unwrap();
            assert!(
                matches!(embedded.file.preview, Some(Preview::Embedded { bytes, fallback: None })
                    if bytes.as_ref() == fixture && gallery_core::decode_rgba(&bytes).is_ok())
            );
        }

        let unsupported =
            extract_media_location(&video_with_thumbnail(0x87232BC7, Some(b"GIF89a"))).unwrap();
        assert!(unsupported.file.preview.is_none());

        let unknown = extract_media_location(&video_with_thumbnail(0x87232BC8, None)).unwrap();
        assert!(unknown.file.preview.is_none());
    }

    fn write_photo_size(
        writer: &mut TLWriter,
        width: u32,
        height: u32,
        size: u32,
        embedded: Option<&[u8]>,
    ) {
        writer
            .ctor(if embedded.is_some() {
                types::C_PHOTO_CACHED_SIZE
            } else {
                types::C_PHOTO_SIZE
            })
            .string("m")
            .ctor(types::C_FILE_LOCATION)
            .int(3)
            .long(20)
            .int(30)
            .long(40)
            .uint(width)
            .uint(height);
        if let Some(bytes) = embedded {
            writer.bytes(bytes);
        } else {
            writer.uint(size);
        }
    }

    fn photo_with_sizes(count: i32) -> TLWriter {
        let mut writer = TLWriter::new();
        writer
            .ctor(types::C_MEDIA_PHOTO)
            .int(1)
            .ctor(0x9288DD29)
            .int(0)
            .ulong(16)
            .ulong(42)
            .uint(0)
            .ctor(types::C_VECTOR)
            .int(count);
        writer
    }

    #[test]
    fn photo_keeps_the_remote_size_when_the_preferred_embedded_preview_is_corrupt() {
        for (embedded, valid) in [
            (gallery_ipc::DEMO_JPEG, true),
            (gallery_ipc::DEMO_PNG, true),
            (b"\xff\xd8\xff\xd9".as_slice(), false),
            (b"\x89PNG\r\n\x1a\n".as_slice(), false),
        ] {
            let mut writer = photo_with_sizes(2);
            write_photo_size(&mut writer, 96, 96, 0, Some(embedded));
            write_photo_size(&mut writer, 320, 240, 8_000, None);
            let photo = extract_media_location(&writer.build()).unwrap();
            let preview = photo.file.preview.unwrap().prefer_embedded();
            if valid {
                assert!(matches!(preview, Preview::Embedded { .. }));
            } else {
                assert!(matches!(
                    preview,
                    Preview::Remote(RemotePreview { size: 8_000, .. })
                ));
            }
            assert_eq!(
                (photo.width, photo.height, photo.file.size),
                (320, 240, 8_000)
            );
        }
    }

    #[test]
    fn photo_uses_the_smallest_larger_preview_only_when_regular_sizes_are_missing() {
        let sizes = [
            (1280, 960, 90_000),
            (800, 600, 110_000),
            (700, 500, MAX_PREVIEW + 1),
            (1281, 400, 16_000),
            (630, 0, 14_000),
            (600, 200, 0),
        ];
        for regular in [false, true] {
            let mut writer = photo_with_sizes(sizes.len() as i32 + i32::from(regular));
            for (width, height, size) in sizes {
                write_photo_size(&mut writer, width, height, size, None);
            }
            if regular {
                write_photo_size(&mut writer, 640, 400, 40_000, None);
            }
            let photo = extract_media_location(&writer.build()).unwrap();
            let expected_size = if regular { 40_000 } else { 110_000 };
            assert!(matches!(
                photo.file.preview,
                Some(Preview::Remote(RemotePreview { size, .. })) if size == expected_size
            ));
            assert_eq!(
                (photo.width, photo.height, photo.file.size),
                (1280, 960, 90_000)
            );
        }
    }

    #[test]
    fn larger_embedded_photo_preview_obeys_the_same_candidate_limits() {
        let png = gallery_ipc::DEMO_PNG;
        for (width, remote_width) in [(1024, 1500), (1281, 1500), (1024, 640)] {
            let mut writer = photo_with_sizes(2);
            write_photo_size(&mut writer, width, 600, 0, Some(png));
            write_photo_size(&mut writer, remote_width, 600, 50_000, None);
            let photo = extract_media_location(&writer.build()).unwrap();
            match (width, remote_width) {
                (1024, 1500) => {
                    assert!(matches!(photo.file.preview, Some(Preview::Embedded { .. })))
                }
                (1281, 1500) => assert!(photo.file.preview.is_none()),
                _ => assert!(matches!(photo.file.preview, Some(Preview::Remote(_)))),
            }
        }
    }

    #[test]
    fn generic_document_mime_uses_supported_filename_extension() {
        assert_eq!(
            gallery_mime("application/octet-stream", Some("Demo.MP4")).as_deref(),
            Some("video/mp4")
        );
        assert!(gallery_mime("application/octet-stream", Some("Other.pdf")).is_none());
    }
}
