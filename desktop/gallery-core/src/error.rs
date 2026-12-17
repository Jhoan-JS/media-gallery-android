use thiserror::Error;

/// Errors from vault crypto, key wrapping, and the SQLCipher catalog.
#[derive(Debug, Error)]
pub enum VaultError {
    #[error("vault is already initialized")]
    AlreadyInitialized,
    #[error("vault is not initialized")]
    NotInitialized,
    #[error("incorrect PIN or passphrase")]
    WrongCredentials,
    #[error("vault is locked")]
    Locked,
    #[error("invalid chunk: {0}")]
    InvalidChunk(&'static str),
    #[error("plaintext block exceeds 128 KiB chunk size")]
    ChunkTooLarge,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("catalog error: {0}")]
    Catalog(String),
    #[error("invalid vault metadata: {0}")]
    Metadata(String),
    #[error("thumbnail unavailable")]
    ThumbnailUnavailable,
    #[error("connector error: {message}")]
    Connector { message: String, retryable: bool },
}

impl VaultError {
    pub(crate) fn crypto(err: impl ToString) -> Self {
        Self::Crypto(err.to_string())
    }

    pub(crate) fn catalog(err: impl ToString) -> Self {
        Self::Catalog(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, VaultError>;
