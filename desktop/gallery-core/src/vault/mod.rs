//! Encrypted on-disk vault: ciphertext chunks only, no plaintext temp files.
//!
//! Layout under the vault root:
//! ```text
//! vault/
//!   meta.json          # version + wrapped master keys (PIN / passphrase)
//!   library.db         # SQLCipher catalog
//!   chunks/            # Tato ciphertext blobs
//!   library-local.db   # local import catalog
//!   vault-local/       # local ciphertext blobs
//! ```

mod meta;
mod store;

pub use meta::{VaultMeta, META_VERSION};
pub use store::{chunk_filename, VaultStore};

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::catalog::{Catalog, MediaScope};
use crate::crypto::{decrypt_chunk, encrypt_chunk};
use crate::crypto::{
    unwrap_master_key, wrap_master_key_argon2id, wrap_master_key_pbkdf2, KdfKind, MasterKey,
};
use crate::error::{Result, VaultError};
use crate::media::{local_mime, MediaItem};
use crate::source::SourceKind;
use store::CacheStore;

const STREAM_CACHE_BYTES: u64 = 512 * 1024 * 1024;

/// Unlocked vault session: master key in RAM, SQLCipher catalog open, chunk I/O.
///
/// Drop clears the key via [`zeroize`]. Never writes plaintext media to disk.
pub struct VaultSession {
    access: VaultAccess,
    catalog: Catalog,
    store: VaultStore,
    cache: Arc<CacheStore>,
    legacy_local: Option<VaultStore>,
}

struct UnlockKey {
    master: MasterKey,
    revoked: Arc<AtomicBool>,
    caches: Mutex<HashMap<SourceKind, Arc<CacheStore>>>,
}

/// Access to the already-unlocked source. Each worker opens its own SQLCipher
/// connection. Revocation is shared by every source opened from this unlock.
#[derive(Clone)]
pub struct VaultAccess {
    root: PathBuf,
    source: SourceKind,
    key: Arc<UnlockKey>,
}

type DownloadWorkerKey = (PathBuf, SourceKind);
static DOWNLOAD_WORKERS: OnceLock<Mutex<HashSet<DownloadWorkerKey>>> = OnceLock::new();

/// Exclusivity for a queue in this process, including while replacing a session
/// on source switch or vault lock.
pub struct DownloadWorkerGuard(DownloadWorkerKey);

impl Drop for DownloadWorkerGuard {
    fn drop(&mut self) {
        if let Some(registry) = DOWNLOAD_WORKERS.get() {
            registry.lock().expect("download workers").remove(&self.0);
        }
    }
}

impl VaultAccess {
    pub fn open(&self) -> Result<VaultSession> {
        self.check_unlocked()?;
        let mut catalog = Catalog::reopen(&self.catalog_path(), &self.key.master, self.source)?;
        catalog.bind_scope(self.source, Arc::clone(&self.key.revoked));
        let store = VaultStore::open(self.store_root())?;
        let legacy_local = if self.source == SourceKind::Local {
            Some(VaultStore::open(&self.root)?)
        } else {
            None
        };
        self.check_unlocked()?;
        Ok(VaultSession {
            access: self.clone(),
            catalog,
            store,
            cache: self.cache()?,
            legacy_local,
        })
    }

    fn catalog_path(&self) -> PathBuf {
        match self.source {
            SourceKind::Tato => self.root.join("library.db"),
            source => self.root.join(format!("library-{}.db", source.key())),
        }
    }

    fn store_root(&self) -> PathBuf {
        match self.source {
            SourceKind::Tato => self.root.clone(),
            source => self.root.join(format!("vault-{}", source.key())),
        }
    }

    fn cache(&self) -> Result<Arc<CacheStore>> {
        let mut caches = self.key.caches.lock().expect("vault caches");
        if let Some(cache) = caches.get(&self.source) {
            return Ok(Arc::clone(cache));
        }
        let cache = Arc::new(CacheStore::open(self.store_root(), STREAM_CACHE_BYTES)?);
        caches.insert(self.source, Arc::clone(&cache));
        Ok(cache)
    }

    fn check_unlocked(&self) -> Result<()> {
        if self.key.revoked.load(Ordering::Acquire) {
            return Err(VaultError::Locked);
        }
        Ok(())
    }
}

impl VaultSession {
    /// Create a new vault directory protected by a PIN (PBKDF2 wrap).
    ///
    /// Optionally also wrap with an Argon2id passphrase (strict unlock path).
    pub fn create(root: impl AsRef<Path>, pin: &[u8], passphrase: Option<&[u8]>) -> Result<Self> {
        let root = root.as_ref();
        if VaultMeta::path(root).exists() {
            return Err(VaultError::AlreadyInitialized);
        }
        std::fs::create_dir_all(root)?;
        let store = VaultStore::open(root)?;
        let master = MasterKey::random();
        let pin_wrap = wrap_master_key_pbkdf2(&master, pin, KdfKind::Pbkdf2Pin)?;
        let passphrase_wrap = match passphrase {
            Some(secret) if !secret.is_empty() => {
                if secret.len() < crate::session_lock::STRICT_PASSPHRASE_MIN_LEN {
                    return Err(VaultError::Metadata(format!(
                        "strict passphrase must be at least {} characters",
                        crate::session_lock::STRICT_PASSPHRASE_MIN_LEN
                    )));
                }
                Some(wrap_master_key_argon2id(&master, secret)?)
            }
            _ => None,
        };
        let meta = VaultMeta {
            version: META_VERSION,
            pin: pin_wrap,
            passphrase: passphrase_wrap,
        };
        meta.save(root)?;
        let mut catalog = Catalog::create(root.join("library.db"), &master)?;
        let access = Self::new_access(root, master);
        catalog.bind_scope(SourceKind::Tato, Arc::clone(&access.key.revoked));
        let cache = access.cache()?;
        Ok(Self {
            access,
            catalog,
            store,
            cache,
            legacy_local: None,
        })
    }

    /// Unlock an existing vault with the PIN.
    pub fn unlock_with_pin(root: impl AsRef<Path>, pin: &[u8]) -> Result<Self> {
        Self::unlock(root, UnlockMethod::Pin(pin))
    }

    /// Unlock with the Argon2id passphrase wrap (when configured at create time).
    pub fn unlock_with_passphrase(root: impl AsRef<Path>, passphrase: &[u8]) -> Result<Self> {
        Self::unlock(root, UnlockMethod::Passphrase(passphrase))
    }

    /// True when `meta.json` has a strict-mode passphrase wrap.
    pub fn strict_enabled(root: impl AsRef<Path>) -> bool {
        VaultMeta::load(root.as_ref())
            .map(|m| m.passphrase.is_some())
            .unwrap_or(false)
    }

    /// Whether this unlocked session's on-disk meta has a passphrase wrap.
    pub fn is_strict(&self) -> bool {
        Self::strict_enabled(&self.access.root)
    }

    /// Enable strict mode: wrap the in-RAM master key with an Argon2id passphrase.
    ///
    /// There is **no recovery** if the passphrase is forgotten — the PIN wrap
    /// remains for returning to standard mode only after the user confirms the
    /// passphrase via [`Self::disable_strict`]. The unlock UI must not offer PIN
    /// while strict mode is on (no bypass).
    pub fn enable_strict(&self, passphrase: &[u8]) -> Result<()> {
        self.access.check_unlocked()?;
        if passphrase.len() < crate::session_lock::STRICT_PASSPHRASE_MIN_LEN {
            return Err(VaultError::Metadata(format!(
                "strict passphrase must be at least {} characters",
                crate::session_lock::STRICT_PASSPHRASE_MIN_LEN
            )));
        }
        let mut meta = VaultMeta::load(&self.access.root)?;
        if meta.passphrase.is_some() {
            return Err(VaultError::Metadata(
                "strict mode is already enabled".into(),
            ));
        }
        meta.passphrase = Some(wrap_master_key_argon2id(
            &self.access.key.master,
            passphrase,
        )?);
        meta.save(&self.access.root)
    }

    /// Disable strict mode after verifying the passphrase. Restores PIN-only unlock.
    ///
    /// No alternate recovery path — wrong passphrase fails closed.
    pub fn disable_strict(&self, passphrase: &[u8]) -> Result<()> {
        self.access.check_unlocked()?;
        let mut meta = VaultMeta::load(&self.access.root)?;
        let wrapped = meta
            .passphrase
            .as_ref()
            .ok_or_else(|| VaultError::Metadata("strict mode is not enabled".into()))?;
        let opened = unwrap_master_key(wrapped, passphrase)?;
        if opened.as_bytes() != self.access.key.master.as_bytes() {
            return Err(VaultError::WrongCredentials);
        }
        meta.passphrase = None;
        meta.save(&self.access.root)
    }

    fn unlock(root: impl AsRef<Path>, method: UnlockMethod<'_>) -> Result<Self> {
        let root = root.as_ref();
        let meta = VaultMeta::load(root)?;
        let master = match method {
            UnlockMethod::Pin(pin) => unwrap_master_key(&meta.pin, pin)?,
            UnlockMethod::Passphrase(secret) => {
                let wrapped = meta
                    .passphrase
                    .as_ref()
                    .ok_or_else(|| VaultError::Metadata("no passphrase wrap configured".into()))?;
                unwrap_master_key(wrapped, secret)?
            }
        };
        Self::from_master(root, master)
    }

    fn from_master(root: &Path, master: MasterKey) -> Result<Self> {
        let access = Self::new_access(root, master);
        let mut catalog = Catalog::open(access.catalog_path(), &access.key.master)?;
        catalog.bind_scope(SourceKind::Tato, Arc::clone(&access.key.revoked));
        let store = VaultStore::open(root)?;
        Ok(Self {
            cache: access.cache()?,
            access,
            catalog,
            store,
            legacy_local: None,
        })
    }

    fn new_access(root: &Path, master: MasterKey) -> VaultAccess {
        VaultAccess {
            root: root.to_path_buf(),
            source: SourceKind::Tato,
            key: Arc::new(UnlockKey {
                master,
                revoked: Arc::new(AtomicBool::new(false)),
                caches: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.access.root
    }

    pub fn worker_access(&self) -> VaultAccess {
        self.access.clone()
    }

    pub fn revoke(&self) {
        self.access.key.revoked.store(true, Ordering::Release);
    }

    pub fn try_download_worker(&self) -> Result<Option<DownloadWorkerGuard>> {
        self.access.check_unlocked()?;
        let key = (self.root().canonicalize()?, self.source_kind());
        let mut registry = DOWNLOAD_WORKERS
            .get_or_init(|| Mutex::new(HashSet::new()))
            .lock()
            .expect("download workers");
        Ok(registry
            .insert(key.clone())
            .then(|| DownloadWorkerGuard(key)))
    }

    pub fn source_kind(&self) -> SourceKind {
        self.access.source
    }

    pub fn for_source(&self, source: SourceKind) -> Result<Self> {
        self.access.check_unlocked()?;
        let access = VaultAccess {
            source,
            ..self.access.clone()
        };
        match source {
            SourceKind::Local if self.source_kind() != SourceKind::Local => {
                if let Ok(local) = access.open() {
                    if matches!(local.catalog.setting("legacy_local_migrated"), Ok(Some(_))) {
                        return Ok(local);
                    }
                }
                let mut catalog = Catalog::create(access.catalog_path(), &access.key.master)?;
                catalog.bind_scope(source, Arc::clone(&access.key.revoked));
                catalog.migrate_legacy_local(&self.catalog)?;
                let store = VaultStore::open(access.store_root())?;
                let legacy_local = Some(VaultStore::open(&access.root)?);
                access.check_unlocked()?;
                Ok(Self {
                    cache: access.cache()?,
                    access,
                    catalog,
                    store,
                    legacy_local,
                })
            }
            SourceKind::Local | SourceKind::Tato => access.open(),
            SourceKind::Telegram => Err(VaultError::Catalog(
                "Telegram is not available on desktop".into(),
            )),
        }
    }

    pub fn active_source(&self) -> Result<Option<SourceKind>> {
        self.access.check_unlocked()?;
        let value = if self.source_kind() == SourceKind::Tato {
            self.catalog.setting("active_source")?
        } else {
            self.for_source(SourceKind::Tato)?
                .catalog
                .setting("active_source")?
        };
        Ok(value.as_deref().and_then(SourceKind::parse))
    }

    pub fn set_active_source(&self, source: SourceKind) -> Result<()> {
        self.access.check_unlocked()?;
        if self.source_kind() == SourceKind::Tato {
            self.catalog.set_setting("active_source", source.key())
        } else {
            self.for_source(SourceKind::Tato)?
                .catalog
                .set_setting("active_source", source.key())
        }
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub fn catalog_mut(&mut self) -> &mut Catalog {
        &mut self.catalog
    }

    /// Encrypt `plain` (≤ 128 KiB) and write ciphertext only under `chunks/`.
    ///
    /// Uses an atomic `.part` of **ciphertext** then rename — never plaintext on disk.
    pub fn put_chunk(&self, chunk_id: &str, plain: &[u8]) -> Result<()> {
        self.access.check_unlocked()?;
        let sealed = encrypt_chunk(&self.access.key.master, chunk_id, plain)?;
        self.access.check_unlocked()?;
        self.store.write_sealed(chunk_id, &sealed)
    }

    /// Streamed blocks can be evicted independently from the offline copy.
    pub(crate) fn put_cached_chunk(&self, chunk_id: &str, plain: &[u8]) -> Result<()> {
        self.access.check_unlocked()?;
        let sealed = encrypt_chunk(&self.access.key.master, chunk_id, plain)?;
        self.access.check_unlocked()?;
        self.cache.write(chunk_id, &sealed)
    }

    pub(crate) fn media_chunk_id(&self, item: &MediaItem, index: u32) -> String {
        if self.source_kind() == SourceKind::Local {
            item.media_chunk_id(index)
        } else {
            item.remote_chunk_id(index)
        }
    }

    /// Decrypt one chunk entirely in RAM.
    pub fn get_chunk(&self, chunk_id: &str) -> Result<Option<Vec<u8>>> {
        self.access.check_unlocked()?;
        let mut sealed = self.store.read_sealed(chunk_id)?;
        if sealed.is_none() && chunk_id.starts_with("import/") {
            if let Some(legacy) = &self.legacy_local {
                sealed = legacy.read_sealed(chunk_id)?;
            }
        }
        if sealed.is_none() {
            sealed = self.cache.read(chunk_id)?;
        }
        sealed
            .map(|bytes| decrypt_chunk(&self.access.key.master, chunk_id, &bytes))
            .transpose()
    }

    /// True when a ciphertext blob exists for \`chunk_id\` (presence hint only).
    pub fn has_chunk(&self, chunk_id: &str) -> bool {
        self.access.check_unlocked().is_ok()
            && (self.store.path_for(chunk_id).is_file()
                || self.cache.contains(chunk_id)
                || (chunk_id.starts_with("import/")
                    && self
                        .legacy_local
                        .as_ref()
                        .is_some_and(|store| store.path_for(chunk_id).is_file())))
    }

    /// Drop a cached chunk (wrong revision / corrupt).
    pub fn remove_chunk(&self, chunk_id: &str) -> Result<()> {
        self.access.check_unlocked()?;
        self.store.remove(chunk_id)?;
        self.cache.remove(chunk_id)
    }

    pub(crate) fn remove_pinned_chunk(&self, chunk_id: &str) -> Result<()> {
        self.access.check_unlocked()?;
        self.store.remove(chunk_id)
    }

    pub(crate) fn has_pinned_chunk(&self, chunk_id: &str) -> bool {
        self.access.check_unlocked().is_ok()
            && (self.store.path_for(chunk_id).is_file()
                || (chunk_id.starts_with("import/")
                    && self
                        .legacy_local
                        .as_ref()
                        .is_some_and(|store| store.path_for(chunk_id).is_file())))
    }

    /// Repair an older offline marker whose current revision is missing bytes.
    pub fn verify_offline(&self, item: &MediaItem) -> Result<bool> {
        self.access.check_unlocked()?;
        if !self.catalog.is_offline(item)? {
            return Ok(false);
        }
        if item.chunks() != 0
            && (0..item.chunks())
                .all(|index| self.has_pinned_chunk(&self.media_chunk_id(item, index)))
        {
            return Ok(true);
        }
        self.catalog.set_offline(item, false)?;
        Ok(false)
    }

    /// Reconcile stored offline marks after upgrading or restoring a vault.
    /// Walk backwards because removing marks changes the size of the collection.
    pub fn repair_offline_marks(&self, cancel: &AtomicBool) -> Result<()> {
        const PAGE: i64 = 64;
        let mut end = self.catalog.count_media(MediaScope::Offline, "", false)?;
        while end > 0 && !cancel.load(Ordering::Acquire) {
            let start = end.saturating_sub(PAGE).max(0);
            for item in
                self.catalog
                    .query_media(MediaScope::Offline, "", false, end - start, start)?
            {
                if cancel.load(Ordering::Acquire) {
                    return Ok(());
                }
                self.verify_offline(&item)?;
            }
            end = start;
        }
        Ok(())
    }

    /// Remove a saved Tato copy while retaining recreated streaming cache.
    pub fn remove_saved_offline(&self, item: &MediaItem) -> Result<()> {
        self.access.check_unlocked()?;
        if self.source_kind() != SourceKind::Tato {
            return Err(VaultError::Catalog(
                "Local imports have no separate offline copy".into(),
            ));
        }
        if !self.catalog.is_offline(item)? {
            return Ok(());
        }
        self.catalog.set_offline(item, false)?;
        for index in 0..item.chunks() {
            self.remove_pinned_chunk(&self.media_chunk_id(item, index))?;
        }
        self.remove_pinned_chunk(&item.thumb_chunk_id())
    }

    pub(crate) fn check_unlocked(&self) -> Result<()> {
        self.access.check_unlocked()
    }

    /// Streaming decrypt-in-RAM: for each chunk id, decrypt one block and hand it to `on_block`.
    ///
    /// `on_block(index, plaintext)` — plaintext is dropped after the callback returns.
    /// Missing chunks yield [`VaultError::InvalidChunk`].
    pub fn decrypt_stream<F>(&self, chunk_ids: &[&str], mut on_block: F) -> Result<()>
    where
        F: FnMut(usize, &[u8]) -> Result<()>,
    {
        for (index, id) in chunk_ids.iter().enumerate() {
            let plain = self
                .get_chunk(id)?
                .ok_or(VaultError::InvalidChunk("missing chunk"))?;
            on_block(index, &plain)?;
            // `plain` dropped here — no disk write.
        }
        Ok(())
    }

    /// Import into the isolated Local library. Publish the catalog row only
    /// after all chunks are durable in the source's encrypted store.
    pub fn import_local_file(
        &self,
        path: impl AsRef<Path>,
        cancel: &AtomicBool,
    ) -> Result<MediaItem> {
        if self.source_kind() != SourceKind::Local {
            return Err(VaultError::Catalog(
                "Choose the local library before importing".into(),
            ));
        }
        self.access.check_unlocked()?;
        let path = path.as_ref();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| VaultError::Catalog("File name required".into()))?;
        let mut file = std::fs::File::open(path)?;
        let mime = local_mime(&name).ok_or_else(|| {
            VaultError::Catalog("Choose a JPEG, PNG, MP4, M4V, or MOV file".into())
        })?;
        let mut header = [0_u8; 8];
        file.read_exact(&mut header)?;
        let valid_header = match mime {
            "image/jpeg" => header.starts_with(&[0xff, 0xd8, 0xff]),
            "image/png" => &header == b"\x89PNG\r\n\x1a\n",
            _ => matches!(
                &header[4..],
                b"ftyp" | b"moov" | b"wide" | b"mdat" | b"free"
            ),
        };
        if !valid_header {
            return Err(VaultError::Catalog(
                "The file content does not match its media type".into(),
            ));
        }
        file.seek(SeekFrom::Start(0))?;

        let mut item = MediaItem {
            id: 0,
            channel: self.catalog.ensure_channel("local", "On this device")?,
            name,
            mime: mime.into(),
            size: 0,
            date: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64,
            width: 0,
            height: 0,
            duration: 0,
            revision: "local-import".into(),
            content_key: format!("import-{:032x}", rand::random::<u128>()),
        };
        let mut written = 0;
        let result = (|| {
            let mut buffer = zeroize::Zeroizing::new(vec![0; crate::CHUNK_BYTES as usize]);
            loop {
                if cancel.load(Ordering::Acquire) {
                    return Err(VaultError::Catalog("Import cancelled".into()));
                }
                let count = read_block(&mut file, &mut buffer)?;
                if count == 0 {
                    break;
                }
                self.put_chunk(&item.media_chunk_id(written), &buffer[..count])?;
                item.size += count as u64;
                written += 1;
            }
            self.access.check_unlocked()?;
            if cancel.load(Ordering::Acquire) {
                return Err(VaultError::Catalog("Import cancelled".into()));
            }
            item.id = self.catalog.insert_local_media(&item)?;
            Ok(())
        })();
        if result.is_err() {
            for index in 0..written {
                let _ = self.store.remove(&item.media_chunk_id(index));
            }
        }
        result.map(|()| item)
    }

    /// Import a local file into the vault as sequential encrypted chunks.
    ///
    /// Reads the source in 128 KiB blocks, encrypts each, writes ciphertext only.
    /// The original file is left in place; no plaintext copy is created under the vault.
    pub fn import_file(&self, source: impl AsRef<Path>, media_key: &str) -> Result<u64> {
        let mut file = std::fs::File::open(source)?;
        let mut buf = vec![0u8; crate::CHUNK_BYTES as usize];
        let mut index = 0u32;
        let mut total = 0u64;
        loop {
            let filled = read_block(&mut file, &mut buf)?;
            if filled == 0 {
                break;
            }
            let chunk_id = format!("import/{media_key}/{index}");
            self.put_chunk(&chunk_id, &buf[..filled])?;
            total += filled as u64;
            index += 1;
        }
        Ok(total)
    }
}

fn read_block(input: &mut impl Read, output: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < output.len() {
        let count = input.read(&mut output[filled..])?;
        if count == 0 {
            break;
        }
        filled += count;
    }
    Ok(filled)
}

enum UnlockMethod<'a> {
    Pin(&'a [u8]),
    Passphrase(&'a [u8]),
}

/// True when `root` contains vault metadata.
pub fn vault_exists(root: impl AsRef<Path>) -> bool {
    VaultMeta::path(root.as_ref()).is_file()
}

#[cfg(test)]
mod parity_tests {
    use super::*;

    #[test]
    fn local_imports_are_readable_and_workers_are_revoked_together() {
        let root =
            std::env::temp_dir().join(format!("gallery-local-{:016x}", rand::random::<u64>()));
        let tato = VaultSession::create(&root, b"4242", None).unwrap();
        let fixture = include_bytes!("../testdata_1x1.png");
        let path = root.with_extension("PNG");
        std::fs::write(&path, fixture).unwrap();
        tato.import_file(&path, "import-123").unwrap();
        let legacy_channel = tato
            .catalog
            .ensure_channel("local", "Local legacy")
            .unwrap();
        let old = MediaItem {
            id: 1,
            channel: legacy_channel,
            name: "old.png".into(),
            mime: "application/octet-stream".into(),
            size: fixture.len() as u64,
            date: 0,
            width: 0,
            height: 0,
            duration: 0,
            revision: String::new(),
            content_key: "import-123".into(),
        };
        tato.catalog.upsert_media(&old).unwrap();
        tato.catalog.set_offline(&old, true).unwrap();
        let unsaved = MediaItem {
            id: 2,
            channel: tato.catalog.ensure_channel("tato9", "Tato 9").unwrap(),
            name: "missing.mp4".into(),
            mime: "video/mp4".into(),
            revision: "r2".into(),
            content_key: "doc:123".into(),
            ..old.clone()
        };
        tato.catalog.upsert_media(&unsaved).unwrap();
        tato.catalog.set_offline(&unsaved, true).unwrap();
        assert!(tato.catalog.is_offline(&unsaved).unwrap());
        tato.repair_offline_marks(&AtomicBool::new(false)).unwrap();
        assert!(!tato.catalog.is_offline(&unsaved).unwrap());
        assert_eq!(tato.catalog.media_count().unwrap(), 1);

        let local = tato.for_source(SourceKind::Local).unwrap();
        let imported = local
            .import_local_file(&path, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(imported.mime, "image/png");
        assert!(local.verify_offline(&imported).unwrap());
        assert_eq!(
            local
                .get_chunk(&imported.media_chunk_id(0))
                .unwrap()
                .unwrap(),
            fixture
        );
        let legacy = local
            .catalog
            .query_media(MediaScope::Library, "old", false, 50, 0)
            .unwrap();
        assert_eq!(legacy.len(), 1);
        assert_eq!(
            local
                .get_chunk(&legacy[0].media_chunk_id(0))
                .unwrap()
                .unwrap(),
            fixture
        );
        assert!(tato
            .get_chunk(&imported.media_chunk_id(0))
            .unwrap()
            .is_none());

        local.set_active_source(SourceKind::Local).unwrap();
        assert_eq!(tato.active_source().unwrap(), Some(SourceKind::Local));
        let access = local.worker_access();
        let worker = access.open().unwrap();
        let guard = local.try_download_worker().unwrap().unwrap();
        assert!(worker.try_download_worker().unwrap().is_none());
        assert!(tato.try_download_worker().unwrap().is_some());
        drop(guard);
        assert!(worker.try_download_worker().unwrap().is_some());
        worker.catalog.set_favorite(&imported, true).unwrap();
        assert!(local.catalog.favorite(&imported).unwrap());
        tato.revoke();
        assert!(matches!(access.open(), Err(VaultError::Locked)));
        assert!(matches!(
            worker.get_chunk(&imported.media_chunk_id(0)),
            Err(VaultError::Locked)
        ));
        assert!(matches!(
            worker.catalog.favorite(&imported),
            Err(VaultError::Locked)
        ));
        drop(worker);
        drop(local);
        drop(tato);
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
