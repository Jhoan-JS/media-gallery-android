//! Passphrase / PIN wrapping of a random AES-256 master key.
//!
//! - PIN unlock: PBKDF2-HMAC-SHA256 (Android `PinHash` uses 210_000 for verification;
//!   wrapping uses the same or the strict iteration count when creating a vault).
//! - Strict / passphrase unlock: Argon2id (preferred) or PBKDF2 ≥ 600_000.

use argon2::{Algorithm, Argon2, Params, Version};
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::{Result, VaultError};

/// Android `PinHash` PBKDF2 iteration count (PIN verification parity).
pub const PBKDF2_PIN_ITERS: u32 = 210_000;
/// Plan minimum for strict passphrase PBKDF2 wrapping.
pub const PBKDF2_STRICT_ITERS: u32 = 600_000;

/// Argon2id memory cost (KiB). ~64 MiB — workable on typical PCs.
pub const ARGON2_M_KIB: u32 = 64 * 1024;
pub const ARGON2_T: u32 = 3;
pub const ARGON2_P: u32 = 1;

const SALT_LEN: usize = 16;
const KEY_LEN: usize = 32;
/// AES-GCM wrap of master key: 12 nonce + 32 plaintext + 16 tag.
const WRAPPED_BLOB_LEN: usize = 12 + KEY_LEN + 16;

/// Random 32-byte vault master key (AES-256 + SQLCipher).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MasterKey([u8; KEY_LEN]);

impl MasterKey {
    pub fn random() -> Self {
        let mut bytes = [0u8; KEY_LEN];
        rand::thread_rng().fill_bytes(&mut bytes);
        Self(bytes)
    }

    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    /// SQLCipher `PRAGMA key` expects a hex-encoded raw key (`x'…'`).
    pub fn sqlcipher_hex(&self) -> String {
        hex::encode(self.0)
    }
}

/// How the KEK was derived to wrap the master key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KdfKind {
    /// PIN path (PBKDF2-HMAC-SHA256).
    Pbkdf2Pin,
    /// Strict passphrase PBKDF2 (≥ 600k iters).
    Pbkdf2Strict,
    /// Preferred strict passphrase KDF.
    Argon2id,
}

/// On-disk wrapped master key (salt + KDF params + AES-GCM blob). No plaintext key material.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WrappedKey {
    pub kdf: KdfKind,
    pub salt_hex: String,
    /// PBKDF2 iterations, or Argon2 time cost.
    pub params: WrapParams,
    /// Hex of `nonce || ciphertext || tag` sealing the master key under the KEK.
    pub wrapped_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WrapParams {
    Pbkdf2 { iterations: u32 },
    Argon2id {
        m_kib: u32,
        t: u32,
        p: u32,
    },
}

fn derive_pbkdf2(secret: &[u8], salt: &[u8], iterations: u32) -> Result<[u8; KEY_LEN]> {
    let mut out = [0u8; KEY_LEN];
    pbkdf2::<Hmac<Sha256>>(secret, salt, iterations, &mut out)
        .map_err(VaultError::crypto)?;
    Ok(out)
}

fn derive_argon2id(secret: &[u8], salt: &[u8], m_kib: u32, t: u32, p: u32) -> Result<[u8; KEY_LEN]> {
    let params = Params::new(m_kib, t, p, Some(KEY_LEN)).map_err(VaultError::crypto)?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; KEY_LEN];
    argon
        .hash_password_into(secret, salt, &mut out)
        .map_err(VaultError::crypto)?;
    Ok(out)
}

fn seal_master(kek: &[u8; KEY_LEN], master: &MasterKey) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};

    let cipher = Aes256Gcm::new_from_slice(kek).map_err(VaultError::crypto)?;
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let sealed = cipher
        .encrypt(Nonce::from_slice(&nonce), master.as_bytes().as_slice())
        .map_err(VaultError::crypto)?;
    let mut out = Vec::with_capacity(WRAPPED_BLOB_LEN);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn open_master(kek: &[u8; KEY_LEN], wrapped: &[u8]) -> Result<MasterKey> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};

    if wrapped.len() != WRAPPED_BLOB_LEN {
        return Err(VaultError::WrongCredentials);
    }
    let cipher = Aes256Gcm::new_from_slice(kek).map_err(VaultError::crypto)?;
    let (nonce, ct) = wrapped.split_at(12);
    let plain = cipher
        .decrypt(Nonce::from_slice(nonce), ct)
        .map_err(|_| VaultError::WrongCredentials)?;
    if plain.len() != KEY_LEN {
        return Err(VaultError::WrongCredentials);
    }
    let mut bytes = [0u8; KEY_LEN];
    bytes.copy_from_slice(&plain);
    Ok(MasterKey::from_bytes(bytes))
}

fn random_salt() -> [u8; SALT_LEN] {
    let mut salt = [0u8; SALT_LEN];
    rand::thread_rng().fill_bytes(&mut salt);
    salt
}

/// Wrap `master` with a KEK derived from `secret` via PBKDF2-HMAC-SHA256.
pub fn wrap_master_key_pbkdf2(
    master: &MasterKey,
    secret: &[u8],
    kind: KdfKind,
) -> Result<WrappedKey> {
    let iterations = match kind {
        KdfKind::Pbkdf2Pin => PBKDF2_PIN_ITERS,
        KdfKind::Pbkdf2Strict => PBKDF2_STRICT_ITERS,
        KdfKind::Argon2id => {
            return Err(VaultError::Crypto(
                "use wrap_master_key_argon2id for Argon2id".into(),
            ))
        }
    };
    let salt = random_salt();
    let mut kek = derive_pbkdf2(secret, &salt, iterations)?;
    let wrapped = seal_master(&kek, master);
    kek.zeroize();
    let wrapped = wrapped?;
    Ok(WrappedKey {
        kdf: kind,
        salt_hex: hex::encode(salt),
        params: WrapParams::Pbkdf2 { iterations },
        wrapped_hex: hex::encode(wrapped),
    })
}

/// Wrap `master` with Argon2id (preferred passphrase / strict-mode path).
pub fn wrap_master_key_argon2id(master: &MasterKey, secret: &[u8]) -> Result<WrappedKey> {
    let salt = random_salt();
    let mut kek = derive_argon2id(secret, &salt, ARGON2_M_KIB, ARGON2_T, ARGON2_P)?;
    let wrapped = seal_master(&kek, master);
    kek.zeroize();
    let wrapped = wrapped?;
    Ok(WrappedKey {
        kdf: KdfKind::Argon2id,
        salt_hex: hex::encode(salt),
        params: WrapParams::Argon2id {
            m_kib: ARGON2_M_KIB,
            t: ARGON2_T,
            p: ARGON2_P,
        },
        wrapped_hex: hex::encode(wrapped),
    })
}

/// Unwrap the master key; wrong secret → [`VaultError::WrongCredentials`].
pub fn unwrap_master_key(wrapped: &WrappedKey, secret: &[u8]) -> Result<MasterKey> {
    let salt = hex::decode(&wrapped.salt_hex).map_err(VaultError::crypto)?;
    if salt.len() != SALT_LEN {
        return Err(VaultError::Metadata("invalid wrap salt length".into()));
    }
    let blob = hex::decode(&wrapped.wrapped_hex).map_err(VaultError::crypto)?;

    let mut kek = match (&wrapped.kdf, &wrapped.params) {
        (KdfKind::Pbkdf2Pin | KdfKind::Pbkdf2Strict, WrapParams::Pbkdf2 { iterations }) => {
            derive_pbkdf2(secret, &salt, *iterations)?
        }
        (
            KdfKind::Argon2id,
            WrapParams::Argon2id { m_kib, t, p },
        ) => derive_argon2id(secret, &salt, *m_kib, *t, *p)?,
        _ => {
            return Err(VaultError::Metadata(
                "KDF kind does not match stored params".into(),
            ))
        }
    };

    let master = open_master(&kek, &blob);
    kek.zeroize();
    master
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_pin_roundtrip_and_wrong_pin() {
        let master = MasterKey::random();
        let wrapped = wrap_master_key_pbkdf2(&master, b"1234", KdfKind::Pbkdf2Pin).unwrap();
        let opened = unwrap_master_key(&wrapped, b"1234").unwrap();
        assert_eq!(opened.as_bytes(), master.as_bytes());
        assert!(matches!(
            unwrap_master_key(&wrapped, b"9999"),
            Err(VaultError::WrongCredentials)
        ));
    }

    #[test]
    fn argon2id_roundtrip_and_wrong_passphrase() {
        let master = MasterKey::random();
        let wrapped = wrap_master_key_argon2id(&master, b"correct horse battery").unwrap();
        let opened = unwrap_master_key(&wrapped, b"correct horse battery").unwrap();
        assert_eq!(opened.as_bytes(), master.as_bytes());
        assert!(matches!(
            unwrap_master_key(&wrapped, b"wrong"),
            Err(VaultError::WrongCredentials)
        ));
    }
}
