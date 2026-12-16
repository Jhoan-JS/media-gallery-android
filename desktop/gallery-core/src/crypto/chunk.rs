//! AES-256-GCM chunk seal/open with AAD = chunk id (Android `ChunkCipher` parity).

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;

use super::MasterKey;
use crate::error::{Result, VaultError};
use crate::CHUNK_BYTES;

pub const NONCE_LEN: usize = 12;
/// GCM authentication tag length in bytes.
pub const TAG_LEN: usize = 16;
/// Minimum sealed blob: nonce + tag (empty plaintext).
pub const MIN_SEALED_LEN: usize = NONCE_LEN + TAG_LEN;

/// Encrypt a plaintext block. `plain` must be ≤ 128 KiB.
///
/// Output layout: `nonce (12) || ciphertext || tag (16)`.
pub fn encrypt_chunk(key: &MasterKey, chunk_id: &str, plain: &[u8]) -> Result<Vec<u8>> {
    if plain.len() > CHUNK_BYTES as usize {
        return Err(VaultError::ChunkTooLarge);
    }
    let cipher = Aes256Gcm::new_from_slice(key.as_bytes()).map_err(VaultError::crypto)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let sealed = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plain,
                aad: chunk_id.as_bytes(),
            },
        )
        .map_err(VaultError::crypto)?;
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Decrypt a sealed chunk entirely in RAM. Never touches the filesystem.
pub fn decrypt_chunk(key: &MasterKey, chunk_id: &str, sealed: &[u8]) -> Result<Vec<u8>> {
    if sealed.len() < MIN_SEALED_LEN {
        return Err(VaultError::InvalidChunk("truncated encrypted chunk"));
    }
    if sealed.len() > CHUNK_BYTES as usize + MIN_SEALED_LEN {
        return Err(VaultError::InvalidChunk("encrypted chunk too large"));
    }
    let cipher = Aes256Gcm::new_from_slice(key.as_bytes()).map_err(VaultError::crypto)?;
    let (nonce_bytes, ciphertext) = sealed.split_at(NONCE_LEN);
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad: chunk_id.as_bytes(),
            },
        )
        .map_err(|_| VaultError::InvalidChunk("GCM authentication failed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::MasterKey;

    #[test]
    fn roundtrip_and_aad_bind() {
        let key = MasterKey::random();
        let plain = b"hello vault chunk";
        let sealed = encrypt_chunk(&key, "media/1/0", plain).unwrap();
        assert_eq!(
            decrypt_chunk(&key, "media/1/0", &sealed).unwrap(),
            plain
        );
        assert!(decrypt_chunk(&key, "media/1/1", &sealed).is_err());
    }

    #[test]
    fn rejects_oversized_plaintext() {
        let key = MasterKey::random();
        let plain = vec![0u8; CHUNK_BYTES as usize + 1];
        assert!(matches!(
            encrypt_chunk(&key, "x", &plain),
            Err(VaultError::ChunkTooLarge)
        ));
    }
}
