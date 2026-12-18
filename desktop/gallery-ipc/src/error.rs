use thiserror::Error;

/// Hard upper bound for a single IPC payload (reject / never allocate beyond this).
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

/// Preferred wire budget for framed JSON+hex responses (~1 MiB).
///
/// Hex encoding doubles binary payloads, so protocol-2 1 MiB ranges do not fit.
/// Gallery and connectors should keep binary range bodies ≤ [`max_ipc_binary_bytes`].
pub const PREFERRED_MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Max plaintext bytes that fit hex-encoded under [`PREFERRED_MAX_FRAME_BYTES`]
/// (JSON envelope headroom reserved). Always ≥ Android Lite `CHUNK_BYTES` (128 KiB).
pub fn max_ipc_binary_bytes() -> usize {
    const JSON_HEADROOM: usize = 4096;
    (PREFERRED_MAX_FRAME_BYTES / 2).saturating_sub(JSON_HEADROOM)
}

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("frame exceeds MAX_FRAME_BYTES ({MAX_FRAME_BYTES})")]
    FrameTooLarge,

    #[error("incomplete frame")]
    Incomplete,

    #[error("invalid frame / JSON payload: {0}")]
    BadPayload(String),

    #[error("protocol mismatch: peer={peer}, local={local}")]
    ProtocolMismatch { peer: u32, local: u32 },

    #[error("authentication failed")]
    AuthFailed,

    #[error("not authenticated")]
    NotAuthenticated,

    #[error("thumbnail unavailable")]
    ThumbnailUnavailable,

    #[error("dialog has no verified route")]
    DialogUnavailable,

    #[error("connector source unavailable")]
    SourceUnavailable,

    #[error("unexpected envelope: {0}")]
    UnexpectedMessage(String),

    #[error("untrusted connector data rejected: {0}")]
    Untrusted(String),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Other(String),
}

impl IpcError {
    /// Errors for which reconnecting to the same endpoint can recover.
    pub fn is_retryable_transport(&self) -> bool {
        use std::io::ErrorKind::*;
        match self {
            Self::Incomplete | Self::SourceUnavailable => true,
            Self::Io(error) => matches!(
                error.kind(),
                BrokenPipe
                    | ConnectionAborted
                    | ConnectionRefused
                    | ConnectionReset
                    | NotConnected
                    | NotFound
                    | TimedOut
                    | UnexpectedEof
            ),
            _ => false,
        }
    }
}

pub type Result<T> = std::result::Result<T, IpcError>;
