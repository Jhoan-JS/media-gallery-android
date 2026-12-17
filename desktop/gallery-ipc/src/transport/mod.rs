//! Local IPC transport: Unix domain sockets (Linux) and named pipes (Windows).
//!
//! No TCP / localhost sockets — gallery stays off the network stack.

use crate::error::Result;
use std::env;
use std::io::{self, Read, Write};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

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

pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(crate) struct Operation {
    pub deadline: Option<Instant>,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Operation {
    /// Limit waits to a short interval only when cancellation must be observed.
    fn wait(&self) -> io::Result<Option<Duration>> {
        if self
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            // Interrupted would be retried by std::io::Read::read_exact.
            return Err(io::Error::other("IPC operation cancelled"));
        }
        let remaining = self
            .deadline
            .map(|end| {
                end.checked_duration_since(Instant::now())
                    .filter(|left| !left.is_zero())
                    .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "IPC deadline expired"))
            })
            .transpose()?;
        let poll = Duration::from_millis(50);
        Ok(if self.cancel.is_some() {
            Some(remaining.map_or(poll, |left| left.min(poll)))
        } else {
            remaining
        })
    }
}

/// Bidirectional byte stream over the platform local IPC.
pub struct IpcStream {
    operation: Operation,
    #[cfg(unix)]
    inner: unix::UnixIpcStream,
    #[cfg(windows)]
    inner: windows::PipeStream,
}

impl IpcStream {
    pub(crate) fn set_deadline(&mut self, deadline: Instant) {
        self.operation.deadline = Some(deadline);
    }
}

impl Read for IpcStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf, &self.operation)
    }
}

impl Write for IpcStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf, &self.operation)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Listener that accepts local gallery↔connector sessions.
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
                operation: Operation::default(),
            })
        }
        #[cfg(windows)]
        {
            Ok(IpcStream {
                inner: self.inner.accept()?,
                operation: Operation::default(),
            })
        }
    }
}

/// Connect to a connector (gallery side) or reconnect after auth failure tests.
pub fn connect(endpoint: &str) -> Result<IpcStream> {
    connect_until(endpoint, Instant::now() + OPEN_TIMEOUT, None)
}

pub(crate) fn connect_until(
    endpoint: &str,
    deadline: Instant,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<IpcStream> {
    let operation = Operation {
        deadline: Some(deadline),
        cancel,
    };
    #[cfg(unix)]
    let inner = unix::connect(endpoint, &operation)?;
    #[cfg(windows)]
    let inner = windows::connect(endpoint, &operation)?;
    Ok(IpcStream { inner, operation })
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
