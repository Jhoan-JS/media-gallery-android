//! Auto-managed per-install IPC secret.
//!
//! Gallery and `gallery-connector` share the same secret without requiring a manual
//! `$env:GALLERY_IPC_SECRET` / `export`. Resolution order:
//!
//! 1. `GALLERY_IPC_SECRET` (64 hex chars) — CI / explicit override
//! 2. `GALLERY_IPC_SECRET_FILE` path, or the default install path
//! 3. Generate + persist a new 32-byte secret on first use
//!
//! The file is owner-readable only when the OS allows (`chmod 0600` on Unix).

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::auth::InstallSecret;
use crate::error::{IpcError, Result};

const SECRET_FILENAME: &str = "ipc.secret";

/// Default path for the auto-managed install secret.
///
/// - `GALLERY_IPC_SECRET_FILE` if set
/// - else `{GALLERY_VAULT}/ipc.secret` when `GALLERY_VAULT` is set
/// - else `%LOCALAPPDATA%\GalleryLite\ipc.secret` (Windows)
/// - else `~/.local/share/gallery-lite/ipc.secret` (Linux / others)
pub fn default_secret_path() -> PathBuf {
    if let Ok(custom) = env::var("GALLERY_IPC_SECRET_FILE") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    if let Ok(vault) = env::var("GALLERY_VAULT") {
        if !vault.is_empty() {
            return PathBuf::from(vault).join(SECRET_FILENAME);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("GalleryLite").join(SECRET_FILENAME);
        }
    }
    if let Ok(xdg) = env::var("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("gallery-lite").join(SECRET_FILENAME);
    }
    if let Ok(home) = env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("gallery-lite")
            .join(SECRET_FILENAME);
    }
    std::env::temp_dir().join("gallery-lite").join(SECRET_FILENAME)
}

/// Resolve the install secret: env override, then load-or-create the pairing file.
pub fn resolve_install_secret() -> Result<InstallSecret> {
    if let Ok(hex) = env::var("GALLERY_IPC_SECRET") {
        if !hex.is_empty() {
            return InstallSecret::from_hex(&hex);
        }
    }
    load_or_create(&default_secret_path())
}

/// Load an existing secret file, or generate and persist one.
pub fn load_or_create(path: impl AsRef<Path>) -> Result<InstallSecret> {
    let path = path.as_ref();
    if path.is_file() {
        return load(path);
    }
    let secret = InstallSecret::generate();
    save(path, &secret)?;
    Ok(secret)
}

/// Read a 64-hex-char secret from `path`.
pub fn load(path: impl AsRef<Path>) -> Result<InstallSecret> {
    let text = fs::read_to_string(path.as_ref()).map_err(|e| {
        IpcError::Other(format!(
            "read IPC secret {}: {e}",
            path.as_ref().display()
        ))
    })?;
    let hex = text.trim();
    if hex.is_empty() {
        return Err(IpcError::Other(format!(
            "IPC secret file {} is empty",
            path.as_ref().display()
        )));
    }
    InstallSecret::from_hex(hex)
}

/// Persist `secret` as hex; create parent dirs; tighten Unix permissions.
pub fn save(path: impl AsRef<Path>, secret: &InstallSecret) -> Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            IpcError::Other(format!("create IPC secret dir {}: {e}", parent.display()))
        })?;
    }
    let tmp = path.with_extension("secret.part");
    {
        let mut f = fs::File::create(&tmp).map_err(|e| {
            IpcError::Other(format!("write IPC secret {}: {e}", tmp.display()))
        })?;
        f.write_all(secret.to_hex().as_bytes())
            .map_err(|e| IpcError::Other(format!("write IPC secret: {e}")))?;
        f.write_all(b"\n")
            .map_err(|e| IpcError::Other(format!("write IPC secret: {e}")))?;
        f.sync_all()
            .map_err(|e| IpcError::Other(format!("sync IPC secret: {e}")))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path).map_err(|e| {
        IpcError::Other(format!(
            "rename IPC secret {} → {}: {e}",
            tmp.display(),
            path.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_or_create_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "gallery-ipc-secret-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("ipc.secret");
        let a = load_or_create(&path).expect("create");
        let b = load_or_create(&path).expect("load");
        assert_eq!(a, b);
        let again = load(&path).unwrap();
        assert_eq!(a, again);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn env_override_beats_file() {
        let dir = std::env::temp_dir().join(format!(
            "gallery-ipc-secret-env-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("ipc.secret");
        let file_secret = InstallSecret::generate();
        save(&path, &file_secret).unwrap();

        let override_secret = InstallSecret::generate();
        env::set_var("GALLERY_IPC_SECRET", override_secret.to_hex());
        env::set_var("GALLERY_IPC_SECRET_FILE", path.display().to_string());
        let resolved = resolve_install_secret().unwrap();
        assert_eq!(resolved, override_secret);
        assert_ne!(resolved, file_secret);
        env::remove_var("GALLERY_IPC_SECRET");
        env::remove_var("GALLERY_IPC_SECRET_FILE");
        let _ = fs::remove_dir_all(&dir);
    }
}
