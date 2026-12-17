//! Local byte-mode named pipes with cancellable overlapped reads and writes.

use super::Operation;
use crate::error::{IpcError, Result};
use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

const BUFFER_SIZE: u32 = 64 * 1024;

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Keep the event and caller-owned buffers alive until the kernel completes the I/O.
fn transfer(
    handle: HANDLE,
    operation: &Operation,
    start: impl FnOnce(*mut OVERLAPPED) -> i32,
) -> io::Result<u32> {
    operation.wait()?;
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let _event_owner = unsafe { OwnedHandle::from_raw_handle(event as RawHandle) };
    let mut io: OVERLAPPED = unsafe { std::mem::zeroed() };
    io.hEvent = event;
    if start(&mut io) == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            return Err(error);
        }
        let outcome = loop {
            let wait = match operation.wait() {
                Ok(wait) => wait.map_or(INFINITE, |duration| {
                    duration.as_millis().clamp(1, u128::from(INFINITE - 1)) as u32
                }),
                Err(error) => break Err(error),
            };
            match unsafe { WaitForSingleObject(event, wait) } {
                WAIT_OBJECT_0 => break Ok(()),
                WAIT_TIMEOUT => continue,
                _ => break Err(io::Error::last_os_error()),
            }
        };
        if let Err(error) = outcome {
            unsafe {
                CancelIoEx(handle, &io);
                let mut ignored = 0;
                GetOverlappedResult(handle, &io, &mut ignored, 1);
            }
            return Err(error);
        }
    }
    let mut transferred = 0;
    if unsafe { GetOverlappedResult(handle, &io, &mut transferred, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(transferred)
}

pub struct PipeStream {
    handle: OwnedHandle,
}

impl PipeStream {
    pub(super) fn read(&mut self, buf: &mut [u8], operation: &Operation) -> io::Result<usize> {
        let handle = self.handle.as_raw_handle() as HANDLE;
        transfer(handle, operation, |io| unsafe {
            ReadFile(
                handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                ptr::null_mut(),
                io,
            )
        })
        .map(|n| n as usize)
    }

    pub(super) fn write(&mut self, buf: &[u8], operation: &Operation) -> io::Result<usize> {
        let handle = self.handle.as_raw_handle() as HANDLE;
        transfer(handle, operation, |io| unsafe {
            WriteFile(handle, buf.as_ptr(), buf.len() as u32, ptr::null_mut(), io)
        })
        .map(|n| n as usize)
    }
}

pub struct PipeListener {
    name_wide: Vec<u16>,
    current: Option<OwnedHandle>,
}

impl PipeListener {
    pub fn bind(endpoint: &str) -> Result<Self> {
        let name_wide = local_pipe_name(endpoint)?;
        let handle = create_pipe(&name_wide, true)?;
        Ok(Self {
            name_wide,
            current: Some(handle),
        })
    }

    pub fn accept(&mut self) -> Result<PipeStream> {
        loop {
            let handle = match self.current.take() {
                Some(handle) => handle,
                None => create_pipe(&self.name_wide, false)?,
            };
            let raw = handle.as_raw_handle() as HANDLE;
            match transfer(raw, &Operation::default(), |io| unsafe {
                ConnectNamedPipe(raw, io)
            }) {
                Err(error) => match error.raw_os_error().map(|code| code as u32) {
                    Some(ERROR_NO_DATA) => continue, // The client opened and closed before accept.
                    Some(ERROR_PIPE_CONNECTED) => {}
                    _ => return Err(error.into()),
                },
                Ok(_) => {}
            }
            self.current = Some(create_pipe(&self.name_wide, false)?);
            return Ok(PipeStream { handle });
        }
    }
}

fn local_pipe_name(endpoint: &str) -> Result<Vec<u16>> {
    if !endpoint.starts_with(r"\\.\pipe\") || endpoint.contains('\0') {
        return Err(IpcError::Other(
            "Windows IPC requires a local named pipe".into(),
        ));
    }
    Ok(wide_null(endpoint))
}

fn create_pipe(name_wide: &[u16], first: bool) -> Result<OwnedHandle> {
    let mut access = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        access |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let raw = unsafe {
        CreateNamedPipeW(
            name_wide.as_ptr(),
            access,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER_SIZE,
            BUFFER_SIZE,
            0,
            ptr::null(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error().into());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) })
}

pub(super) fn connect(endpoint: &str, operation: &Operation) -> Result<PipeStream> {
    let wide = local_pipe_name(endpoint)?;
    loop {
        let delay = operation.wait().map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("timed out connecting to named pipe {endpoint}"),
                )
            } else {
                error
            }
        })?;
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if raw != INVALID_HANDLE_VALUE {
            let handle = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };
            return Ok(PipeStream { handle });
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.raw_os_error().map(|code| code as u32),
            Some(ERROR_PIPE_BUSY | ERROR_FILE_NOT_FOUND)
        ) {
            return Err(error.into());
        }
        let poll = Duration::from_millis(25);
        std::thread::sleep(delay.map_or(poll, |left| left.min(poll)));
    }
}
