//! Chunked uploads from the phone.
//!
//! Chunks are encrypted on arrival with a random per-upload key that only lives in memory, and written to
//! `<vault>/.uploads/<id>.part`. After `finish` the file is decrypted from there straight into the normal
//! import (encrypt → verify → index). If the app stops, the staging file is unreadable noise.
//! Archives are the exception: ZIP/RAR need a real file, so they are decrypted to `<vault>/.tmp` for the
//! import and deleted right after.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, bail, Result};
use zeroize::Zeroizing;

use crate::importer::{self, Dest, Progress};
use crate::index::Kind;
use crate::shared::{Session, Shared};
use crate::{archive, crypto, media};

pub const CHUNK: u64 = 8 << 20;
const TAG: u64 = 16;
const IDLE: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Uploading,
    Importing,
    Done,
    Error,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Uploading => "uploading",
            State::Importing => "importing",
            State::Done => "done",
            State::Error => "error",
        }
    }
}

enum What {
    Media(Kind, &'static str),
    Archive,
}

pub struct Upload {
    pub name: String,
    pub size: u64,
    modified: u64,
    album: Option<String>,
    what: What,
    pub chunks: u64,
    got: Vec<bool>,
    pub received: u64,
    key: Zeroizing<[u8; 32]>,
    prefix: [u8; 8],
    path: PathBuf,
    file: Arc<File>,
    session: Weak<Session>,
    last: Instant,
    pub state: State,
    pub progress: f32,
    pub imported: usize,
    pub duplicates: usize,
    pub errors: Vec<String>,
    pub message: String,
}

#[derive(Default)]
pub struct Uploads {
    map: Mutex<HashMap<String, Arc<Mutex<Upload>>>>,
}

fn dir(sess: &Session) -> PathBuf {
    sess.vault.root.join(".uploads")
}

/// Remove leftovers from an earlier run (their keys are gone).
pub fn clear_staging(vault_root: &Path) {
    let _ = fs::remove_dir_all(vault_root.join(".uploads"));
}

fn nonce(prefix: &[u8; 8], i: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(prefix);
    n[8..].copy_from_slice(&(i as u32).to_be_bytes());
    n
}

#[cfg(windows)]
fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < buf.len() {
        done += f.seek_write(&buf[done..], off + done as u64)?;
    }
    Ok(())
}

#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(buf, off)
}

impl Uploads {
    /// Drop uploads whose vault session ended or that went idle.
    pub fn purge(&self) {
        let mut map = self.map.lock().unwrap();
        map.retain(|_, u| {
            let u = u.lock().unwrap();
            let keep = u.session.strong_count() > 0 && (u.last.elapsed() < IDLE || u.state == State::Importing);
            if !keep && u.state != State::Importing {
                let _ = fs::remove_file(&u.path);
            }
            keep
        });
    }

    pub fn create(&self, sess: &Arc<Session>, name: &str, size: u64, modified: u64, album: Option<String>) -> Result<String> {
        self.purge();
        let name: String = Path::new(name.trim()).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if name.is_empty() {
            bail!("bad_request: empty name");
        }
        let what = if let Some((k, m)) = media::classify(Path::new(&name)) {
            What::Media(k, m)
        } else if archive::format(Path::new(&name)).is_some() {
            What::Archive
        } else {
            bail!("bad_type");
        };
        #[cfg(windows)]
        if let Some(free) = crate::games::disk_free(&sess.vault.root) {
            // staging + vault copy (+ the extracted archive)
            if free < size.saturating_mul(3) + (256 << 20) {
                bail!("no_space");
            }
        }
        let id = crypto::random_id();
        fs::create_dir_all(dir(sess))?;
        let path = dir(sess).join(format!("{id}.part"));
        let file = File::create(&path)?;
        let chunks = size.div_ceil(CHUNK).max(1);
        let up = Upload {
            name,
            size,
            modified,
            album,
            what,
            chunks,
            got: vec![false; chunks as usize],
            received: 0,
            key: Zeroizing::new(crypto::random::<32>()),
            prefix: crypto::random::<8>(),
            path,
            file: Arc::new(file),
            session: Arc::downgrade(sess),
            last: Instant::now(),
            state: State::Uploading,
            progress: 0.0,
            imported: 0,
            duplicates: 0,
            errors: Vec::new(),
            message: String::new(),
        };
        self.map.lock().unwrap().insert(id.clone(), Arc::new(Mutex::new(up)));
        Ok(id)
    }

    pub fn get(&self, id: &str, sess: &Arc<Session>) -> Option<Arc<Mutex<Upload>>> {
        let u = self.map.lock().unwrap().get(id).cloned()?;
        let ok = u.lock().unwrap().session.upgrade().is_some_and(|s| Arc::ptr_eq(&s, sess));
        ok.then_some(u)
    }

    pub fn cancel(&self, id: &str, sess: &Arc<Session>) -> bool {
        if self.get(id, sess).is_none() {
            return false;
        }
        if let Some(u) = self.map.lock().unwrap().remove(id) {
            let u = u.lock().unwrap();
            if u.state != State::Importing {
                let _ = fs::remove_file(&u.path);
            }
        }
        true
    }
}

/// Encrypt and store chunk `i`. Returns (received, chunks).
pub fn put_chunk(up: &Mutex<Upload>, i: u64, data: &[u8]) -> Result<(u64, u64)> {
    let (file, cipher, nonce, off) = {
        let mut u = up.lock().unwrap();
        if u.state != State::Uploading {
            bail!("bad_request: upload already finished");
        }
        if i >= u.chunks {
            bail!("bad_request: chunk index out of range");
        }
        let expect = (u.size - i * CHUNK).min(CHUNK);
        if data.len() as u64 != expect {
            bail!("bad_request: chunk {i} must be {expect} bytes");
        }
        u.last = Instant::now();
        (u.file.clone(), Aes256Gcm::new_from_slice(&u.key[..]).expect("key"), nonce(&u.prefix, i), i * (CHUNK + TAG))
    };
    let ct = cipher.encrypt(Nonce::from_slice(&nonce), data).map_err(|_| anyhow!("encrypt failed"))?;
    write_at(&file, &ct, off)?;
    let mut u = up.lock().unwrap();
    if !u.got[i as usize] {
        u.got[i as usize] = true;
        u.received += 1;
    }
    Ok((u.received, u.chunks))
}

/// Reads the staged file back in order.
struct Staged {
    file: File,
    cipher: Aes256Gcm,
    prefix: [u8; 8],
    size: u64,
    i: u64,
    buf: Zeroizing<Vec<u8>>,
    pos: usize,
}

impl Read for Staged {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.buf.len() {
            if self.i * CHUNK >= self.size {
                return Ok(0);
            }
            let n = (self.size - self.i * CHUNK).min(CHUNK);
            let mut ct = vec![0u8; (n + TAG) as usize];
            self.file.read_exact(&mut ct)?;
            let pt = self
                .cipher
                .decrypt(Nonce::from_slice(&nonce(&self.prefix, self.i)), ct.as_slice())
                .map_err(|_| io::Error::other("staged chunk is corrupt"))?;
            self.buf = Zeroizing::new(pt);
            self.pos = 0;
            self.i += 1;
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// All chunks in → import on a background thread.
pub fn finish(st: Arc<Shared>, up: Arc<Mutex<Upload>>) -> Result<()> {
    let sess = {
        let mut u = up.lock().unwrap();
        if u.state != State::Uploading {
            return Ok(()); // already finishing
        }
        if u.received < u.chunks {
            bail!("incomplete");
        }
        u.state = State::Importing;
        u.last = Instant::now();
        u.session.upgrade().ok_or_else(|| anyhow!("locked"))?
    };
    std::thread::spawn(move || {
        let res = run_import(&st, &sess, &up);
        let mut u = up.lock().unwrap();
        let _ = fs::remove_file(&u.path);
        u.last = Instant::now();
        match res {
            Ok(()) => {
                u.state = State::Done;
                u.progress = 1.0;
            }
            Err(e) => {
                u.state = State::Error;
                u.message = format!("{e:#}");
            }
        }
        st.bump_index();
    });
    Ok(())
}

fn run_import(st: &Arc<Shared>, sess: &Arc<Session>, up: &Arc<Mutex<Upload>>) -> Result<()> {
    let (staged, name, size, modified, album, what) = {
        let u = up.lock().unwrap();
        let staged = Staged {
            file: File::open(&u.path)?,
            cipher: Aes256Gcm::new_from_slice(&u.key[..]).expect("key"),
            prefix: u.prefix,
            size: u.size,
            i: 0,
            buf: Zeroizing::new(Vec::new()),
            pos: 0,
        };
        let what = match u.what {
            What::Media(k, m) => What::Media(k, m),
            What::Archive => What::Archive,
        };
        (staged, u.name.clone(), u.size, u.modified, u.album.clone(), what)
    };
    match what {
        What::Media(kind, mime) => {
            let mut last = Instant::now();
            let mut report = |_: &'static str, work: u64| {
                if last.elapsed() >= Duration::from_millis(150) {
                    last = Instant::now();
                    st.touch();
                    up.lock().unwrap().progress = (work as f64 / (2 * size.max(1)) as f64).min(1.0) as f32;
                }
            };
            let dup = importer::import_reader(sess, staged, size, &name, kind, mime, modified, &Dest::Album(album), &mut report)?;
            let mut u = up.lock().unwrap();
            if dup {
                u.duplicates = 1;
            } else {
                u.imported = 1;
            }
            Ok(())
        }
        What::Archive => {
            // ZIP/RAR need a seekable file: decrypt into <vault>/.tmp/<rand>/<name>, import, delete.
            let tmp = sess.vault.root.join(".tmp").join(crypto::random_id());
            fs::create_dir_all(&tmp)?;
            let path = tmp.join(&name);
            let res = (|| -> Result<()> {
                let mut out = File::create(&path)?;
                let mut staged = staged;
                io::copy(&mut staged, &mut out)?;
                out.flush()?;
                drop(out);
                let mut p = Progress::default();
                let up2 = up.clone();
                importer::import_all(st, sess, &[path.clone()], None, true, &mut p, &|p| {
                    let frac = if p.bytes_total == 0 {
                        0.0
                    } else {
                        (p.bytes_done as f64 + p.file_work as f64 / 2.0) / p.bytes_total as f64
                    };
                    up2.lock().unwrap().progress = frac.min(1.0) as f32;
                });
                let mut u = up.lock().unwrap();
                u.imported = p.imported;
                u.duplicates = p.duplicates;
                u.errors = p.errors;
                Ok(())
            })();
            let _ = fs::remove_dir_all(&tmp);
            let _ = fs::remove_dir(sess.vault.root.join(".tmp"));
            res
        }
    }
}
