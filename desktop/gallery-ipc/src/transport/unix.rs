use crate::error::{IpcError, Result};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

pub struct UnixIpcStream(UnixStream);

impl Read for UnixIpcStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for UnixIpcStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

pub struct UnixIpcListener(UnixListener);

impl UnixIpcListener {
    pub fn bind(endpoint: &str) -> Result<Self> {
        let path = Path::new(endpoint);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        let listener = UnixListener::bind(path).map_err(|e| {
            IpcError::Other(format!("bind UDS {endpoint}: {e}"))
        })?;
        Ok(Self(listener))
    }

    pub fn accept(&mut self) -> Result<UnixIpcStream> {
        let (stream, _) = self.0.accept().map_err(|e| {
            IpcError::Other(format!("accept UDS: {e}"))
        })?;
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        Ok(UnixIpcStream(stream))
    }
}

pub fn connect(endpoint: &str) -> Result<UnixIpcStream> {
    let stream = UnixStream::connect(endpoint).map_err(|e| {
        IpcError::Other(format!("connect UDS {endpoint}: {e}"))
    })?;
    Ok(UnixIpcStream(stream))
}
