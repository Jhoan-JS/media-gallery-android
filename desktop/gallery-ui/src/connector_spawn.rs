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
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};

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

    pub fn ensure_connector_until(
        &mut self,
        deadline: Instant,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let endpoint = default_endpoint();
        let secret = resolve_install_secret().map_err(|error| error.to_string())?;
        let mut spawned = false;
        loop {
            if cancel
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
            {
                return Err("IPC operation cancelled".into());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "gallery-connector did not become ready at {endpoint}"
                ));
            }
            let probe_end = (now + Duration::from_millis(400)).min(deadline);
            match GalleryClient::connect_until(Some(&endpoint), &secret, probe_end, cancel.clone())
            {
                Ok(_) => return Ok(()),
                Err(error) if error.is_retryable_transport() => {}
                Err(error) => return Err(error.to_string()),
            }
            if let Some(child) = self.child.as_mut() {
                match child.try_wait().map_err(|err| err.to_string())? {
                    Some(status) => {
                        self.child = None;
                        if spawned {
                            return Err(startup_error(status));
                        }
                    }
                    None => {}
                }
            }

            if self.child.is_none() && Instant::now() < deadline {
                let bin = resolve_connector_binary()?;
                let mut cmd = Command::new(&bin);
                cmd.arg("--serve")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                #[cfg(windows)]
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                let child = cmd
                    .spawn()
                    .map_err(|error| format!("failed to start {}: {error}", bin.display()))?;
                self.child = Some(child);
                spawned = true;
            }
            thread::sleep(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(50)),
            );
        }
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

/// Startup exit codes from gallery-connector, without forwarding private remote diagnostics.
fn startup_error(status: ExitStatus) -> String {
    match status.code() {
        Some(20) => "gallery-connector could not load its IPC pairing secret".into(),
        Some(21) => "gallery-connector could not find the Tato AuthKey".into(),
        Some(22) => "gallery-connector could not connect to Tato or identify the account".into(),
        Some(23) => "gallery-connector could not open the local IPC endpoint".into(),
        _ => format!("gallery-connector exited before IPC was ready ({status})"),
    }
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
