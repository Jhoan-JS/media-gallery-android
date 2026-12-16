//! Windows named-pipe transport (`\\.\pipe\…`).
//!
//! Byte-mode duplex pipes carry the same length-prefixed frames as Unix sockets.

use crate::error::{IpcError, Result};
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;
use windows_sys::Win32::Foundation::{
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const BUFFER_SIZE: u32 = 64 * 1024;
/// Win32 `ERROR_FILE_NOT_FOUND`.
const ERROR_FILE_NOT_FOUND: i32 = 2;

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub struct PipeStream {
    handle: OwnedHandle,
}

impl PipeStream {
    fn from_raw(handle: HANDLE) -> Self {
        Self {
            // SAFETY: handle is a valid open pipe handle we own.
            handle: unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) },
        }
    }

    fn as_win_handle(&self) -> HANDLE {
        self.handle.as_raw_handle() as HANDLE
    }
}

impl Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                self.as_win_handle(),
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut read,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(read as usize)
    }
}

impl Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                self.as_win_handle(),
                buf.as_ptr() as *const _,
                buf.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        let ok = unsafe { FlushFileBuffers(self.as_win_handle()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub struct PipeListener {
    name_wide: Vec<u16>,
    /// Kept so the first instance exists before accept; recreated after each client.
    current: Option<OwnedHandle>,
}

impl PipeListener {
    pub fn bind(endpoint: &str) -> Result<Self> {
        if !endpoint.starts_with(r"\\.\pipe\") {
            return Err(IpcError::Other(format!(
                "Windows IPC endpoint must be a named pipe path (\\\\.\\pipe\\…), got {endpoint}"
            )));
        }
        let name_wide = wide_null(endpoint);
        let handle = create_pipe(&name_wide)?;
        Ok(Self {
            name_wide,
            current: Some(handle),
        })
    }

    pub fn accept(&mut self) -> Result<PipeStream> {
        let handle = match self.current.take() {
            Some(h) => h,
            None => create_pipe(&self.name_wide)?,
        };
        let raw = handle.as_raw_handle() as HANDLE;
        let connected = unsafe { ConnectNamedPipe(raw, ptr::null_mut()) };
        if connected == 0 {
            let err = io::Error::last_os_error();
            let code = err.raw_os_error().unwrap_or(0) as u32;
            if code != ERROR_PIPE_CONNECTED {
                return Err(IpcError::Other(format!("ConnectNamedPipe: {err}")));
            }
        }
        // Next accept needs a fresh pipe instance.
        self.current = Some(create_pipe(&self.name_wide)?);
        Ok(PipeStream { handle })
    }
}

impl Drop for PipeListener {
    fn drop(&mut self) {
        if let Some(h) = self.current.take() {
            let raw = h.as_raw_handle() as HANDLE;
            unsafe {
                let _ = DisconnectNamedPipe(raw);
            }
        }
    }
}

fn create_pipe(name_wide: &[u16]) -> Result<OwnedHandle> {
    let handle = unsafe {
        CreateNamedPipeW(
            name_wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER_SIZE,
            BUFFER_SIZE,
            0,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(IpcError::Other(format!(
            "CreateNamedPipeW: {}",
            io::Error::last_os_error()
        )));
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) })
}

pub fn connect(endpoint: &str) -> Result<PipeStream> {
    let wide = wide_null(endpoint);
    // Retry while the server recreates the pipe instance / starts up.
    for _ in 0..50 {
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            return Ok(PipeStream::from_raw(handle));
        }
        let err = io::Error::last_os_error();
        let code = err.raw_os_error().unwrap_or(0);
        if code == ERROR_PIPE_BUSY as i32 {
            let waited = unsafe { WaitNamedPipeW(wide.as_ptr(), 1000) };
            if waited == 0 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            continue;
        }
        if code == ERROR_FILE_NOT_FOUND {
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        }
        return Err(IpcError::Other(format!("CreateFileW pipe: {err}")));
    }
    Err(IpcError::Other(format!(
        "timed out connecting to named pipe {endpoint}"
    )))
}
