//! Shared gallery types, DESIGN.md theme tokens, source stubs, viewports, and encrypted vault.
//!
//! This crate must never depend on network or MTProto libraries. Connectors
//! live in separate binaries and talk over IPC only.
//!
//! # Vault / crypto
//!
//! - **SQLCipher** catalog (`library.db`) keyed by a random 32-byte master key
//! - **AES-256-GCM** chunk vault (128 KiB plaintext blocks, Android `ChunkCipher` layout)
//! - Master key wrapped with **PIN** (PBKDF2) and optional **passphrase** (Argon2id)
//! - Streaming decrypt-in-RAM API — **no plaintext temp files**

pub mod buffered_source;
pub mod catalog;
pub mod chunk_io;
pub mod crypto;
pub mod download;
pub mod error;
pub mod image_decode;
pub mod library_filter;
pub mod media;
pub mod media_cache;
pub mod playback;
pub mod session_lock;
pub mod source;
pub mod theme;
pub mod vault;
pub mod video;
pub mod viewport;

pub use buffered_source::BufferedMediaSource;
pub use chunk_io::{ByteSource, CacheByteSource, ProgressiveIo, SliceByteSource};
pub use catalog::{Catalog, ChannelRow, SyncCursor};
pub use download::{
    format_bytes, percent, remaining_label, remaining_seconds, resume_bytes, DownloadQueue,
    DownloadRow, DownloadStatus, StepOutcome, Transfer, ERROR_CHANGED, ERROR_NO_SPACE,
};
pub use error::{Result, VaultError};
pub use image_decode::{
    decode_rgba, decode_thumbnail, decode_thumbnail_from_reader, encode_preview, RgbaImage,
};
pub use library_filter::{
    playback_checkpoint, playback_resume, LibraryFilter, LibraryRow, PlaybackWatch,
};
pub use media::MediaItem;
pub use media_cache::{MediaCache, RemoteBytes};
pub use playback::{drive_playback, video_still_png};
pub use session_lock::{SessionLockPrefs, DEFAULT_IDLE_LOCK_SECS, STRICT_PASSPHRASE_MIN_LEN};
pub use source::SourceKind;
pub use vault::{vault_exists, VaultSession};
pub use video::{open_slice, open_source, VideoFrame, VideoPlayer};
pub use viewport::{desktop_key, query_key_for, Viewport, DESKTOP_PREFIX};

use serde::{Deserialize, Serialize};

/// Primary destinations shown in the navigation rail (DESIGN.md order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Destination {
    Library,
    Saved,
    Downloads,
    Sources,
}

impl Destination {
    pub const ALL: [Destination; 4] = [
        Destination::Library,
        Destination::Saved,
        Destination::Downloads,
        Destination::Sources,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Destination::Library => "Library",
            Destination::Saved => "Saved",
            Destination::Downloads => "Downloads",
            Destination::Sources => "Sources",
        }
    }
}

/// Chunk size used by Android Lite / Source protocol 2 (128 KiB).
pub const CHUNK_BYTES: u32 = 131_072;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn destinations_match_design_order() {
        assert_eq!(
            Destination::ALL.map(Destination::label),
            ["Library", "Saved", "Downloads", "Sources"]
        );
    }

    #[test]
    fn vault_encrypt_decrypt_roundtrip_and_wrong_pin() {
        let dir = std::env::temp_dir().join(format!(
            "gallery-vault-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let session = VaultSession::create(
            &dir,
            b"4242",
            Some(b"strict-passphrase-ok!!"),
        )
        .expect("create");
        session
            .put_chunk("media/demo/0", b"payload-bytes")
            .expect("put");
        session
            .catalog()
            .upsert_channel(1, "Local", "")
            .expect("channel");
        session
            .catalog()
            .set_setting("smoke", "ok")
            .expect("setting");
        drop(session);

        assert!(matches!(
            VaultSession::unlock_with_pin(&dir, b"0000"),
            Err(VaultError::WrongCredentials)
        ));

        let unlocked = VaultSession::unlock_with_pin(&dir, b"4242").expect("pin unlock");
        let plain = unlocked.get_chunk("media/demo/0").unwrap().unwrap();
        assert_eq!(plain, b"payload-bytes");
        assert_eq!(
            unlocked.catalog().setting("smoke").unwrap().as_deref(),
            Some("ok")
        );

        let mut streamed = Vec::new();
        unlocked
            .decrypt_stream(&["media/demo/0"], |_i, block| {
                streamed.extend_from_slice(block);
                Ok(())
            })
            .unwrap();
        assert_eq!(streamed, b"payload-bytes");

        let via_pass = VaultSession::unlock_with_passphrase(&dir, b"strict-passphrase-ok!!")
            .expect("passphrase");
        assert_eq!(
            via_pass.get_chunk("media/demo/0").unwrap().unwrap(),
            b"payload-bytes"
        );
        assert!(matches!(
            VaultSession::unlock_with_passphrase(&dir, b"nope"),
            Err(VaultError::WrongCredentials)
        ));
        assert!(VaultSession::strict_enabled(&dir));

        // Disable strict requires the passphrase — no PIN bypass / recovery.
        let via_pass = VaultSession::unlock_with_passphrase(&dir, b"strict-passphrase-ok!!")
            .expect("again");
        assert!(matches!(
            via_pass.disable_strict(b"wrong"),
            Err(VaultError::WrongCredentials)
        ));
        via_pass
            .disable_strict(b"strict-passphrase-ok!!")
            .expect("disable");
        assert!(!VaultSession::strict_enabled(&dir));
        drop(via_pass);

        let pin_only = VaultSession::unlock_with_pin(&dir, b"4242").unwrap();
        pin_only
            .enable_strict(b"another-strict-passphrase!!")
            .expect("enable");
        assert!(pin_only.is_strict());
        drop(pin_only);
        assert!(VaultSession::unlock_with_passphrase(
            &dir,
            b"another-strict-passphrase!!"
        )
        .is_ok());

        // Import path: encrypt from source file without leaving plaintext under vault/.
        let src = dir.join("source.bin");
        {
            let mut f = std::fs::File::create(&src).unwrap();
            f.write_all(&[7u8; 200_000]).unwrap();
        }
        // Strict still on — unlock with passphrase for import.
        let via_pass = VaultSession::unlock_with_passphrase(&dir, b"another-strict-passphrase!!")
            .unwrap();
        let total = via_pass.import_file(&src, "local-1").unwrap();
        assert_eq!(total, 200_000);
        let first = via_pass.get_chunk("import/local-1/0").unwrap().unwrap();
        assert_eq!(first.len(), CHUNK_BYTES as usize);
        assert!(first.iter().all(|&b| b == 7));
        // Only ciphertext under chunks/
        for entry in std::fs::read_dir(dir.join("chunks")).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(name.ends_with(".gcm"), "unexpected file {name}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlcipher_rejects_wrong_master_key_material() {
        use crate::catalog::Catalog;
        use crate::crypto::MasterKey;

        let dir = std::env::temp_dir().join(format!(
            "gallery-sqlcipher-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.db");
        let key = MasterKey::random();
        {
            let cat = Catalog::create(&db, &key).unwrap();
            cat.set_setting("k", "v").unwrap();
        }
        let other = MasterKey::random();
        assert!(Catalog::open(&db, &other).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn viewport_persists_under_desktop_prefix_only() {
        use crate::catalog::Catalog;
        use crate::crypto::MasterKey;
        use crate::viewport::desktop_key;

        let dir = std::env::temp_dir().join(format!(
            "gallery-viewport-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.db");
        let key = MasterKey::random();
        let cat = Catalog::create(&db, &key).unwrap();
        cat.save_viewport("local|library", 1, 42, 7, 12)
            .expect("save");
        let loaded = cat.viewport("local|library").unwrap().expect("row");
        assert_eq!(loaded.query_key, desktop_key("local|library"));
        assert_eq!(loaded.channel, 1);
        assert_eq!(loaded.id, 42);
        assert_eq!(loaded.position, 7);
        assert_eq!(loaded.top, 12);
        // Phone-style key without prefix must not collide with PC rows.
        assert!(cat.viewport("phone-only").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_pages_history_then_incremental_newer() {
        use crate::catalog::Catalog;
        use crate::crypto::MasterKey;
        use crate::media::MediaItem;

        let dir = std::env::temp_dir().join(format!(
            "gallery-sync-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.db");
        let key = MasterKey::random();
        let cat = Catalog::create(&db, &key).unwrap();
        let ch = cat.ensure_channel("chat_1", "Test").unwrap();

        let mk = |id: i64| MediaItem {
            id,
            channel: ch,
            name: format!("m{id}.jpg"),
            mime: "image/jpeg".into(),
            size: 100,
            date: id,
            width: 1,
            height: 1,
            duration: 0,
            revision: format!("r{id}"),
            content_key: String::new(),
        };

        // First sync: two history pages until exhausted.
        let mut scan = cat.begin_sync(ch).unwrap();
        assert!(!scan.incremental);
        assert!(!cat
            .commit_page(ch, &mut scan, &[mk(50), mk(40)], Some(40), 50)
            .unwrap());
        assert!(cat
            .commit_page(ch, &mut scan, &[mk(30)], None, 30)
            .unwrap());
        assert_eq!(cat.list_media(Some(ch), 10).unwrap().len(), 3);

        // Second sync: incremental from newest edge; stop at previous floor.
        let mut scan = cat.begin_sync(ch).unwrap();
        assert!(scan.incremental);
        assert_eq!(scan.floor, 50);
        assert!(!cat
            .commit_page(ch, &mut scan, &[mk(60), mk(55)], Some(55), 60)
            .unwrap());
        // next 40 <= floor 50 → complete incremental.
        assert!(cat
            .commit_page(ch, &mut scan, &[mk(45)], Some(40), 45)
            .unwrap());
        let ids: Vec<_> = cat
            .list_media(Some(ch), 20)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert!(ids.contains(&60), "newer media must land: {ids:?}");
        assert!(ids.contains(&50));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
