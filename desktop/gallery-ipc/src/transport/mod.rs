//! Local IPC transport: Unix domain sockets (Linux) and named pipes (Windows).
//!
//! No TCP / localhost sockets — gallery stays off the network stack.

use crate::error::Result;
use std::env;
use std::io::{Read, Write};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

/// Default endpoint when `GALLERY_IPC_ENDPOINT` is unset.
///
/// - Windows: `\\.\pipe\gallery-lite`
/// - Linux / Unix: `/tmp/gallery-lite.sock`
///
/// Daily use should not require setting the env var. CI / smoke may override.
pub fn default_endpoint() -> String {
    if let Ok(ep) = env::var("GALLERY_IPC_ENDPOINT") {
        if !ep.is_empty() {
            return ep;
        }
    }
    #[cfg(unix)]
    {
        "/tmp/gallery-lite.sock".to_string()
    }
    #[cfg(windows)]
    {
        r"\\.\pipe\gallery-lite".to_string()
    }
}

/// Bidirectional byte stream over the platform local IPC.
pub struct IpcStream {
    #[cfg(unix)]
    inner: unix::UnixIpcStream,
    #[cfg(windows)]
    inner: windows::PipeStream,
}

impl Read for IpcStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for IpcStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Listener that accepts one gallery↔connector session at a time (smoke / v1).
pub struct IpcListener {
    #[cfg(unix)]
    inner: unix::UnixIpcListener,
    #[cfg(windows)]
    inner: windows::PipeListener,
    endpoint: String,
}

impl IpcListener {
    pub fn bind(endpoint: &str) -> Result<Self> {
        #[cfg(unix)]
        {
            Ok(Self {
                inner: unix::UnixIpcListener::bind(endpoint)?,
                endpoint: endpoint.to_string(),
            })
        }
        #[cfg(windows)]
        {
            Ok(Self {
                inner: windows::PipeListener::bind(endpoint)?,
                endpoint: endpoint.to_string(),
            })
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn accept(&mut self) -> Result<IpcStream> {
        #[cfg(unix)]
        {
            Ok(IpcStream {
                inner: self.inner.accept()?,
            })
        }
        #[cfg(windows)]
        {
            Ok(IpcStream {
                inner: self.inner.accept()?,
            })
        }
    }
}

impl Drop for IpcListener {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.endpoint);
        }
    }
}

/// Connect to a connector (gallery side) or reconnect after auth failure tests.
pub fn connect(endpoint: &str) -> Result<IpcStream> {
    #[cfg(unix)]
    {
        Ok(IpcStream {
            inner: unix::connect(endpoint)?,
        })
    }
    #[cfg(windows)]
    {
        Ok(IpcStream {
            inner: windows::connect(endpoint)?,
        })
    }
}

/// Resolve endpoint; empty string → default.
pub fn resolve_endpoint(endpoint: Option<&str>) -> String {
    match endpoint {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => default_endpoint(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_endpoint_is_stable_daily_path() {
        // Ensure CI does not inherit a leftover override from the parent process.
        let prev = env::var("GALLERY_IPC_ENDPOINT").ok();
        env::remove_var("GALLERY_IPC_ENDPOINT");
        let ep = default_endpoint();
        #[cfg(unix)]
        assert_eq!(ep, "/tmp/gallery-lite.sock");
        #[cfg(windows)]
        assert_eq!(ep, r"\\.\pipe\gallery-lite");
        match prev {
            Some(v) => env::set_var("GALLERY_IPC_ENDPOINT", v),
            None => env::remove_var("GALLERY_IPC_ENDPOINT"),
        }
    }
}

