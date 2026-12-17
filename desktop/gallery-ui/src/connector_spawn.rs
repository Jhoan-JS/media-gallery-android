//! Spawn and supervise `gallery-connector` as a **separate** process.
//!
//! Gallery stays offline (no network crates). It may start the connector binary
//! next to itself / on `PATH` / via `GALLERY_CONNECTOR`, but never embeds
//! tatotalk-cli or MTProto.
//!
//! Rules:
//! - Prefer an already-running connector (do not kill a user's live process).
//! - Spawn at most one child we own; kill only that child on gallery exit.
//! - Daily spawn uses live `--serve` (AuthKey). `--mock` stays manual / CI.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use gallery_ipc::{default_endpoint, resolve_install_secret, GalleryClient};

const BIN_NAME: &str = if cfg!(windows) {
    "gallery-connector.exe"
} else {
    "gallery-connector"
};

/// Owns an optional child `gallery-connector` process started by gallery.
#[derive(Default)]
pub struct ConnectorSupervisor {
    child: Option<Child>,
}

impl ConnectorSupervisor {
    pub fn new() -> Self {
        Self { child: None }
    }

    /// True if we still have a live child we spawned.
    pub fn has_live_child(&mut self) -> bool {
        match self.child.as_mut() {
            None => false,
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) => {
                    self.child = None;
                    false
                }
                Err(_) => {
                    self.child = None;
                    false
                }
            },
        }
    }

    /// Ensure a connector is accepting IPC: reuse an existing peer if possible,
    /// otherwise spawn `--serve` once and wait for it to listen.
    pub fn ensure_connector(&mut self) -> Result<(), String> {
        if probe_connector().is_ok() {
            return Ok(());
        }

        if !self.has_live_child() {
            let bin = resolve_connector_binary()?;
            let mut cmd = Command::new(&bin);
            cmd.arg("--serve")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // Inherit endpoint/secret env so child matches gallery defaults.
            let child = cmd.spawn().map_err(|e| {
                format!(
                    "failed to start {}: {e}. Build gallery-connector next to gallery, \
                     put it on PATH, or set GALLERY_CONNECTOR.",
                    bin.display()
                )
            })?;
            self.child = Some(child);
        }

        // Live `--serve` dials MTProto before binding IPC (timeout ~25s).
        for _ in 0..150 {
            if probe_connector().is_ok() {
                return Ok(());
            }
            if !self.has_live_child() {
                return Err(
                    "gallery-connector exited before IPC was ready (missing AuthKey? \
                     run gallery-connector --authkey-check, or start --mock manually for CI)"
                        .into(),
                );
            }
            thread::sleep(Duration::from_millis(200));
        }

        Err(format!(
            "gallery-connector did not become ready at {} within timeout",
            default_endpoint()
        ))
    }

    /// Kill only a child we spawned. Never touches an externally started connector.
    pub fn shutdown_owned(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ConnectorSupervisor {
    fn drop(&mut self) {
        self.shutdown_owned();
    }
}

/// Quick mutual-auth connect/drop to see if something is already listening.
fn probe_connector() -> Result<(), String> {
    let secret = resolve_install_secret().map_err(|e| e.to_string())?;
    let endpoint = env::var("GALLERY_IPC_ENDPOINT").ok();
    let _client = GalleryClient::connect(endpoint.as_deref(), &secret).map_err(|e| e.to_string())?;
    Ok(())
}

/// Resolve `gallery-connector` binary path.
///
/// Order: `GALLERY_CONNECTOR` → same directory as `gallery` → bare name (`PATH`).
pub fn resolve_connector_binary() -> Result<PathBuf, String> {
    if let Ok(custom) = env::var("GALLERY_CONNECTOR") {
        if !custom.is_empty() {
            let p = PathBuf::from(&custom);
            if p.is_file() || custom.contains('/') || custom.contains('\\') {
                return Ok(p);
            }
            // Allow a bare override that still goes through PATH.
            return Ok(PathBuf::from(custom));
        }
    }

    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(BIN_NAME);
            if candidate.is_file() {
                return Ok(candidate);
            }
            // cargo run places gallery at target/debug/gallery; connector sibling.
            if let Some(alt) = sibling_target_bin(dir) {
                if alt.is_file() {
                    return Ok(alt);
                }
            }
        }
    }

    Ok(PathBuf::from(BIN_NAME))
}

fn sibling_target_bin(gallery_dir: &Path) -> Option<PathBuf> {
    // …/target/debug or …/target/release
    Some(gallery_dir.join(BIN_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bin_name_matches_platform() {
        if cfg!(windows) {
            assert!(BIN_NAME.ends_with(".exe"));
        } else {
            assert_eq!(BIN_NAME, "gallery-connector");
        }
    }

    #[test]
    fn resolve_honors_env_override() {
        env::set_var("GALLERY_CONNECTOR", "/tmp/fake-gallery-connector-test");
        let p = resolve_connector_binary().unwrap();
        assert_eq!(p, PathBuf::from("/tmp/fake-gallery-connector-test"));
        env::remove_var("GALLERY_CONNECTOR");
    }
}
