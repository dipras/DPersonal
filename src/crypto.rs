//! Argon2id (password), HKDF (subkeys), AES-256-GCM (data).

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, bail, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

/// 256-bit key, zeroed on drop.
pub type Key = Zeroizing<[u8; 32]>;

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    OsRng.fill_bytes(&mut b);
    b
}

/// Random 128-bit hex id.
pub fn random_id() -> String {
    hex::encode(random::<16>())
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct KdfParams {
    pub alg: String,
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
    pub salt: String,
}

impl KdfParams {
    pub fn new_default() -> Self {
        Self {
            alg: "argon2id".into(),
            m_kib: 64 * 1024,
            t: 3,
            p: 1,
            salt: hex::encode(random::<16>()),
        }
    }
}

pub fn derive_kek(password: &str, p: &KdfParams) -> Result<Key> {
    if p.alg != "argon2id" {
        bail!("unknown KDF: {}", p.alg);
    }
    let salt = hex::decode(&p.salt)?;
    let params = Params::new(p.m_kib, p.t, p.p, Some(32)).map_err(|e| anyhow!("argon2 params: {e}"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out: Key = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(password.as_bytes(), &salt, &mut out[..])
        .map_err(|e| anyhow!("argon2: {e}"))?;
    Ok(out)
}

pub fn subkey(master: &[u8; 32], info: &[u8]) -> Key {
    let hk = Hkdf::<Sha256>::new(None, master);
    let mut out: Key = Zeroizing::new([0u8; 32]);
    hk.expand(info, &mut out[..]).expect("valid HKDF length");
    out
}

fn cipher(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new_from_slice(key).expect("32-byte key")
}

/// Output: nonce(12) || ciphertext || tag(16).
pub fn seal(key: &[u8; 32], aad: &[u8], pt: &[u8]) -> Vec<u8> {
    let nonce = random::<12>();
    let ct = cipher(key)
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: pt, aad })
        .expect("AES-GCM encrypt");
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

pub fn open(key: &[u8; 32], aad: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 12 + 16 {
        bail!("ciphertext too short");
    }
    let (n, ct) = data.split_at(12);
    cipher(key)
        .decrypt(Nonce::from_slice(n), Payload { msg: ct, aad })
        .map_err(|_| anyhow!("decryption failed"))
}
