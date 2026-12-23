//! Public library setup. The private vault lives hidden inside it (`<library>\.cache`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::shared::Shared;
use crate::vault::Vault;

/// Create the library at `root` (no password: the network password is set in Settings),
/// move an old standalone vault into it, open it.
pub fn setup(st: &Shared, root: &Path, move_old_vault: bool) -> Result<()> {
    let lib = Vault::library(root.to_path_buf());
    if !lib.exists() {
        lib.create("")?;
    }
    let old = st.config.lock().unwrap().vault_path.clone();
    {
        let mut c = st.config.lock().unwrap();
        c.library_path = root.to_path_buf();
    }
    st.save_config()?;
    let private = st.config.lock().unwrap().private_path();
    if move_old_vault && Vault::new(old.clone()).exists() && !Vault::new(private.clone()).exists() && old != private {
        move_dir(&old, &private).context("couldn't move the private vault into the library")?;
    }
    if private.exists() {
        hide(&private);
    }
    st.open_public()?;
    Ok(())
}

/// Open the library at `root` instead of the current one. Locks private. On failure the current one stays.
pub fn switch(st: &Shared, root: &Path) -> Result<()> {
    let lib = Vault::library(root.to_path_buf());
    if !lib.exists() {
        bail!("No library in that folder.");
    }
    lib.open_plain()?; // readable?
    st.lock();
    let old = std::mem::replace(&mut st.config.lock().unwrap().library_path, root.to_path_buf());
    let res = st.save_config().and_then(|_| st.open_public());
    if res.is_err() {
        st.config.lock().unwrap().library_path = old;
        let _ = st.save_config();
        let _ = st.open_public();
    }
    crate::server::revoke_all(st); // phones log in to this library anew
    res.map(|_| ())
}

/// Create an empty library at `root` (no network password yet) and switch to it.
pub fn create_and_switch(st: &Shared, root: &Path) -> Result<()> {
    let lib = Vault::library(root.to_path_buf());
    if lib.exists() {
        bail!("There's already a library in that folder.");
    }
    lib.create("").context("couldn't create the library")?;
    switch(st, root)
}

/// An old standalone vault that `setup` would move.
pub fn old_vault(st: &Shared) -> Option<PathBuf> {
    let c = st.config.lock().unwrap();
    let old = c.vault_path.clone();
    (Vault::new(old.clone()).exists() && old != c.private_path()).then_some(old)
}

/// Rename, or copy + check + delete when on another drive.
fn move_dir(src: &Path, dst: &Path) -> Result<()> {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p)?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let tmp = dst.with_extension("moving");
    let _ = fs::remove_dir_all(&tmp);
    copy_tree(src, &tmp)?;
    if tree_size(src)? != tree_size(&tmp)? {
        let _ = fs::remove_dir_all(&tmp);
        bail!("copy check failed");
    }
    fs::rename(&tmp, dst)?;
    // Hidden/System attributes would block deleting on some setups; clear them first.
    unhide(src);
    fs::remove_dir_all(src).context("moved, but couldn't delete the old folder")?;
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let (from, to) = (e.path(), dst.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to).with_context(|| format!("can't copy {}", from.display()))?;
        }
    }
    Ok(())
}

fn tree_size(p: &Path) -> Result<u64> {
    let mut n = 0;
    for e in fs::read_dir(p)? {
        let e = e?;
        n += if e.file_type()?.is_dir() { tree_size(&e.path())? } else { e.metadata()?.len() };
    }
    Ok(n)
}

pub fn hide(p: &Path) {
    #[cfg(windows)]
    crate::install::hide(p);
    #[cfg(not(windows))]
    let _ = p;
}

fn unhide(p: &Path) {
    #[cfg(windows)]
    crate::install::unhide(p);
    #[cfg(not(windows))]
    let _ = p;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_new_library_and_switch() {
        let dir = std::env::temp_dir().join(format!("dpv-newlib-{}", crate::crypto::random_id()));
        let st = Shared::for_test(&dir);
        setup(&st, &dir.join("first"), false).unwrap();
        let second = dir.join("second");
        assert!(switch(&st, &second).is_err(), "no library there yet");
        create_and_switch(&st, &second).unwrap();
        assert_eq!(st.library().root, second);
        assert!(st.public().is_some());
        assert!(!st.library().has_password());
        assert!(create_and_switch(&st, &second).is_err(), "never overwrite a library");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn setup_moves_old_vault_inside() {
        let dir = std::env::temp_dir().join(format!("dpv-lib-{}", crate::crypto::random_id()));
        let st = Shared::for_test(&dir);
        let old = st.config.lock().unwrap().vault_path.clone();
        Vault::new(old.clone()).create("private-pass").unwrap();
        assert!(old_vault(&st).is_some());

        let root = dir.join("My Library");
        setup(&st, &root, true).unwrap();
        assert!(st.public().is_some());
        assert!(st.private().is_none());
        assert!(!old.exists(), "old vault moved");
        let private = st.vault();
        assert_eq!(private.root, root.join(".cache"));
        private.unlock("private-pass").unwrap();
        // No network password until it's set in Settings.
        assert!(!st.library().has_password());
        assert!(st.library().verify("").is_err());
        st.library().set_password("public-pass").unwrap();
        assert!(st.library().has_password());
        assert!(st.library().verify("public-pass").is_ok());
        assert!(st.library().verify("private-pass").is_err());
        assert!(old_vault(&st).is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
