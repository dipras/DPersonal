//! Games are Windows programs in VeraCrypt containers: not available on Linux yet. The Games tab is
//! hidden there and games already in a vault are left alone. Same interface as `games.rs`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Result};

use crate::index::Game;
use crate::shared::{Session, Shared};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub enum MountState {
    Mounting,
    Running,
    Browsing,
    Unmounting,
}

#[derive(Clone, Copy, Debug)]
pub struct Mount {
    pub letter: char,
    pub state: MountState,
}

#[derive(Clone, Debug)]
pub struct Scan {
    pub root: PathBuf,
    pub name: String,
    pub files: Vec<(PathBuf, u64)>,
    pub total: u64,
    pub exes: Vec<String>,
}

impl Scan {
    pub fn is_archive(&self) -> bool {
        false
    }
}

pub struct VeraCrypt;

impl VeraCrypt {
    pub fn find() -> Option<Self> {
        None
    }
}

const UNAVAILABLE: &str = "Games are only available on Windows";

/// How to ask for an archive's password (see `games.rs`).
pub type AskPassword<'a> = &'a mut dyn FnMut(&str, bool) -> Option<String>;

pub fn scan_asking(_: &Path, _: AskPassword) -> Result<Scan> {
    bail!(UNAVAILABLE)
}

pub fn set_cover_from_file(_: &Session, _: &str, _: &Path) -> Result<()> {
    bail!(UNAVAILABLE)
}

#[allow(clippy::too_many_arguments)]
pub fn add(st: Arc<Shared>, _: Arc<Session>, _: Scan, _: String, _: String, _: Option<PathBuf>, _: bool) {
    st.importing.store(false, std::sync::atomic::Ordering::SeqCst);
    st.game_msg(UNAVAILABLE);
}

/// One thing scanned for bulk adding: a game, or why it isn't one.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub enum Found {
    Game(Scan),
    Skipped { name: String, why: String },
}

#[allow(dead_code)]
pub struct Job {
    pub scan: Scan,
    pub name: String,
    pub exe: String,
    pub tags: Vec<String>,
}

pub fn children(_: &Path) -> Result<Vec<PathBuf>> {
    bail!(UNAVAILABLE)
}

pub fn discover(_: &[PathBuf], _: AskPassword, _: impl FnMut(Found) -> bool) {}

pub fn add_many(st: Arc<Shared>, _: Arc<Session>, _: Vec<Job>, _: bool) {
    st.importing.store(false, std::sync::atomic::Ordering::SeqCst);
    st.game_msg(UNAVAILABLE);
}

pub fn play(st: Arc<Shared>, _: Game) {
    st.game_msg(UNAVAILABLE);
}

pub fn browse(st: Arc<Shared>, _: Game) {
    st.game_msg(UNAVAILABLE);
}

pub fn stop(_: Arc<Shared>, _: String) {}

pub fn unmount_all(_: &Shared) {}

pub fn letter_choices(_: &Session, _: &str) -> Vec<(char, bool)> {
    Vec::new()
}

pub fn container_size(content: u64) -> u64 {
    content
}

/// Free space for this user on the disk holding `path`.
pub fn disk_free(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let p = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: valid C string and out pointer.
    let rc = unsafe { libc::statvfs(p.as_ptr(), &mut s) };
    #[allow(clippy::unnecessary_cast)] // 32-bit targets
    (rc == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space() {
        assert!(disk_free(&std::env::temp_dir()).unwrap() > 0);
        assert!(disk_free(Path::new("/does/not/exist")).is_none());
    }
}
