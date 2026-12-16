//! Encrypted on-disk vault: ciphertext chunks only, no plaintext temp files.
//!
//! Layout under the vault root:
//! ```text
//! vault/
//!   meta.json          # version + wrapped master keys (PIN / passphrase)
//!   library.db         # SQLCipher catalog
//!   chunks/            # SHA-256(id).gcm ciphertext blobs
//! ```

mod meta;
mod store;

pub use meta::{VaultMeta, META_VERSION};
pub use store::{chunk_filename, VaultStore};

use std::path::{Path, PathBuf};

use crate::catalog::Catalog;
use crate::crypto::{
    unwrap_master_key, wrap_master_key_argon2id, wrap_master_key_pbkdf2, KdfKind, MasterKey,
};
use crate::crypto::{decrypt_chunk, encrypt_chunk};
use crate::error::{Result, VaultError};

/// Unlocked vault session: master key in RAM, SQLCipher catalog open, chunk I/O.
///
/// Drop clears the key via [`zeroize`]. Never writes plaintext media to disk.
pub struct VaultSession {
    root: PathBuf,
    master: MasterKey,
    catalog: Catalog,
    store: VaultStore,
}

impl VaultSession {
    /// Create a new vault directory protected by a PIN (PBKDF2 wrap).
    ///
    /// Optionally also wrap with an Argon2id passphrase (strict unlock path).
    pub fn create(
        root: impl AsRef<Path>,
        pin: &[u8],
        passphrase: Option<&[u8]>,
    ) -> Result<Self> {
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
        let catalog = Catalog::create(root.join("library.db"), &master)?;
        Ok(Self {
            root: root.to_path_buf(),
            master,
            catalog,
            store,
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
        Self::strict_enabled(&self.root)
    }

    /// Enable strict mode: wrap the in-RAM master key with an Argon2id passphrase.
    ///
    /// There is **no recovery** if the passphrase is forgotten — the PIN wrap
    /// remains for returning to standard mode only after the user confirms the
    /// passphrase via [`Self::disable_strict`]. The unlock UI must not offer PIN
    /// while strict mode is on (no bypass).
    pub fn enable_strict(&self, passphrase: &[u8]) -> Result<()> {
        if passphrase.len() < crate::session_lock::STRICT_PASSPHRASE_MIN_LEN {
            return Err(VaultError::Metadata(format!(
                "strict passphrase must be at least {} characters",
                crate::session_lock::STRICT_PASSPHRASE_MIN_LEN
            )));
        }
        let mut meta = VaultMeta::load(&self.root)?;
        if meta.passphrase.is_some() {
            return Err(VaultError::Metadata(
                "strict mode is already enabled".into(),
            ));
        }
        meta.passphrase = Some(wrap_master_key_argon2id(&self.master, passphrase)?);
        meta.save(&self.root)
    }

    /// Disable strict mode after verifying the passphrase. Restores PIN-only unlock.
    ///
    /// No alternate recovery path — wrong passphrase fails closed.
    pub fn disable_strict(&self, passphrase: &[u8]) -> Result<()> {
        let mut meta = VaultMeta::load(&self.root)?;
        let wrapped = meta.passphrase.as_ref().ok_or_else(|| {
            VaultError::Metadata("strict mode is not enabled".into())
        })?;
        let opened = unwrap_master_key(wrapped, passphrase)?;
        if opened.as_bytes() != self.master.as_bytes() {
            return Err(VaultError::WrongCredentials);
        }
        meta.passphrase = None;
        meta.save(&self.root)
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
                    .ok_or_else(|| {
                        VaultError::Metadata("no passphrase wrap configured".into())
                    })?;
                unwrap_master_key(wrapped, secret)?
            }
        };
        Self::from_master(root, master)
    }

    fn from_master(root: &Path, master: MasterKey) -> Result<Self> {
        let store = VaultStore::open(root)?;
        let catalog = Catalog::open(root.join("library.db"), &master)?;
        Ok(Self {
            root: root.to_path_buf(),
            master,
            catalog,
            store,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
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
        let sealed = encrypt_chunk(&self.master, chunk_id, plain)?;
        self.store.write_sealed(chunk_id, &sealed)
    }

    /// Decrypt one chunk entirely in RAM.
    pub fn get_chunk(&self, chunk_id: &str) -> Result<Option<Vec<u8>>> {
        let Some(sealed) = self.store.read_sealed(chunk_id)? else {
            return Ok(None);
        };
        Ok(Some(decrypt_chunk(&self.master, chunk_id, &sealed)?))
    }

    /// True when a ciphertext blob exists for `chunk_id` (presence hint only).
    pub fn has_chunk(&self, chunk_id: &str) -> bool {
        self.store.path_for(chunk_id).is_file()
    }

    /// Drop a cached chunk (wrong revision / corrupt).
    pub fn remove_chunk(&self, chunk_id: &str) -> Result<()> {
        self.store.remove(chunk_id)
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
            let sealed = self
                .store
                .read_sealed(id)?
                .ok_or(VaultError::InvalidChunk("missing chunk"))?;
            let plain = decrypt_chunk(&self.master, id, &sealed)?;
            on_block(index, &plain)?;
            // `plain` dropped here — no disk write.
        }
        Ok(())
    }

    /// Import a local file into the vault as sequential encrypted chunks.
    ///
    /// Reads the source in 128 KiB blocks, encrypts each, writes ciphertext only.
    /// The original file is left in place; no plaintext copy is created under the vault.
    pub fn import_file(&self, source: impl AsRef<Path>, media_key: &str) -> Result<u64> {
        use std::io::Read;

        let mut file = std::fs::File::open(source)?;
        let mut buf = vec![0u8; crate::CHUNK_BYTES as usize];
        let mut index = 0u32;
        let mut total = 0u64;
        loop {
            let mut filled = 0usize;
            while filled < buf.len() {
                let n = file.read(&mut buf[filled..])?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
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

enum UnlockMethod<'a> {
    Pin(&'a [u8]),
    Passphrase(&'a [u8]),
}

/// True when `root` contains vault metadata.
pub fn vault_exists(root: impl AsRef<Path>) -> bool {
    VaultMeta::path(root.as_ref()).is_file()
}
