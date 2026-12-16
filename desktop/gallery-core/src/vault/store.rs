use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{Result, VaultError};

/// Ciphertext-only chunk directory under the vault root.
pub struct VaultStore {
    chunks_dir: PathBuf,
}

impl VaultStore {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let chunks_dir = root.as_ref().join("chunks");
        std::fs::create_dir_all(&chunks_dir)?;
        Ok(Self { chunks_dir })
    }

    pub fn path_for(&self, chunk_id: &str) -> PathBuf {
        self.chunks_dir.join(chunk_filename(chunk_id))
    }

    /// Write sealed bytes atomically via a ciphertext `.part` file, then rename.
    pub fn write_sealed(&self, chunk_id: &str, sealed: &[u8]) -> Result<()> {
        let target = self.path_for(chunk_id);
        let part = self.chunks_dir.join(format!("{}.part", chunk_filename(chunk_id)));
        std::fs::write(&part, sealed)?;
        std::fs::rename(&part, &target)?;
        Ok(())
    }

    pub fn read_sealed(&self, chunk_id: &str) -> Result<Option<Vec<u8>>> {
        let path = self.path_for(chunk_id);
        if !path.is_file() {
            return Ok(None);
        }
        Ok(Some(std::fs::read(path)?))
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

/// Android `Vault.hash`: lowercase hex SHA-256 of the chunk id + `.gcm`.
pub fn chunk_filename(chunk_id: &str) -> String {
    let digest = Sha256::digest(chunk_id.as_bytes());
    format!("{}.gcm", hex::encode(digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_is_sha256_gcm() {
        let name = chunk_filename("media/1/0");
        assert!(name.ends_with(".gcm"));
        assert_eq!(name.len(), 64 + 4);
    }
}
