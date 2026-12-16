//! Key derivation and AES-256-GCM chunk crypto.
//!
//! Matches Android Lite semantics where practical:
//! - Chunk size [`crate::CHUNK_BYTES`] (128 KiB)
//! - AES-256-GCM with 12-byte nonce prefix and UTF-8 chunk id as AAD
//! - Random 32-byte master key, never stored in plaintext

mod chunk;
mod keys;

pub use chunk::{decrypt_chunk, encrypt_chunk, NONCE_LEN, TAG_LEN};
pub use keys::{
    unwrap_master_key, wrap_master_key_argon2id, wrap_master_key_pbkdf2, KdfKind, MasterKey,
    WrapParams, WrappedKey, ARGON2_M_KIB, ARGON2_P, ARGON2_T, PBKDF2_PIN_ITERS,
    PBKDF2_STRICT_ITERS,
};
