//! Session lock preferences (idle / minimize).
//!
//! Stored as plaintext JSON next to the vault — these are UX options, not key
//! material. Locking drops the in-RAM master key via [`crate::VaultSession`] Drop.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Result, VaultError};

const PREFS_FILE: &str = "session_lock.json";

/// Minimum strict-mode passphrase length (Android Lite parity).
pub const STRICT_PASSPHRASE_MIN_LEN: usize = 20;

/// Default idle lock: 5 minutes of no pointer/keyboard activity.
pub const DEFAULT_IDLE_LOCK_SECS: u64 = 5 * 60;

/// User options for when the gallery should clear the vault key from RAM.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionLockPrefs {
    /// Lock when the window is minimized.
    #[serde(default = "default_true")]
    pub lock_on_minimize: bool,
    /// Seconds of idle input before lock; `0` disables idle lock.
    #[serde(default = "default_idle")]
    pub idle_lock_secs: u64,
}

fn default_true() -> bool {
    true
}

fn default_idle() -> u64 {
    DEFAULT_IDLE_LOCK_SECS
}

impl Default for SessionLockPrefs {
    fn default() -> Self {
        Self {
            lock_on_minimize: true,
            idle_lock_secs: DEFAULT_IDLE_LOCK_SECS,
        }
    }
}

impl SessionLockPrefs {
    pub fn path(vault_root: impl AsRef<Path>) -> PathBuf {
        vault_root.as_ref().join(PREFS_FILE)
    }

    pub fn load(vault_root: impl AsRef<Path>) -> Self {
        let path = Self::path(vault_root);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, vault_root: impl AsRef<Path>) -> Result<()> {
        let root = vault_root.as_ref();
        std::fs::create_dir_all(root)?;
        let path = Self::path(root);
        let tmp = root.join("session_lock.json.part");
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| VaultError::Metadata(e.to_string()))?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "gallery-session-lock-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let prefs = SessionLockPrefs {
            lock_on_minimize: false,
            idle_lock_secs: 120,
        };
        prefs.save(&dir).unwrap();
        let loaded = SessionLockPrefs::load(&dir);
        assert_eq!(loaded, prefs);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
