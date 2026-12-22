//! ZIP / RAR archives: find them, list their media, stream entries out.
//!
//! An imported archive becomes one album named after the archive (all folders inside are merged).
//! Entries are decrypted straight into the vault; only RAR entries over 1 GiB go through a temp
//! file in the vault folder (deleted right after).

use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

use crate::{media, subs};

pub const EXTENSIONS: &[&str] = &["zip", "rar"];
/// RAR entries larger than this are extracted to a temp file instead of memory.
const RAR_IN_MEMORY: u64 = 1 << 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Zip,
    Rar,
}

pub fn format(path: &Path) -> Option<Format> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "zip" => Some(Format::Zip),
        "rar" if !is_later_rar_part(path) => Some(Format::Rar),
        _ => None,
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

/// Media entries of an archive.
pub fn list(path: &Path) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    match format(path).ok_or_else(|| anyhow!("not an archive"))? {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).context("not a valid ZIP")?;
            for i in 0..zip.len() {
                let Ok(e) = zip.by_index_raw(i) else { continue };
                let Ok(name_raw) = e.name().map(|s| s.to_string()) else { continue };
                if e.is_dir() {
                    continue;
                }
                if let Some(name) = wanted(&name_raw) {
                    out.push(Entry { index: i, path: name_raw, name, size: e.size() });
                }
            }
        }
        Format::Rar => {
            let listing = unrar::Archive::new(path).open_for_listing().map_err(|e| anyhow!("not a valid RAR ({e})"))?;
            for (i, h) in listing.enumerate() {
                let h = h.map_err(|e| anyhow!("RAR read error ({e})"))?;
                if !h.is_file() {
                    continue;
                }
                let p = h.filename.to_string_lossy().to_string();
                if let Some(name) = wanted(&p) {
                    out.push(Entry { index: i, path: p, name, size: h.unpacked_size });
                }
            }
        }
    }
    Ok(out)
}

/// Hands each media entry's data to `f(entry, reader)`. `f` returns Err to record a failure and go on.
pub fn for_each(path: &Path, entries: &[Entry], tmp_dir: &Path, mut f: impl FnMut(&Entry, Result<&mut dyn Read>)) -> Result<()> {
    match format(path).ok_or_else(|| anyhow!("not an archive"))? {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).context("not a valid ZIP")?;
            for e in entries {
                match zip.by_index(e.index) {
                    Ok(mut r) => f(e, Ok(&mut r as &mut dyn Read)),
                    Err(err) => f(e, Err(zip_error(err))),
                }
            }
        }
        Format::Rar => {
            let mut wanted: std::collections::HashMap<&str, &Entry> = entries.iter().map(|e| (e.path.as_str(), e)).collect();
            let mut arc = unrar::Archive::new(path).open_for_processing().map_err(|e| anyhow!("can't open RAR ({e})"))?;
            loop {
                let Some(h) = arc.read_header().map_err(|e| anyhow!("RAR read error ({e})"))? else { break };
                let p = h.entry().filename.to_string_lossy().to_string();
                let encrypted = h.entry().is_encrypted();
                let Some(e) = wanted.remove(p.as_str()) else {
                    arc = h.skip().map_err(|e| anyhow!("RAR read error ({e})"))?;
                    continue;
                };
                let fail = |err: unrar::error::UnrarError| {
                    if encrypted {
                        anyhow!("password-protected")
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
    }
    Ok(())
}

fn crypto_name() -> String {
    format!("{}.tmp", crate::crypto::random_id())
}

fn zip_error(e: zip::result::ZipError) -> anyhow::Error {
    let s = e.to_string();
    if s.to_lowercase().contains("password") {
        anyhow!("password-protected")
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
    match format(path).ok_or_else(|| anyhow!("not a ZIP or RAR"))? {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).context("not a valid ZIP")?;
            for i in 0..zip.len() {
                let e = zip.by_index_raw(i).map_err(zip_error)?;
                if e.is_dir() {
                    continue;
                }
                if e.encrypted() {
                    return Err(anyhow!("The archive is password-protected"));
                }
                let inner = e.name().map(|s| s.to_string()).map_err(zip_error)?;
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
    }
    Ok(out)
}

/// Extract the listed files (inner path → destination file). `progress(i, bytes)` while writing file i.
#[cfg_attr(not(windows), allow(dead_code))] // games
pub fn extract(path: &Path, files: &[(String, PathBuf)], progress: &mut dyn FnMut(usize, u64)) -> Result<()> {
    let index: std::collections::HashMap<&str, usize> = files.iter().enumerate().map(|(i, (inner, _))| (inner.as_str(), i)).collect();
    let mut done = vec![false; files.len()];
    match format(path).ok_or_else(|| anyhow!("not a ZIP or RAR"))? {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path)?).context("not a valid ZIP")?;
            let mut buf = vec![0u8; 4 << 20];
            for n in 0..zip.len() {
                let mut e = zip.by_index(n).map_err(zip_error)?;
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
        let entries = list(&path).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["a.jpg", "b.mp4"]);
        let mut got = Vec::new();
        for_each(&path, &entries, &dir, |e, r| {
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
