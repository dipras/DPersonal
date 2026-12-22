//! Vault layout:
//!   vault.json            KDF params + wrapped master key
//!   index.bin(.bak)       encrypted index
//!   objects/xx/<id>.bin   encrypted media and thumbnails
//!
//! Public library (`plain`): same layout without encryption.
//!   library.json          password check (Argon2id), gates logins only
//!   index.json(.bak)      plain index
//!   objects/xx/<id>.bin   plain files

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::crypto::{self, KdfParams, Key};
use crate::index::Index;
use crate::shared::now;

const AAD_MASTER: &[u8] = b"dpv-master-v1";
const AAD_INDEX: &[u8] = b"dpv-index-v1";
const INFO_INDEX: &[u8] = b"dpv-index-key-v1";

#[derive(Serialize, Deserialize)]
struct VaultMeta {
    format: String,
    version: u32,
    created: u64,
    kdf: KdfParams,
    wrapped_master: String,
}

#[derive(Serialize, Deserialize)]
struct LibraryMeta {
    format: String,
    version: u32,
    created: u64,
    /// Network password (phones and friends). None: network access isn't set up.
    #[serde(default)]
    kdf: Option<KdfParams>,
    /// SHA-256 of the Argon2id output.
    #[serde(default)]
    check: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Vault {
    pub root: PathBuf,
    /// Public library: nothing encrypted.
    pub plain: bool,
}

impl Vault {
    pub fn new(root: PathBuf) -> Self {
        Self { root, plain: false }
    }

    pub fn library(root: PathBuf) -> Self {
        Self { root, plain: true }
    }

    fn meta_path(&self) -> PathBuf {
        self.root.join(if self.plain { "library.json" } else { "vault.json" })
    }
    fn index_path(&self) -> PathBuf {
        self.root.join(if self.plain { "index.json" } else { "index.bin" })
    }
    fn index_bak_path(&self) -> PathBuf {
        self.root.join(if self.plain { "index.json.bak" } else { "index.bin.bak" })
    }
    pub fn objects_dir(&self) -> PathBuf {
        self.root.join("objects")
    }
    pub fn object_path(&self, id: &str) -> PathBuf {
        let prefix = id.get(..2).unwrap_or("00");
        self.objects_dir().join(prefix).join(format!("{id}.bin"))
    }

    pub fn exists(&self) -> bool {
        self.meta_path().is_file()
    }

    pub fn create(&self, password: &str) -> Result<(Key, Index)> {
        if self.exists() {
            bail!("A vault already exists here");
        }
        fs::create_dir_all(self.objects_dir()).context("can't create vault folder")?;
        if self.plain {
            self.write_library_meta((!password.is_empty()).then_some(password), now())?;
            let index = Index::new();
            self.save_index(&[0; 32], &index)?;
            return Ok((Zeroizing::new([0; 32]), index));
        }
        let master: Key = Zeroizing::new(crypto::random::<32>());
        self.write_meta(&master, password, now())?;
        let index = Index::new();
        self.save_index(&master, &index)?;
        Ok((master, index))
    }

    pub fn unlock(&self, password: &str) -> Result<(Key, Index)> {
        if self.plain {
            self.verify(password)?;
            return Ok((Zeroizing::new([0; 32]), self.open_plain()?));
        }
        let master = self.read_master(password)?;
        let mut index = self.load_index(&master)?;
        if index.migrate() {
            self.save_index(&master, &index)?;
        }
        Ok((master, index))
    }

    /// Public library: load without a password (it isn't encrypted).
    pub fn open_plain(&self) -> Result<Index> {
        if !self.plain || !self.exists() {
            bail!("no library here");
        }
        let mut index = self.load_index(&[0; 32])?;
        if index.migrate() {
            self.save_index(&[0; 32], &index)?;
        }
        Ok(index)
    }

    /// Check a password without loading the index.
    pub fn verify(&self, password: &str) -> Result<()> {
        if self.plain {
            let meta = self.read_library_meta()?;
            let (Some(kdf), Some(check)) = (&meta.kdf, &meta.check) else { bail!("No network password set") };
            let kek = crypto::derive_kek(password, kdf)?;
            let got = hex::encode(Sha256::digest(&kek[..]));
            // Compare hashes (no early exit on the secret itself).
            return if got.as_bytes().iter().zip(check.as_bytes()).fold(got.len() ^ check.len(), |a, (x, y)| a | (x ^ y) as usize) == 0 {
                Ok(())
            } else {
                Err(anyhow!("Wrong password"))
            };
        }
        self.read_master(password).map(|_| ())
    }

    fn read_library_meta(&self) -> Result<LibraryMeta> {
        let raw = fs::read(self.meta_path()).context("library.json not found")?;
        serde_json::from_slice(&raw).context("library.json is corrupt")
    }

    /// Library: a network password is set.
    pub fn has_password(&self) -> bool {
        self.read_library_meta().is_ok_and(|m| m.check.is_some())
    }

    /// Library: set or replace the network password (the desktop needs none).
    pub fn set_password(&self, password: &str) -> Result<()> {
        if !self.plain {
            bail!("not a library");
        }
        let created = self.read_library_meta().map(|m| m.created).unwrap_or_else(|_| now());
        self.write_library_meta(Some(password), created)
    }

    fn write_library_meta(&self, password: Option<&str>, created: u64) -> Result<()> {
        let (kdf, check) = match password {
            Some(p) => {
                let kdf = KdfParams::new_default();
                let kek = crypto::derive_kek(p, &kdf)?;
                (Some(kdf), Some(hex::encode(Sha256::digest(&kek[..]))))
            }
            None => (None, None),
        };
        let meta = LibraryMeta { format: "dpl".into(), version: 1, created, kdf, check };
        write_atomic(&self.meta_path(), &serde_json::to_vec_pretty(&meta)?)
    }

    pub fn change_password(&self, old: &str, new: &str) -> Result<()> {
        if self.plain {
            self.verify(old)?;
            return self.set_password(new);
        }
        let master = self.read_master(old)?;
        let created = self.read_meta()?.created;
        self.write_meta(&master, new, created)
    }

    fn read_meta(&self) -> Result<VaultMeta> {
        let raw = fs::read(self.meta_path()).context("vault.json not found")?;
        let meta: VaultMeta = serde_json::from_slice(&raw).context("vault.json is corrupt")?;
        if meta.format != "dpv" || meta.version != 1 {
            bail!("unsupported vault format");
        }
        Ok(meta)
    }

    fn write_meta(&self, master: &[u8; 32], password: &str, created: u64) -> Result<()> {
        let kdf = KdfParams::new_default();
        let kek = crypto::derive_kek(password, &kdf)?;
        let wrapped = crypto::seal(&kek, AAD_MASTER, master);
        let meta = VaultMeta {
            format: "dpv".into(),
            version: 1,
            created,
            kdf,
            wrapped_master: hex::encode(wrapped),
        };
        write_atomic(&self.meta_path(), &serde_json::to_vec_pretty(&meta)?)
    }

    fn read_master(&self, password: &str) -> Result<Key> {
        let meta = self.read_meta()?;
        let kek = crypto::derive_kek(password, &meta.kdf)?;
        let wrapped = hex::decode(&meta.wrapped_master).context("vault.json is corrupt")?;
        let raw = Zeroizing::new(crypto::open(&kek, AAD_MASTER, &wrapped).map_err(|_| anyhow!("Wrong password"))?);
        if raw.len() != 32 {
            bail!("corrupt master key");
        }
        let mut k: Key = Zeroizing::new([0u8; 32]);
        k.copy_from_slice(&raw);
        Ok(k)
    }

    pub fn load_index(&self, master: &[u8; 32]) -> Result<Index> {
        let key = crypto::subkey(master, INFO_INDEX);
        let plain = self.plain;
        let load = |p: &Path| -> Result<Index> {
            let data = fs::read(p)?;
            if plain {
                return Ok(serde_json::from_slice(&data)?);
            }
            let pt = Zeroizing::new(crypto::open(&key, AAD_INDEX, &data)?);
            Ok(serde_json::from_slice(&pt)?)
        };
        let main = self.index_path();
        if !main.exists() && !self.index_bak_path().exists() {
            return Ok(Index::new());
        }
        match load(&main) {
            Ok(i) => Ok(i),
            Err(e) => load(&self.index_bak_path()).with_context(|| format!("index and backup unreadable: {e:#}")),
        }
    }

    pub fn save_index(&self, master: &[u8; 32], index: &Index) -> Result<()> {
        let json = Zeroizing::new(serde_json::to_vec(index)?);
        let ct = if self.plain { json.to_vec() } else { crypto::seal(&crypto::subkey(master, INFO_INDEX), AAD_INDEX, &json) };
        let p = self.index_path();
        if p.exists() {
            let _ = fs::copy(&p, self.index_bak_path());
        }
        write_atomic(&p, &ct)
    }
}

fn write_atomic(p: &Path, data: &[u8]) -> Result<()> {
    let tmp = p.with_extension("tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, p)?;
    Ok(())
}
