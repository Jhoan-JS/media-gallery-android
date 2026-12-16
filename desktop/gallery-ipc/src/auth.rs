//! Mutual authentication: challenge + per-install shared secret (HMAC-SHA256).
//!
//! Both peers exchange 32-byte nonces and prove knowledge of the install secret.
//! The secret lives in the gallery vault in later phases; smoke tests pass it via
//! env (`GALLERY_IPC_SECRET` hex). Connectors are untrusted until this succeeds.

use crate::error::{IpcError, Result};
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop};

type HmacSha256 = Hmac<Sha256>;

const DOMAIN: &[u8] = b"gallery-ipc-v1-mutual-auth";
const ROLE_GALLERY: &[u8] = b"gallery";
const ROLE_CONNECTOR: &[u8] = b"connector";

/// 32-byte per-install shared secret.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct InstallSecret([u8; 32]);

impl std::fmt::Debug for InstallSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InstallSecret([redacted])")
    }
}

impl InstallSecret {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        Self(bytes)
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn from_hex(s: &str) -> Result<Self> {
        let raw = hex::decode(s.trim()).map_err(|e| IpcError::Other(format!("secret hex: {e}")))?;
        if raw.len() != 32 {
            return Err(IpcError::Other(format!(
                "install secret must be 32 bytes (got {})",
                raw.len()
            )));
        }
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&raw);
        Ok(Self(bytes))
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl PartialEq for InstallSecret {
    fn eq(&self, other: &Self) -> bool {
        // Constant-time-ish compare via HMAC equality path; avoid early exit on length.
        bool_eq(&self.0, &other.0)
    }
}

impl Eq for InstallSecret {}

fn bool_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Fresh 32-byte challenge nonce.
pub fn fresh_challenge() -> [u8; 32] {
    let mut n = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut n);
    n
}

fn mac(
    secret: &InstallSecret,
    gallery_nonce: &[u8; 32],
    connector_nonce: &[u8; 32],
    role: &[u8],
) -> [u8; 32] {
    let mut h = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC key length");
    h.update(DOMAIN);
    h.update(gallery_nonce);
    h.update(connector_nonce);
    h.update(role);
    let out = h.finalize().into_bytes();
    let mut tag = [0u8; 32];
    tag.copy_from_slice(&out);
    tag
}

/// Proof the connector side presents (over gallery then connector nonces).
pub fn connector_proof(
    secret: &InstallSecret,
    gallery_nonce: &[u8; 32],
    connector_nonce: &[u8; 32],
) -> [u8; 32] {
    mac(secret, gallery_nonce, connector_nonce, ROLE_CONNECTOR)
}

/// Proof the gallery side presents.
pub fn gallery_proof(
    secret: &InstallSecret,
    gallery_nonce: &[u8; 32],
    connector_nonce: &[u8; 32],
) -> [u8; 32] {
    mac(secret, gallery_nonce, connector_nonce, ROLE_GALLERY)
}

pub fn verify_connector_proof(
    secret: &InstallSecret,
    gallery_nonce: &[u8; 32],
    connector_nonce: &[u8; 32],
    proof: &[u8],
) -> Result<()> {
    let expected = connector_proof(secret, gallery_nonce, connector_nonce);
    if proof.len() != 32 || !bool_eq(proof, &expected) {
        return Err(IpcError::AuthFailed);
    }
    Ok(())
}

pub fn verify_gallery_proof(
    secret: &InstallSecret,
    gallery_nonce: &[u8; 32],
    connector_nonce: &[u8; 32],
    proof: &[u8],
) -> Result<()> {
    let expected = gallery_proof(secret, gallery_nonce, connector_nonce);
    if proof.len() != 32 || !bool_eq(proof, &expected) {
        return Err(IpcError::AuthFailed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutual_proofs_roundtrip() {
        let secret = InstallSecret::generate();
        let g = fresh_challenge();
        let c = fresh_challenge();
        let cp = connector_proof(&secret, &g, &c);
        let gp = gallery_proof(&secret, &g, &c);
        verify_connector_proof(&secret, &g, &c, &cp).unwrap();
        verify_gallery_proof(&secret, &g, &c, &gp).unwrap();
        assert_ne!(cp, gp);
    }

    #[test]
    fn wrong_secret_fails() {
        let a = InstallSecret::generate();
        let b = InstallSecret::generate();
        let g = fresh_challenge();
        let c = fresh_challenge();
        let proof = connector_proof(&a, &g, &c);
        assert!(matches!(
            verify_connector_proof(&b, &g, &c, &proof),
            Err(IpcError::AuthFailed)
        ));
    }

    #[test]
    fn hex_roundtrip() {
        let s = InstallSecret::generate();
        let again = InstallSecret::from_hex(&s.to_hex()).unwrap();
        assert_eq!(s, again);
    }

    #[test]
    fn bad_hex_length_rejected() {
        assert!(InstallSecret::from_hex("deadbeef").is_err());
    }
}
