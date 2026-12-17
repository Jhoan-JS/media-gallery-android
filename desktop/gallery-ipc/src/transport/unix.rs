use super::Operation;
use crate::error::Result;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct UnixIpcStream(UnixStream);

impl UnixIpcStream {
    pub(super) fn read(&mut self, buf: &mut [u8], operation: &Operation) -> io::Result<usize> {
        loop {
            self.0.set_read_timeout(wait(operation)?)?;
            match self.0.read(buf) {
                Err(error) if timed_out(&error) => continue,
                result => return result,
            }
        }
    }

    pub(super) fn write(&mut self, buf: &[u8], operation: &Operation) -> io::Result<usize> {
        loop {
            self.0.set_write_timeout(wait(operation)?)?;
            match self.0.write(buf) {
                Err(error) if timed_out(&error) => continue,
                result => return result,
            }
        }
    }
}

fn wait(operation: &Operation) -> io::Result<Option<Duration>> {
    Ok(operation
        .wait()?
        .map(|delay| delay.max(Duration::from_millis(1))))
}

fn timed_out(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

pub struct UnixIpcListener {
    listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
}

impl UnixIpcListener {
    pub fn bind(endpoint: &str) -> Result<Self> {
        let path = Path::new(endpoint);
        if let Some(parent) = path.parent().filter(|path| !path.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let listener = match UnixListener::bind(path) {
            Ok(listener) => listener,
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                let meta = std::fs::symlink_metadata(path)?;
                if !meta.file_type().is_socket()
                    || !matches!(connect_once(path), Err(ref e) if e.kind() == io::ErrorKind::ConnectionRefused)
                    || identity(&std::fs::symlink_metadata(path)?) != identity(&meta)
                {
                    return Err(error.into());
                }
                std::fs::remove_file(path)?;
                UnixListener::bind(path)?
            }
            Err(error) => return Err(error.into()),
        };
        let meta = std::fs::symlink_metadata(path)?;
        let listener = Self {
            listener,
            path: path.to_owned(),
            identity: identity(&meta),
        };
        std::fs::set_permissions(&listener.path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    pub fn accept(&mut self) -> Result<UnixIpcStream> {
        let (stream, _) = self.listener.accept()?;
        Ok(UnixIpcStream(stream))
    }
}

impl Drop for UnixIpcListener {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path).is_ok_and(|meta| identity(&meta) == self.identity)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

pub(super) fn connect(endpoint: &str, operation: &Operation) -> Result<UnixIpcStream> {
    loop {
        let delay = operation.wait()?;
        match connect_once(Path::new(endpoint)) {
            Ok(stream) => return Ok(UnixIpcStream(stream)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                let poll = Duration::from_millis(25);
                std::thread::sleep(delay.map_or(poll, |left| left.min(poll)));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn connect_once(path: &Path) -> io::Result<UnixStream> {
    UnixStream::connect(path)
}

#[cfg(target_os = "linux")]
fn connect_once(path: &Path) -> io::Result<UnixStream> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    // A blocking AF_UNIX connect can queue indefinitely behind a full listener backlog.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() || bytes.len() >= address.sun_path.len() || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid local socket path",
        ));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (destination, &byte) in address.sun_path.iter_mut().zip(bytes) {
        *destination = byte as libc::c_char;
    }
    let len = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
    let socket = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if socket < 0 {
        return Err(io::Error::last_os_error());
    }
    let socket = unsafe { OwnedFd::from_raw_fd(socket) };
    if unsafe {
        libc::connect(
            socket.as_raw_fd(),
            (&address as *const libc::sockaddr_un).cast(),
            len as libc::socklen_t,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let stream = UnixStream::from(socket);
    stream.set_nonblocking(false)?;
    Ok(stream)
}
