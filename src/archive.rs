//! ZIP / RAR / 7z archives: find them, list their media, stream entries out. Password-protected
//! archives work when the password is given (`PasswordError` says when it is needed or wrong).
//!
//! An imported archive becomes one album named after the archive (all folders inside are merged).
//! Entries are decrypted straight into the vault; only RAR entries over 1 GiB go through a temp
//! file in the vault folder (deleted right after).

use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use sevenz_rust2::Password;

use crate::{media, subs};

pub const EXTENSIONS: &[&str] = &["zip", "rar", "7z"];
/// RAR entries larger than this are extracted to a temp file instead of memory.
const RAR_IN_MEMORY: u64 = 1 << 30;
/// 7-Zip's AES-256 + SHA-256 coder.
const SEVENZ_AES: &[u8] = &[0x06, 0xF1, 0x07, 0x01];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Zip,
    Rar,
    SevenZ,
}

pub fn format(path: &Path) -> Option<Format> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "zip" => Some(Format::Zip),
        "rar" if !is_later_rar_part(path) => Some(Format::Rar),
        "7z" => Some(Format::SevenZ),
        _ => None,
    }
}

/// The archive needs a password (`wrong: false`), or the one given doesn't fit (`wrong: true`).
#[derive(Debug)]
pub struct PasswordError {
    pub wrong: bool,
}

impl std::fmt::Display for PasswordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.wrong { "wrong password" } else { "password-protected" })
    }
}

impl std::error::Error for PasswordError {}

fn need_password(have: bool) -> anyhow::Error {
    PasswordError { wrong: have }.into()
}

/// Some(..) when `e` is about a missing or wrong password.
pub fn password_error(e: &anyhow::Error) -> Option<&PasswordError> {
    e.downcast_ref::<PasswordError>()
}

fn sz_password(pw: Option<&str>) -> Password {
    Password::new(pw.unwrap_or(""))
}

fn sz_error(e: sevenz_rust2::Error, have_pw: bool) -> anyhow::Error {
    match e {
        sevenz_rust2::Error::PasswordRequired | sevenz_rust2::Error::MaybeBadPassword(_) => need_password(have_pw),
        e => anyhow!("can't read 7z ({e})"),
    }
}

fn sz_encrypted(a: &sevenz_rust2::Archive, file: usize) -> bool {
    a.stream_map
        .file_block_index
        .get(file)
        .copied()
        .flatten()
        .and_then(|b| a.blocks.get(b))
        .is_some_and(|b| b.coders.iter().any(|c| c.encoder_method_id() == SEVENZ_AES))
}

fn rar_error(e: unrar::error::UnrarError, have_pw: bool, what: &str) -> anyhow::Error {
    use unrar::error::Code;
    match e.code {
        Code::MissingPassword | Code::BadPassword => need_password(have_pw),
        _ => anyhow!("{what} ({e})"),
    }
}

fn rar_archive<'a>(path: &'a Path, pw: Option<&'a str>) -> unrar::Archive<'a> {
    match pw {
        Some(p) => unrar::Archive::with_password(path, p),
        None => unrar::Archive::new(path),
    }
}

/// "x.part2.rar" and later volumes are read through part 1.
fn rar_part(path: &Path) -> Option<u32> {
    let stem = path.file_stem()?.to_str()?.to_ascii_lowercase();
    let (_, n) = stem.rsplit_once(".part")?;
    n.parse().ok()
}

fn is_later_rar_part(path: &Path) -> bool {
    rar_part(path).is_some_and(|n| n > 1)
}

pub fn is_multipart(path: &Path) -> bool {
    rar_part(path).is_some()
}

/// Album name: file name without extension (and without ".part1").
pub fn album_name(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default();
    let stem = match stem.to_ascii_lowercase().rfind(".part") {
        Some(i) if stem[i + 5..].chars().all(|c| c.is_ascii_digit()) && i + 5 < stem.len() => stem[..i].to_string(),
        _ => stem,
    };
    if stem.is_empty() {
        "Untitled".into()
    } else {
        stem
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// ZIP: index; RAR: position among headers (informational).
    pub index: usize,
    /// Full path inside the archive.
    pub path: String,
    /// File name only (item name in the vault).
    pub name: String,
    pub size: u64,
    /// Needs the archive password.
    pub encrypted: bool,
}

/// Media or subtitle entry? Skips folders, hidden files and macOS junk.
fn wanted(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if parts.iter().any(|p| p.starts_with('.') || p.eq_ignore_ascii_case("__MACOSX")) {
        return None;
    }
    let name = parts.last()?.to_string();
    let p = Path::new(&name);
    (media::classify(p).is_some() || subs::is_sub(p)).then_some(name)
}

/// Media entries of an archive. Password-protected: `PasswordError` if `password` is missing or wrong.
pub fn list(path: &Path, password: Option<&str>) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    let fmt = format(path).ok_or_else(|| anyhow!("not an archive"))?;
    match fmt {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).context("not a valid ZIP")?;
            for i in 0..zip.len() {
                let Ok(e) = zip.by_index_raw(i) else { continue };
                let Ok(name_raw) = e.name().map(|s| s.to_string()) else { continue };
                if e.is_dir() {
                    continue;
                }
                if let Some(name) = wanted(&name_raw) {
                    out.push(Entry { index: i, path: name_raw, name, size: e.size(), encrypted: e.encrypted() });
                }
            }
        }
        Format::Rar => {
            let listing = rar_archive(path, password).open_for_listing().map_err(|e| rar_error(e, password.is_some(), "not a valid RAR"))?;
            for (i, h) in listing.enumerate() {
                let h = h.map_err(|e| rar_error(e, password.is_some(), "RAR read error"))?;
                if !h.is_file() {
                    continue;
                }
                let p = h.filename.to_string_lossy().to_string();
                if let Some(name) = wanted(&p) {
                    out.push(Entry { index: i, path: p, name, size: h.unpacked_size, encrypted: h.is_encrypted() });
                }
            }
        }
        Format::SevenZ => {
            let a = sevenz_rust2::Archive::open_with_password(path, &sz_password(password)).map_err(|e| sz_error(e, password.is_some()))?;
            for (i, e) in a.files.iter().enumerate() {
                if e.is_directory() || e.is_anti_item() || !e.has_stream() {
                    continue;
                }
                if let Some(name) = wanted(e.name()) {
                    out.push(Entry { index: i, path: e.name().to_string(), name, size: e.size(), encrypted: sz_encrypted(&a, i) });
                }
            }
        }
    }
    // Encrypted content: make sure the password fits by reading one entry (the smallest, or for
    // solid formats the first, which is the cheapest to reach).
    if out.iter().any(|e| e.encrypted) {
        if password.is_none() {
            return Err(need_password(false));
        }
        let probe = if fmt == Format::Zip { out.iter().filter(|e| e.encrypted).min_by_key(|e| e.size) } else { out.iter().find(|e| e.encrypted) };
        if let Some(probe) = probe.cloned() {
            let mut bad = false;
            let r = for_each(path, std::slice::from_ref(&probe), &std::env::temp_dir(), password, |_, r| {
                bad = match r {
                    Ok(reader) => std::io::copy(reader, &mut std::io::sink()).is_err(),
                    Err(_) => true,
                };
            });
            match r {
                Err(e) if password_error(&e).is_some() => return Err(e),
                Err(_) => {}
                Ok(()) if bad => return Err(need_password(true)),
                Ok(()) => {}
            }
        }
    }
    Ok(out)
}

/// Hands each media entry's data to `f(entry, reader)`. `f` returns Err to record a failure and go on.
pub fn for_each(
    path: &Path,
    entries: &[Entry],
    tmp_dir: &Path,
    password: Option<&str>,
    mut f: impl FnMut(&Entry, Result<&mut dyn Read>),
) -> Result<()> {
    match format(path).ok_or_else(|| anyhow!("not an archive"))? {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).context("not a valid ZIP")?;
            for e in entries {
                let opened = match password {
                    Some(pw) if e.encrypted => zip.by_index_decrypt(e.index, pw.as_bytes()),
                    _ => zip.by_index(e.index),
                };
                match opened {
                    Ok(mut r) => f(e, Ok(&mut r as &mut dyn Read)),
                    Err(err) => f(e, Err(zip_error(err, password.is_some()))),
                }
            }
        }
        Format::Rar => {
            let mut wanted: std::collections::HashMap<&str, &Entry> = entries.iter().map(|e| (e.path.as_str(), e)).collect();
            let have_pw = password.is_some();
            let mut arc = rar_archive(path, password).open_for_processing().map_err(|e| rar_error(e, have_pw, "can't open RAR"))?;
            loop {
                let Some(h) = arc.read_header().map_err(|e| rar_error(e, have_pw, "RAR read error"))? else { break };
                let p = h.entry().filename.to_string_lossy().to_string();
                let encrypted = h.entry().is_encrypted();
                let Some(e) = wanted.remove(p.as_str()) else {
                    arc = h.skip().map_err(|e| rar_error(e, have_pw, "RAR read error"))?;
                    continue;
                };
                let fail = |err: unrar::error::UnrarError| {
                    if encrypted {
                        need_password(have_pw)
                    } else {
                        anyhow!("extract failed ({err})")
                    }
                };
                if e.size <= RAR_IN_MEMORY {
                    match h.read() {
                        Ok((data, next)) => {
                            f(e, Ok(&mut Cursor::new(data) as &mut dyn Read));
                            arc = next;
                        }
                        Err(err) => {
                            f(e, Err(fail(err)));
                            break; // the archive cursor is gone after a failed read
                        }
                    }
                } else {
                    fs::create_dir_all(tmp_dir)?;
                    let tmp = tmp_dir.join(crypto_name());
                    match h.extract_to(&tmp) {
                        Ok(next) => {
                            match File::open(&tmp) {
                                Ok(mut file) => f(e, Ok(&mut file as &mut dyn Read)),
                                Err(err) => f(e, Err(err.into())),
                            }
                            let _ = fs::remove_file(&tmp);
                            arc = next;
                        }
                        Err(err) => {
                            let _ = fs::remove_file(&tmp);
                            f(e, Err(fail(err)));
                            break;
                        }
                    }
                }
            }
            for e in wanted.into_values() {
                f(e, Err(anyhow!("not found in the archive")));
            }
        }
        Format::SevenZ => {
            let have_pw = password.is_some();
            let mut wanted: std::collections::HashMap<&str, &Entry> = entries.iter().map(|e| (e.path.as_str(), e)).collect();
            let mut reader = sevenz_rust2::ArchiveReader::open(path, sz_password(password)).map_err(|e| sz_error(e, have_pw))?;
            let mut handled = 0usize;
            let res = reader.for_each_entries_with_decision(|entry, data| {
                if let Some(e) = wanted.remove(entry.name()) {
                    handled += 1;
                    f(e, Ok(data));
                }
                Ok(if wanted.is_empty() { sevenz_rust2::EntryDecision::Stop } else { sevenz_rust2::EntryDecision::Continue })
            });
            if let Err(err) = res {
                let err = sz_error(err, have_pw);
                if handled == 0 {
                    return Err(err);
                }
                let msg = format!("{err:#}");
                for e in std::mem::take(&mut wanted).into_values() {
                    f(e, Err(anyhow!("{msg}")));
                }
            }
            for e in wanted.into_values() {
                f(e, Err(anyhow!("not found in the archive")));
            }
        }
    }
    Ok(())
}

fn crypto_name() -> String {
    format!("{}.tmp", crate::crypto::random_id())
}

fn zip_error(e: zip::result::ZipError, have_pw: bool) -> anyhow::Error {
    if matches!(e, zip::result::ZipError::InvalidPassword) {
        return need_password(true);
    }
    let s = e.to_string();
    if s.to_lowercase().contains("password") {
        need_password(have_pw)
    } else {
        anyhow!("can't read ({s})")
    }
}

/// Archives among picked/dropped paths, including inside picked folders.
pub fn find(paths: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let p = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => walk(&p, out),
                Ok(t) if t.is_file() && format(&p).is_some() => out.push(p),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            walk(p, &mut out);
        } else if p.is_file() && format(p).is_some() {
            out.push(p.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

// ------------------------------------------------------------ whole archives (games)

/// "a/../b", "C:\x", "/x" → None. Otherwise a relative path.
#[cfg_attr(not(windows), allow(dead_code))] // games
fn safe_rel(inner: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in inner.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".") {
        if part == ".." || part.contains(':') {
            return None;
        }
        out.push(part);
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Every file in the archive: (path inside the archive, safe relative path, size).
#[cfg_attr(not(windows), allow(dead_code))] // games
pub fn list_all(path: &Path) -> Result<Vec<(String, PathBuf, u64)>> {
    let mut out = Vec::new();
    match format(path).ok_or_else(|| anyhow!("not a ZIP, RAR or 7z"))? {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).context("not a valid ZIP")?;
            for i in 0..zip.len() {
                let e = zip.by_index_raw(i).map_err(|e| zip_error(e, false))?;
                if e.is_dir() {
                    continue;
                }
                if e.encrypted() {
                    return Err(anyhow!("The archive is password-protected"));
                }
                let inner = e.name().map(|s| s.to_string()).map_err(|e| zip_error(e, false))?;
                if let Some(rel) = safe_rel(&inner) {
                    out.push((inner, rel, e.size()));
                }
            }
        }
        Format::Rar => {
            let listing = unrar::Archive::new(path).open_for_listing().map_err(|e| anyhow!("not a valid RAR ({e})"))?;
            for h in listing {
                let h = h.map_err(|e| anyhow!("RAR read error ({e})"))?;
                if !h.is_file() {
                    continue;
                }
                if h.is_encrypted() {
                    return Err(anyhow!("The archive is password-protected"));
                }
                let inner = h.filename.to_string_lossy().to_string();
                if let Some(rel) = safe_rel(&inner) {
                    out.push((inner, rel, h.unpacked_size));
                }
            }
        }
        Format::SevenZ => {
            let a = sevenz_rust2::Archive::open(path).map_err(|e| sz_error(e, false))?;
            for (i, e) in a.files.iter().enumerate() {
                if e.is_directory() || e.is_anti_item() || !e.has_stream() {
                    continue;
                }
                if sz_encrypted(&a, i) {
                    return Err(anyhow!("The archive is password-protected"));
                }
                if let Some(rel) = safe_rel(e.name()) {
                    out.push((e.name().to_string(), rel, e.size()));
                }
            }
        }
    }
    Ok(out)
}

/// Extract the listed files (inner path → destination file). `progress(i, bytes)` while writing file i.
#[cfg_attr(not(windows), allow(dead_code))] // games
pub fn extract(path: &Path, files: &[(String, PathBuf)], progress: &mut dyn FnMut(usize, u64)) -> Result<()> {
    let index: std::collections::HashMap<&str, usize> = files.iter().enumerate().map(|(i, (inner, _))| (inner.as_str(), i)).collect();
    let mut done = vec![false; files.len()];
    match format(path).ok_or_else(|| anyhow!("not a ZIP, RAR or 7z"))? {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).context("not a valid ZIP")?;
            let mut buf = vec![0u8; 4 << 20];
            for n in 0..zip.len() {
                let mut e = zip.by_index(n).map_err(|e| zip_error(e, false))?;
                let Some(&i) = e.name().ok().and_then(|name| index.get(name.as_ref() as &str)) else { continue };
                let dst = &files[i].1;
                if let Some(dir) = dst.parent() {
                    fs::create_dir_all(dir)?;
                }
                let mut out = File::create(dst).with_context(|| format!("can't write {}", dst.display()))?;
                let mut written = 0u64;
                loop {
                    let k = e.read(&mut buf)?;
                    if k == 0 {
                        break;
                    }
                    std::io::Write::write_all(&mut out, &buf[..k])?;
                    written += k as u64;
                    progress(i, written);
                }
                out.sync_all()?;
                done[i] = true;
            }
        }
        Format::Rar => {
            let mut arc = unrar::Archive::new(path).open_for_processing().map_err(|e| anyhow!("can't open RAR ({e})"))?;
            while let Some(h) = arc.read_header().map_err(|e| anyhow!("RAR read error ({e})"))? {
                let inner = h.entry().filename.to_string_lossy().to_string();
                let size = h.entry().unpacked_size;
                arc = match index.get(inner.as_str()) {
                    Some(&i) if h.entry().is_file() => {
                        let dst = &files[i].1;
                        if let Some(dir) = dst.parent() {
                            fs::create_dir_all(dir)?;
                        }
                        progress(i, 0);
                        let next = h.extract_to(dst).map_err(|e| anyhow!("extract failed: {inner} ({e})"))?;
                        progress(i, size);
                        done[i] = true;
                        next
                    }
                    _ => h.skip().map_err(|e| anyhow!("RAR read error ({e})"))?,
                };
            }
        }
        Format::SevenZ => {
            let mut reader = sevenz_rust2::ArchiveReader::open(path, Password::empty()).map_err(|e| sz_error(e, false))?;
            let mut buf = vec![0u8; 4 << 20];
            reader
                .for_each_entries(|entry, data| {
                    let Some(&i) = index.get(entry.name()) else { return Ok(true) };
                    if entry.is_directory() {
                        return Ok(true);
                    }
                    let dst = &files[i].1;
                    if let Some(dir) = dst.parent() {
                        fs::create_dir_all(dir)?;
                    }
                    let mut out = File::create(dst)?;
                    let mut written = 0u64;
                    loop {
                        let k = data.read(&mut buf)?;
                        if k == 0 {
                            break;
                        }
                        std::io::Write::write_all(&mut out, &buf[..k])?;
                        written += k as u64;
                        progress(i, written);
                    }
                    out.sync_all()?;
                    done[i] = true;
                    Ok(true)
                })
                .map_err(|e| sz_error(e, false))?;
        }
    }
    if let Some(i) = done.iter().position(|d| !d) {
        return Err(anyhow!("missing in the archive: {}", files[i].0));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn names_and_parts() {
        assert_eq!(album_name(Path::new("Trip 2024.zip")), "Trip 2024");
        assert_eq!(album_name(Path::new("Trip.part1.rar")), "Trip");
        assert_eq!(album_name(Path::new("my.party.rar")), "my.party");
        assert_eq!(format(Path::new("a.part2.rar")), None);
        assert_eq!(format(Path::new("a.part1.rar")), Some(Format::Rar));
        assert_eq!(format(Path::new("a.ZIP")), Some(Format::Zip));
        assert_eq!(wanted("Trip/Day 1/IMG_1.JPG").as_deref(), Some("IMG_1.JPG"));
        assert_eq!(wanted("__MACOSX/Trip/._IMG_1.jpg"), None);
        assert_eq!(wanted("Trip/notes.txt"), None);
    }

    #[test]
    fn encrypted_zip_needs_the_password() {
        let dir = std::env::temp_dir().join(format!("dpv-zippw-{}", crate::crypto::random_id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Secret.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&path).unwrap());
            let opts = zip::write::SimpleFileOptions::default().with_aes_encryption(zip::AesMode::Aes256, "hunter2");
            w.start_file("a.jpg", opts).unwrap();
            w.write_all(b"jpeg-a").unwrap();
            w.finish().unwrap();
        }
        let e = list(&path, None).unwrap_err();
        assert!(!password_error(&e).unwrap().wrong);
        let e = list(&path, Some("nope")).unwrap_err();
        assert!(password_error(&e).unwrap().wrong);
        let entries = list(&path, Some("hunter2")).unwrap();
        assert_eq!(entries.len(), 1);
        let mut got = String::new();
        for_each(&path, &entries, &dir, Some("hunter2"), |_, r| {
            r.unwrap().read_to_string(&mut got).unwrap();
        })
        .unwrap();
        assert_eq!(got, "jpeg-a");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sevenz_is_recognised() {
        assert_eq!(format(Path::new("a.7z")), Some(Format::SevenZ));
        assert_eq!(album_name(Path::new("Trip.7z")), "Trip");
    }

    #[test]
    fn zip_list_and_stream() {
        let dir = std::env::temp_dir().join(format!("dpv-zip-{}", crate::crypto::random_id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Holiday.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&path).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            w.add_directory("Day 1/", opts).unwrap();
            w.start_file("Day 1/a.jpg", opts).unwrap();
            w.write_all(b"jpeg-a").unwrap();
            w.start_file("b.mp4", opts).unwrap();
            w.write_all(b"video-b").unwrap();
            w.start_file("readme.txt", opts).unwrap();
            w.write_all(b"text").unwrap();
            w.finish().unwrap();
        }
        let entries = list(&path, None).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["a.jpg", "b.mp4"]);
        let mut got = Vec::new();
        for_each(&path, &entries, &dir, None, |e, r| {
            let mut s = String::new();
            r.unwrap().read_to_string(&mut s).unwrap();
            got.push((e.name.clone(), s));
        })
        .unwrap();
        assert_eq!(got, vec![("a.jpg".into(), "jpeg-a".into()), ("b.mp4".into(), "video-b".into())]);
        assert_eq!(find(&[dir.clone()]), vec![path]);
        fs::remove_dir_all(dir).unwrap();
    }
}
