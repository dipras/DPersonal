//! Vault contents. Stored encrypted in index.bin.

use serde::{Deserialize, Serialize};

use crate::crypto;
use crate::shared::now;

pub const INDEX_VERSION: u32 = 2;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// v1 only: source subfolder in Inbox.
    #[serde(default)]
    pub folder: String,
    /// Album id; None = Unsorted.
    #[serde(default)]
    pub album: Option<String>,
    /// Own tags; only used while Unsorted (albums carry their own tags).
    #[serde(default)]
    pub tags: Vec<String>,
    pub kind: Kind,
    pub mime: String,
    pub size: u64,
    pub added: u64,
    pub modified: u64,
    pub sha256: String,
    #[serde(default)]
    pub thumb: Option<String>,
    /// Subtitle files added to a video.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subs: Vec<Sub>,
    /// Where a video was left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<Resume>,
    /// What the file is made of. Filled in by a background pass (probe.rs), so older items get it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaInfo>,
}

/// Size and codecs of a photo or video. `w == 0`: looked at, but could not be read (not tried again).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct MediaInfo {
    pub w: u32,
    pub h: u32,
    /// Seconds; 0 for photos.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dur: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fps: f32,
    /// Degrees the stored picture is turned when shown (90, 180, 270): phone videos. `w`/`h` are as shown.
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub rot: u16,
    /// As mpv names them: h264, hevc, av1, aac, ac3 ...
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vcodec: String,
    /// e.g. "Main 10".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vprofile: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub acodec: String,
    /// Videos: object id of the filmstrip (a few frames side by side) shown while hovering or holding a tile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip: Option<String>,
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

impl MediaInfo {
    pub fn known(&self) -> bool {
        self.w > 0 && self.h > 0
    }

    /// "1920×1080  ·  1080p" (the name is left out when it only repeats the height).
    pub fn describe(&self) -> Option<String> {
        let label = self.label()?;
        let size = format!("{}×{}", self.w, self.h);
        Some(if label == format!("{}p", self.h) { size } else { format!("{size}  ·  {label}") })
    }

    /// "4K", "1080p" ...: by the long or the short side, so wide films and phone videos count as what people call them.
    pub fn label(&self) -> Option<&'static str> {
        if !self.known() {
            return None;
        }
        let (long, short) = (self.w.max(self.h), self.w.min(self.h));
        Some(if long >= 3840 || short >= 2160 {
            "4K"
        } else if long >= 2560 || short >= 1440 {
            "1440p"
        } else if long >= 1920 || short >= 1080 {
            "1080p"
        } else if long >= 1280 || short >= 720 {
            "720p"
        } else if long >= 854 || short >= 480 {
            "480p"
        } else {
            "SD"
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Resume {
    /// Seconds.
    pub pos: u32,
    pub dur: u32,
    /// When it was watched.
    pub at: u64,
}

impl Resume {
    /// None: nothing to continue (a short clip, just started, or in the credits).
    pub fn new(pos: f64, dur: f64, at: u64) -> Option<Self> {
        let end = (dur * 0.05).clamp(10.0, 300.0);
        (dur >= 60.0 && pos >= 10.0 && pos < dur - end).then_some(Self { pos: pos as u32, dur: dur as u32, at })
    }
}

/// A subtitle file (object `id`).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Sub {
    pub id: String,
    /// Original file name.
    pub name: String,
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Album {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Item id used as cover; falls back to the newest item with a thumbnail.
    #[serde(default)]
    pub cover: Option<String>,
    pub created: u64,
}

/// A game stored in its own VeraCrypt container (object file `id`).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Game {
    pub id: String,
    pub name: String,
    /// Main exe, relative to the container root.
    pub exe: String,
    /// All exes in the game, for changing the main one.
    #[serde(default)]
    pub exes: Vec<String>,
    /// Container size / size of the game files.
    pub size: u64,
    pub content: u64,
    pub added: u64,
    #[serde(default)]
    pub last_played: Option<u64>,
    /// Fixed drive letter (some games store absolute paths). Assigned on add / first mount.
    #[serde(default)]
    pub letter: Option<char>,
    /// Game tags (separate from album/media tags).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Encrypted image objects: chosen cover (JPEG), exe icon (PNG).
    #[serde(default)]
    pub cover: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Index {
    pub version: u32,
    #[serde(default)]
    pub albums: Vec<Album>,
    pub items: Vec<Item>,
    #[serde(default)]
    pub games: Vec<Game>,
}

/// "#Beach  Trip" → "beach trip". None if empty.
pub fn normalize_tag(s: &str) -> Option<String> {
    let t = s.trim().trim_start_matches('#').split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    (!t.is_empty()).then_some(t)
}

impl Index {
    pub fn new() -> Self {
        Self { version: INDEX_VERSION, albums: Vec::new(), items: Vec::new(), games: Vec::new() }
    }

    pub fn album(&self, id: &str) -> Option<&Album> {
        self.albums.iter().find(|a| a.id == id)
    }

    pub fn album_mut(&mut self, id: &str) -> Option<&mut Album> {
        self.albums.iter_mut().find(|a| a.id == id)
    }

    pub fn album_by_name(&self, name: &str) -> Option<&Album> {
        let n = name.trim().to_lowercase();
        self.albums.iter().find(|a| a.name.to_lowercase() == n)
    }

    /// Album id for a name (case-insensitive), created if missing.
    pub fn ensure_album(&mut self, name: &str) -> String {
        if let Some(a) = self.album_by_name(name) {
            return a.id.clone();
        }
        let id = crypto::random_id();
        self.albums.push(Album { id: id.clone(), name: name.trim().to_string(), tags: Vec::new(), cover: None, created: now() });
        id
    }

    /// Album for an old (v1) Inbox subfolder: top-level folder name.
    fn album_for_folder(&mut self, folder: &str) -> Option<String> {
        let top = folder.split('/').next().unwrap_or("").trim();
        (!top.is_empty()).then(|| self.ensure_album(top))
    }

    /// Upgrade older indexes. Returns true if anything changed.
    pub fn migrate(&mut self) -> bool {
        if self.version >= INDEX_VERSION {
            return false;
        }
        let folders: Vec<(usize, String)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.album.is_none() && !it.folder.is_empty())
            .map(|(i, it)| (i, it.folder.clone()))
            .collect();
        for (i, folder) in folders {
            self.items[i].album = self.album_for_folder(&folder);
        }
        self.version = INDEX_VERSION;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_labels() {
        let l = |w, h| MediaInfo { w, h, ..Default::default() }.label();
        assert_eq!(l(3840, 2160), Some("4K"));
        assert_eq!(l(4096, 1716), Some("4K")); // wide cinema crop
        assert_eq!(l(1920, 1080), Some("1080p"));
        assert_eq!(l(1920, 800), Some("1080p"));
        assert_eq!(l(1080, 1920), Some("1080p")); // phone, upright
        assert_eq!(l(1280, 720), Some("720p"));
        assert_eq!(l(854, 480), Some("480p"));
        assert_eq!(l(640, 360), Some("SD"));
        assert_eq!(l(0, 0), None);
    }

    #[test]
    fn media_info_is_optional_in_old_indexes() {
        // An item written before media existed still loads, and a missing value is not written back.
        let old = r#"{"id":"a","name":"n","kind":"video","mime":"video/mp4","size":1,"added":1,"modified":1,"sha256":"x"}"#;
        let it: Item = serde_json::from_str(old).unwrap();
        assert!(it.media.is_none());
        assert!(!serde_json::to_string(&it).unwrap().contains("media"));
        let mut it = it;
        it.media = Some(MediaInfo { w: 1920, h: 1080, dur: 61.5, ..Default::default() });
        let back: Item = serde_json::from_str(&serde_json::to_string(&it).unwrap()).unwrap();
        assert_eq!(back.media, it.media);
    }

    #[test]
    fn tags_and_album_names() {
        assert_eq!(normalize_tag("  #Road   Trip "), Some("road trip".into()));
        assert_eq!(normalize_tag(" # "), None);
        let mut idx = Index::new();
        let a = idx.ensure_album("Bali");
        assert_eq!(idx.ensure_album(" bali "), a);
        assert_eq!(idx.albums.len(), 1);
        assert_eq!(idx.album_for_folder(""), None);
    }

    #[test]
    fn resume_points() {
        assert_eq!(Resume::new(100.0, 3600.0, 7), Some(Resume { pos: 100, dur: 3600, at: 7 }));
        for (pos, dur) in [(5.0, 3600.0), (3500.0, 3600.0), (3600.0, 3600.0), (20.0, 40.0), (0.0, 0.0), (f64::NAN, 100.0)] {
            assert_eq!(Resume::new(pos, dur, 7), None, "{pos} of {dur}");
        }
    }

    #[test]
    fn items_without_tags_field_still_load() {
        let json = r#"{"version":2,"albums":[],"items":[
            {"id":"a","name":"1.jpg","kind":"image","mime":"image/jpeg","size":1,"added":0,"modified":0,"sha256":""}]}"#;
        let idx: Index = serde_json::from_str(json).unwrap();
        assert!(idx.items[0].tags.is_empty() && idx.items[0].resume.is_none());
    }

    #[test]
    fn migrate_v1_folders_to_albums() {
        let json = r#"{"version":1,"items":[
            {"id":"a","name":"1.jpg","folder":"Bali/Day 1","kind":"image","mime":"image/jpeg","size":1,"added":0,"modified":0,"sha256":""},
            {"id":"b","name":"2.jpg","folder":"","kind":"image","mime":"image/jpeg","size":1,"added":0,"modified":0,"sha256":""}]}"#;
        let mut idx: Index = serde_json::from_str(json).unwrap();
        assert!(idx.migrate());
        assert!(!idx.migrate());
        assert_eq!(idx.albums.len(), 1);
        assert_eq!(idx.albums[0].name, "Bali");
        assert_eq!(idx.items[0].album.as_deref(), Some(idx.albums[0].id.as_str()));
        assert_eq!(idx.items[1].album, None);
    }
}
