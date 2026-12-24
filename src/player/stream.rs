//! `vault://<id>`: what mpv reads through. Chunks are decrypted in memory on demand; nothing plain touches the disk.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use anyhow::Result;

use super::ffi::{Api, StreamCbInfo, MPV_ERROR_GENERIC, MPV_ERROR_LOADING_FAILED, MPV_ERROR_UNSUPPORTED};
use crate::object::ObjectReader;
use crate::shared::{Session, Shared};

struct VaultStream {
    shared: &'static Shared,
    sess: Arc<Session>,
    reader: ObjectReader,
    pos: u64,
    cache: Option<(u64, Vec<u8>)>,
}

impl VaultStream {
    fn read(&mut self, out: &mut [u8]) -> i64 {
        // Vault locked: stop reading.
        if !self.shared.is_current(&self.sess) {
            return -1;
        }
        let len = self.reader.len();
        if self.pos >= len || out.is_empty() {
            return 0;
        }
        let cs = self.reader.chunk_size();
        let ci = self.pos / cs;
        if self.cache.as_ref().map(|c| c.0) != Some(ci) {
            match self.reader.read_chunk(ci) {
                Ok(d) => self.cache = Some((ci, d)),
                Err(_) => return -1,
            }
        }
        let data = &self.cache.as_ref().unwrap().1;
        let off = (self.pos - ci * cs) as usize;
        let k = (data.len() - off).min(out.len());
        out[..k].copy_from_slice(&data[off..off + k]);
        self.pos += k as u64;
        k as i64
    }
}

/// `vault://<id>` in `sess`.
fn vault_stream(shared: &'static Shared, sess: Arc<Session>, uri: &str) -> Option<Box<VaultStream>> {
    let id = uri.strip_prefix("vault://")?.trim_end_matches('/').to_string();
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if !sess.has_media(&id) {
        return None;
    }
    let reader = ObjectReader::open(sess.key(), &id, &sess.vault.object_path(&id)).ok()?;
    Some(Box::new(VaultStream { shared, sess, reader, pos: 0, cache: None }))
}

/// For the player: what the desktop shows.
pub(super) unsafe extern "C" fn stream_open(user: *mut c_void, uri: *mut c_char, info: *mut StreamCbInfo) -> c_int {
    let res = catch_unwind(AssertUnwindSafe(|| -> Option<Box<VaultStream>> {
        let shared: &'static Shared = &*(user as *const Shared);
        let uri = CStr::from_ptr(uri).to_string_lossy().into_owned();
        vault_stream(shared, shared.session()?, &uri)
    }));
    fill_stream(res, info)
}

/// For the prober: the library or vault it was pointed at, whatever the desktop shows.
pub(super) unsafe extern "C" fn probe_stream_open(user: *mut c_void, uri: *mut c_char, info: *mut StreamCbInfo) -> c_int {
    let res = catch_unwind(AssertUnwindSafe(|| -> Option<Box<VaultStream>> {
        let ctx: &'static ProbeCtx = &*(user as *const ProbeCtx);
        let uri = CStr::from_ptr(uri).to_string_lossy().into_owned();
        let sess = ctx.target.lock().unwrap().clone()?;
        vault_stream(ctx.shared, sess, &uri)
    }));
    fill_stream(res, info)
}

unsafe fn fill_stream(res: std::thread::Result<Option<Box<VaultStream>>>, info: *mut StreamCbInfo) -> c_int {
    match res {
        Ok(Some(stream)) => {
            let info = &mut *info;
            info.cookie = Box::into_raw(stream) as *mut c_void;
            info.read_fn = Some(stream_read);
            info.seek_fn = Some(stream_seek);
            info.size_fn = Some(stream_size);
            info.close_fn = Some(stream_close);
            info.cancel_fn = None;
            0
        }
        _ => MPV_ERROR_LOADING_FAILED,
    }
}

unsafe extern "C" fn stream_read(cookie: *mut c_void, buf: *mut c_char, n: u64) -> i64 {
    let s = &mut *(cookie as *mut VaultStream);
    let out = std::slice::from_raw_parts_mut(buf as *mut u8, n as usize);
    catch_unwind(AssertUnwindSafe(|| s.read(out))).unwrap_or(-1)
}

unsafe extern "C" fn stream_seek(cookie: *mut c_void, offset: i64) -> i64 {
    let s = &mut *(cookie as *mut VaultStream);
    if offset < 0 || offset as u64 > s.reader.len() {
        return MPV_ERROR_GENERIC;
    }
    s.pos = offset as u64;
    offset
}

unsafe extern "C" fn stream_size(cookie: *mut c_void) -> i64 {
    let s = &*(cookie as *const VaultStream);
    i64::try_from(s.reader.len()).unwrap_or(MPV_ERROR_UNSUPPORTED)
}

unsafe extern "C" fn stream_close(cookie: *mut c_void) {
    drop(Box::from_raw(cookie as *mut VaultStream));
}

/// Which library or vault a background mpv (`Prober`, `Encoder`) reads from. The player instead follows
/// whatever the desktop shows (`stream_open`).
pub(super) struct ProbeCtx {
    pub(super) shared: &'static Shared,
    pub(super) target: Mutex<Option<Arc<Session>>>,
}

impl ProbeCtx {
    /// Make `vault://` work on `h` for `target`. Leaked on purpose: mpv may call back until its handle is destroyed.
    pub(super) fn attach(api: &Api, h: *mut c_void, shared: Arc<Shared>, target: Option<Arc<Session>>) -> Result<&'static ProbeCtx> {
        let shared: &'static Shared = Box::leak(Box::new(shared));
        let ctx: &'static ProbeCtx = Box::leak(Box::new(ProbeCtx { shared, target: Mutex::new(target) }));
        api.register_vault(h, ctx as *const ProbeCtx as *mut c_void, probe_stream_open)?;
        Ok(ctx)
    }
}
