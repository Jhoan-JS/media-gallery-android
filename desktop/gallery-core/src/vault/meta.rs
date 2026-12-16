use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::crypto::WrappedKey;
use crate::error::{Result, VaultError};

pub const META_VERSION: u32 = 1;

/// Persisted vault header: wrapped keys only (no plaintext master key).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultMeta {
    pub version: u32,
    pub pin: WrappedKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<WrappedKey>,
}

impl VaultMeta {
    pub fn path(root: &Path) -> PathBuf {
        root.join("meta.json")
    }

    pub fn load(root: &Path) -> Result<Self> {
        let path = Self::path(root);
        if !path.is_file() {
            return Err(VaultError::NotInitialized);
        }
        let text = std::fs::read_to_string(&path)?;
        let meta: Self = serde_json::from_str(&text)
            .map_err(|e| VaultError::Metadata(e.to_string()))?;
        if meta.version != META_VERSION {
            return Err(VaultError::Metadata(format!(
                "unsupported vault meta version {}",
                meta.version
            )));
        }
        Ok(meta)
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        let path = Self::path(root);
        let tmp = root.join("meta.json.part");
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| VaultError::Metadata(e.to_string()))?;
        // Metadata is not media plaintext; still use atomic replace.
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}
