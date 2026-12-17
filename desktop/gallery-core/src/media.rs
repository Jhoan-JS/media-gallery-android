//! Media row + cache-key semantics aligned with Android Lite `Item` / `Source`.

use serde::{Deserialize, Serialize};

use crate::CHUNK_BYTES;

/// Catalog / cache identity for one media object (Android `Item` subset).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: i64,
    pub channel: i64,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub date: i64,
    pub width: u32,
    pub height: u32,
    pub duration: u32,
    /// Non-empty when the connector advertises a file revision (protocol-2).
    pub revision: String,
    pub content_key: String,
}

impl MediaItem {
    /// `channel/id` — Android `Item.key()`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.channel, self.id)
    }

    /// Vault / RAM cache id base — Android `Item.cacheKey()`.
    ///
    /// When `revision` is non-empty: `channel/id/revision`. Revisions isolate
    /// ranges from different file versions the same way Android `Source` does.
    pub fn cache_key(&self) -> String {
        if self.revision.is_empty() {
            self.key()
        } else {
            format!("{}/{}", self.key(), self.revision)
        }
    }

    pub fn thumb_chunk_id(&self) -> String {
        format!("thumb/{}", self.cache_key())
    }

    pub fn media_chunk_id(&self, index: u32) -> String {
        if self.is_local_import() {
            return format!("import/{}/{index}", self.content_key);
        }
        self.remote_chunk_id(index)
    }

    pub(crate) fn remote_chunk_id(&self, index: u32) -> String {
        format!("media/{}/{}", self.cache_key(), index)
    }

    fn is_local_import(&self) -> bool {
        (self.revision.is_empty() || self.revision == "local-import")
            && self.content_key.strip_prefix("import-").is_some_and(|key| {
                !key.is_empty() && key.len() <= 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
            })
    }

    /// Number of 128 KiB blocks covering `size` (Android `Item.chunks()`).
    pub fn chunks(&self) -> u32 {
        if self.size == 0 {
            return 0;
        }
        self.size
            .div_ceil(u64::from(CHUNK_BYTES))
            .min(u64::from(u32::MAX)) as u32
    }

    /// Expected plaintext length of chunk `index`.
    pub fn chunk_len(&self, index: u32) -> Option<u32> {
        let offset = u64::from(index) * u64::from(CHUNK_BYTES);
        if offset >= self.size {
            return None;
        }
        Some((self.size - offset).min(u64::from(CHUNK_BYTES)) as u32)
    }

    pub fn is_video(&self) -> bool {
        self.mime.starts_with("video/")
    }

    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/")
    }
}

pub(crate) fn local_mime(name: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(name).extension()?.to_ascii_lowercase();
    match ext.to_str()? {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "mp4" | "m4v" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(revision: &str, size: u64) -> MediaItem {
        MediaItem {
            id: 1001,
            channel: 7,
            name: "demo.jpg".into(),
            mime: "image/jpeg".into(),
            size,
            date: 1,
            width: 64,
            height: 48,
            duration: 0,
            revision: revision.into(),
            content_key: String::new(),
        }
    }

    #[test]
    fn cache_key_includes_revision_like_android() {
        let with = sample("rev-a", 10);
        assert_eq!(with.key(), "7/1001");
        assert_eq!(with.cache_key(), "7/1001/rev-a");
        assert_eq!(with.thumb_chunk_id(), "thumb/7/1001/rev-a");
        assert_eq!(with.media_chunk_id(0), "media/7/1001/rev-a/0");

        let legacy = sample("", 10);
        assert_eq!(legacy.cache_key(), "7/1001");
    }

    #[test]
    fn revision_change_isolates_cache_paths() {
        let a = sample("rev-1", 200_000);
        let b = sample("rev-2", 200_000);
        assert_ne!(a.cache_key(), b.cache_key());
        assert_ne!(a.media_chunk_id(0), b.media_chunk_id(0));
    }

    #[test]
    fn chunk_count_and_last_length() {
        let exact = sample("r", CHUNK_BYTES as u64);
        assert_eq!(exact.chunks(), 1);
        assert_eq!(exact.chunk_len(0), Some(CHUNK_BYTES));

        let partial = sample("r", CHUNK_BYTES as u64 + 100);
        assert_eq!(partial.chunks(), 2);
        assert_eq!(partial.chunk_len(0), Some(CHUNK_BYTES));
        assert_eq!(partial.chunk_len(1), Some(100));
        assert_eq!(partial.chunk_len(2), None);
    }
}
