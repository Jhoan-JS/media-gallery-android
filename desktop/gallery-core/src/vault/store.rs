use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sha2::{Digest, Sha256};

use crate::error::{Result, VaultError};

/// Ciphertext-only chunk directory under the vault root.
pub struct VaultStore {
    chunks_dir: PathBuf,
}

impl VaultStore {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        Self::open_dir(root.as_ref().join("chunks"))
    }

    fn open_dir(chunks_dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&chunks_dir)?;
        Ok(Self { chunks_dir })
    }

    pub fn path_for(&self, chunk_id: &str) -> PathBuf {
        self.chunks_dir.join(chunk_filename(chunk_id))
    }

    /// Write sealed bytes atomically via a ciphertext `.part` file, then rename.
    pub fn write_sealed(&self, chunk_id: &str, sealed: &[u8]) -> Result<()> {
        self.write_sealed_inner(chunk_id, sealed, true)
    }

    fn write_sealed_inner(&self, chunk_id: &str, sealed: &[u8], durable: bool) -> Result<()> {
        let target = self.path_for(chunk_id);
        let name = format!(
            "{}-{:016x}.part",
            chunk_filename(chunk_id),
            rand::random::<u64>()
        );
        let part = self.chunks_dir.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        let written =
            file.write_all(sealed)
                .and_then(|()| if durable { file.sync_all() } else { Ok(()) });
        drop(file);
        let result = written.and_then(|()| std::fs::rename(&part, target));
        if result.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        result.map_err(VaultError::Io)
    }

    pub fn read_sealed(&self, chunk_id: &str) -> Result<Option<Vec<u8>>> {
        match std::fs::read(self.path_for(chunk_id)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(VaultError::Io(e)),
        }
    }

    pub fn remove(&self, chunk_id: &str) -> Result<()> {
        let path = self.path_for(chunk_id);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(VaultError::Io(e)),
        }
    }
}

/// Bounded ciphertext cache. Pinned and legacy blocks live outside this store.
pub(crate) struct CacheStore {
    store: VaultStore,
    limit: u64,
    index: Mutex<Option<CacheIndex>>,
}

#[derive(Default)]
struct CacheIndex {
    entries: VecDeque<(String, u64)>,
    total: u64,
}

impl CacheIndex {
    fn remove(&mut self, name: &str) {
        if let Some(index) = self.entries.iter().position(|(entry, _)| entry == name) {
            if let Some((_, size)) = self.entries.remove(index) {
                self.total -= size;
            }
        }
    }

    fn insert(&mut self, name: String, size: u64) {
        self.remove(&name);
        self.total += size;
        self.entries.push_back((name, size));
    }
}

impl CacheStore {
    pub(crate) fn open(root: PathBuf, limit: u64) -> Result<Self> {
        Ok(Self {
            store: VaultStore::open_dir(root.join("cache"))?,
            limit,
            index: Mutex::new(None),
        })
    }

    fn load_index(&self) -> Result<CacheIndex> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&self.store.chunks_dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.len() != 68 || !name.ends_with(".gcm") {
                continue;
            }
            let meta = match entry.metadata() {
                Ok(meta) if meta.is_file() => meta,
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            entries.push((meta.modified().ok(), name, meta.len()));
        }
        entries.sort_unstable();
        let mut index = CacheIndex::default();
        for (_, name, size) in entries {
            index.total += size;
            index.entries.push_back((name, size));
        }
        self.trim(&mut index, 0)?;
        Ok(index)
    }

    fn trim(&self, index: &mut CacheIndex, needed: u64) -> Result<()> {
        while index.total.saturating_add(needed) > self.limit {
            let Some((name, size)) = index.entries.front() else {
                break;
            };
            match std::fs::remove_file(self.store.chunks_dir.join(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            index.total -= *size;
            index.entries.pop_front();
        }
        Ok(())
    }

    pub(crate) fn contains(&self, chunk_id: &str) -> bool {
        self.store.path_for(chunk_id).is_file()
    }

    pub(crate) fn read(&self, chunk_id: &str) -> Result<Option<Vec<u8>>> {
        let mut index = self.index.lock().expect("vault cache");
        let result = self.store.read_sealed(chunk_id)?;
        if let Some(index) = index.as_mut() {
            let name = chunk_filename(chunk_id);
            if let Some(bytes) = &result {
                index.insert(name, bytes.len() as u64);
            } else {
                index.remove(&name);
            }
        }
        Ok(result)
    }

    pub(crate) fn write(&self, chunk_id: &str, sealed: &[u8]) -> Result<()> {
        let size = sealed.len() as u64;
        if size > self.limit {
            return Ok(());
        }
        let mut index = self.index.lock().expect("vault cache");
        if index.is_none() {
            *index = Some(self.load_index()?);
        }
        let state = index.as_mut().expect("initialized index");
        self.trim(state, size)?;
        self.store.write_sealed_inner(chunk_id, sealed, false)?;
        state.insert(chunk_filename(chunk_id), size);
        Ok(())
    }

    pub(crate) fn remove(&self, chunk_id: &str) -> Result<()> {
        let mut index = self.index.lock().expect("vault cache");
        self.store.remove(chunk_id)?;
        if let Some(state) = index.as_mut() {
            state.remove(&chunk_filename(chunk_id));
        }
        Ok(())
    }
}

/// Android `Vault.hash`: lowercase hex SHA-256 of the chunk id + `.gcm`.
pub fn chunk_filename(chunk_id: &str) -> String {
    let digest = Sha256::digest(chunk_id.as_bytes());
    format!("{}.gcm", hex::encode(digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_budget_evicts_transient_files_and_leaves_pinned_ciphertext() {
        let dir =
            std::env::temp_dir().join(format!("gallery-cache-{:016x}", rand::random::<u64>()));
        let pinned = VaultStore::open(&dir).unwrap();
        pinned.write_sealed("offline", b"pin").unwrap();
        {
            let cache = CacheStore::open(dir.clone(), 6).unwrap();
            cache.write("older", b"abc").unwrap();
            cache.write("recent", b"def").unwrap();
            assert_eq!(cache.read("older").unwrap().unwrap(), b"abc");
            cache.write("latest", b"ghi").unwrap();
            assert!(cache.read("recent").unwrap().is_none());
        }
        let reopened = CacheStore::open(dir.clone(), 6).unwrap();
        reopened.write("new", b"111111").unwrap();
        assert!(reopened.read("older").unwrap().is_none());
        assert!(reopened.read("latest").unwrap().is_none());
        assert_eq!(pinned.read_sealed("offline").unwrap().unwrap(), b"pin");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn filename_is_sha256_gcm() {
        let name = chunk_filename("media/1/0");
        assert!(name.ends_with(".gcm"));
        assert_eq!(name.len(), 64 + 4);
    }
}
