//! Encrypted object file (.bin), chunked for random access.
//!
//! Header (32 B): "DPVO" | version u8 | 3 reserved | chunk_size u32 LE | plain_len u64 LE | nonce_prefix 8 | 4 reserved
//! Chunk i: ciphertext (<= chunk_size) || GCM tag (16)
//! Nonce = nonce_prefix || i (u32 BE). AAD = header || i (u64 LE) || is_last.
//! Key = HKDF(master, "dpv-obj-v1:<id>").
//!
//! Without a key (public library) objects are stored as plain files, same paths.

use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::crypto;

const MAGIC: &[u8; 4] = b"DPVO";
const VERSION: u8 = 1;
const HEADER_LEN: u64 = 32;
const TAG_LEN: u64 = 16;
pub const CHUNK_SIZE: u32 = 1 << 20;
const MAX_CHUNK: u32 = 64 << 20;

#[derive(Clone, Copy, Debug)]
struct Header {
    chunk_size: u32,
    plain_len: u64,
    nonce_prefix: [u8; 8],
}

impl Header {
    fn to_bytes(self) -> [u8; 32] {
        let mut b = [0u8; 32];
        b[0..4].copy_from_slice(MAGIC);
        b[4] = VERSION;
        b[8..12].copy_from_slice(&self.chunk_size.to_le_bytes());
        b[12..20].copy_from_slice(&self.plain_len.to_le_bytes());
        b[20..28].copy_from_slice(&self.nonce_prefix);
        b
    }

    fn parse(b: &[u8; 32]) -> Result<Self> {
        if b[0..4] != MAGIC[..] {
            bail!("not a vault object");
        }
        if b[4] != VERSION {
            bail!("unsupported object version {}", b[4]);
        }
        let chunk_size = u32::from_le_bytes(b[8..12].try_into().unwrap());
        if chunk_size == 0 || chunk_size > MAX_CHUNK {
            bail!("corrupt object header");
        }
        let plain_len = u64::from_le_bytes(b[12..20].try_into().unwrap());
        let mut nonce_prefix = [0u8; 8];
        nonce_prefix.copy_from_slice(&b[20..28]);
        Ok(Self { chunk_size, plain_len, nonce_prefix })
    }

    fn chunk_count(&self) -> u64 {
        if self.plain_len == 0 {
            1
        } else {
            self.plain_len.div_ceil(self.chunk_size as u64)
        }
    }

    fn chunk_len(&self, i: u64) -> usize {
        let cs = self.chunk_size as u64;
        self.plain_len.saturating_sub(i * cs).min(cs) as usize
    }

    fn chunk_offset(&self, i: u64) -> u64 {
        HEADER_LEN + i * (self.chunk_size as u64 + TAG_LEN)
    }
}

fn nonce(prefix: &[u8; 8], i: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(prefix);
    n[8..].copy_from_slice(&(i as u32).to_be_bytes());
    n
}

fn aad(hb: &[u8; 32], i: u64, last: bool) -> [u8; 41] {
    let mut a = [0u8; 41];
    a[..32].copy_from_slice(hb);
    a[32..40].copy_from_slice(&i.to_le_bytes());
    a[40] = last as u8;
    a
}

fn cipher_for(master: &[u8; 32], id: &str) -> Aes256Gcm {
    let k = crypto::subkey(master, format!("dpv-obj-v1:{id}").as_bytes());
    Aes256Gcm::new_from_slice(&k[..]).expect("32-byte key")
}

/// Store `len` bytes from `src` into `dst` (via temp file + rename), encrypted when `master` is set.
/// Returns plaintext SHA-256.
pub fn encrypt_to<R: Read>(master: Option<&[u8; 32]>, id: &str, src: R, len: u64, dst: &Path) -> Result<[u8; 32]> {
    if let Some(dir) = dst.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = dst.with_extension("part");
    let written = match master {
        Some(m) => write_object(m, id, src, len, &tmp),
        None => write_plain(src, len, &tmp),
    };
    let res = written.and_then(|h| {
        fs::rename(&tmp, dst)?;
        Ok(h)
    });
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn write_plain<R: Read>(mut src: R, len: u64, tmp: &Path) -> Result<[u8; 32]> {
    let mut out = BufWriter::with_capacity(1 << 20, File::create(tmp)?);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE as usize];
    let mut left = len;
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        src.read_exact(&mut buf[..n]).context("source file changed or unreadable")?;
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        left -= n as u64;
    }
    let f = out.into_inner().map_err(|e| e.into_error())?;
    f.sync_all()?;
    let mut h = [0u8; 32];
    h.copy_from_slice(&hasher.finalize());
    Ok(h)
}

fn write_object<R: Read>(master: &[u8; 32], id: &str, mut src: R, len: u64, tmp: &Path) -> Result<[u8; 32]> {
    let cipher = cipher_for(master, id);
    let header = Header { chunk_size: CHUNK_SIZE, plain_len: len, nonce_prefix: crypto::random::<8>() };
    let hb = header.to_bytes();
    let mut out = BufWriter::with_capacity(1 << 20, File::create(tmp)?);
    out.write_all(&hb)?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE as usize];
    let n = header.chunk_count();
    for i in 0..n {
        let chunk = &mut buf[..header.chunk_len(i)];
        src.read_exact(chunk).context("source file changed or unreadable")?;
        hasher.update(&*chunk);
        let tag = cipher
            .encrypt_in_place_detached(
                Nonce::from_slice(&nonce(&header.nonce_prefix, i)),
                &aad(&hb, i, i + 1 == n),
                chunk,
            )
            .map_err(|_| anyhow!("encryption failed"))?;
        out.write_all(chunk)?;
        out.write_all(&tag)?;
    }
    let f = out.into_inner().map_err(|e| e.into_error())?;
    f.sync_all()?;

    let mut h = [0u8; 32];
    h.copy_from_slice(&hasher.finalize());
    Ok(h)
}

pub struct ObjectReader {
    file: File,
    header: Header,
    /// None for plain objects.
    cipher: Option<(Aes256Gcm, [u8; 32])>,
}

impl ObjectReader {
    pub fn open(master: Option<&[u8; 32]>, id: &str, path: &Path) -> Result<Self> {
        let mut file = File::open(path).with_context(|| format!("object {id} not found"))?;
        let Some(master) = master else {
            let len = file.metadata()?.len();
            let header = Header { chunk_size: CHUNK_SIZE, plain_len: len, nonce_prefix: [0; 8] };
            return Ok(Self { file, header, cipher: None });
        };
        let mut hb = [0u8; 32];
        file.read_exact(&mut hb).context("truncated object")?;
        let header = Header::parse(&hb)?;
        Ok(Self { file, header, cipher: Some((cipher_for(master, id), hb)) })
    }

    pub fn len(&self) -> u64 {
        self.header.plain_len
    }

    pub fn chunk_size(&self) -> u64 {
        self.header.chunk_size as u64
    }

    pub fn chunk_count(&self) -> u64 {
        self.header.chunk_count()
    }

    pub fn read_chunk(&mut self, i: u64) -> Result<Vec<u8>> {
        let n = self.header.chunk_count();
        if i >= n {
            bail!("chunk out of range");
        }
        let l = self.header.chunk_len(i);
        let Some((cipher, hb)) = &self.cipher else {
            self.file.seek(SeekFrom::Start(i * self.header.chunk_size as u64))?;
            let mut data = vec![0u8; l];
            self.file.read_exact(&mut data).context("truncated file")?;
            return Ok(data);
        };
        self.file.seek(SeekFrom::Start(self.header.chunk_offset(i)))?;
        let mut data = vec![0u8; l + TAG_LEN as usize];
        self.file.read_exact(&mut data).context("truncated object")?;
        let (body, tag) = data.split_at_mut(l);
        cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&nonce(&self.header.nonce_prefix, i)),
                &aad(hb, i, i + 1 == n),
                body,
                Tag::from_slice(tag),
            )
            .map_err(|_| anyhow!("object corrupted or tampered (chunk {i})"))?;
        data.truncate(l);
        Ok(data)
    }
}

/// Decrypt a whole object into memory (images/thumbnails, not videos).
pub fn read_all(master: Option<&[u8; 32]>, id: &str, path: &Path) -> Result<Vec<u8>> {
    let mut r = ObjectReader::open(master, id, path)?;
    let mut out = Vec::with_capacity(r.len() as usize);
    for i in 0..r.chunk_count() {
        out.extend_from_slice(&r.read_chunk(i)?);
    }
    Ok(out)
}

/// Decrypt a whole object and return its plaintext SHA-256.
#[cfg(test)]
pub fn hash_object(master: Option<&[u8; 32]>, id: &str, path: &Path) -> Result<[u8; 32]> {
    hash_object_progress(master, id, path, |_| {})
}

/// Like `hash_object`, reporting plaintext bytes processed so far.
pub fn hash_object_progress(master: Option<&[u8; 32]>, id: &str, path: &Path, mut progress: impl FnMut(u64)) -> Result<[u8; 32]> {
    let mut r = ObjectReader::open(master, id, path)?;
    let mut hasher = Sha256::new();
    let mut done = 0u64;
    for i in 0..r.chunk_count() {
        let chunk = r.read_chunk(i)?;
        done += chunk.len() as u64;
        hasher.update(chunk);
        progress(done);
    }
    let mut h = [0u8; 32];
    h.copy_from_slice(&hasher.finalize());
    Ok(h)
}
