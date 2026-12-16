use thiserror::Error;

/// Soft upper bound for a single IPC payload.
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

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

    #[error("unexpected envelope: {0}")]
    UnexpectedMessage(String),

    #[error("untrusted connector data rejected: {0}")]
    Untrusted(String),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, IpcError>;
