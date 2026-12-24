//! Background pass: size and codecs of the photos and videos that don't have them yet, and a
//! thumbnail for every video without one.
//!
//! New photos get theirs at import; videos (and everything from before) are looked at here, a few
//! seconds after the import ends. It reads through the same decrypting path as the player, one file at a
//! time, so it stays out of the way.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::index::{Kind, MediaInfo};
use crate::object;
use crate::player::{Probed, Prober};
use crate::shared::{Session, Shared};
use crate::thumbs;

const PHOTO_LIMIT: u64 = 200 * 1024 * 1024;
/// Written to the index every this many items, so a long first pass survives a restart.
const SAVE_EVERY: usize = 25;
const RETRY_AFTER: Duration = Duration::from_secs(60);
const NO_FRAME_RETRY: Duration = Duration::from_secs(24 * 3600);

pub fn spawn(st: Arc<Shared>) {
    std::thread::spawn(move || {
        let mut prober: Option<Prober> = None;
        let mut no_mpv = false;
        let mut retry: HashMap<String, Instant> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(3));
            if st.importing.load(Ordering::SeqCst) {
                continue;
            }
            for sess in [st.public(), st.private()].into_iter().flatten() {
                pass(&st, &sess, &mut prober, &mut no_mpv, &mut retry);
            }
        }
    });
}

fn pass(st: &Arc<Shared>, sess: &Arc<Session>, prober: &mut Option<Prober>, no_mpv: &mut bool, retry: &mut HashMap<String, Instant>) {
    // (id, kind, size, needs its size and codecs, needs a thumbnail, needs a filmstrip)
    let todo: Vec<(String, Kind, u64, bool, bool, bool)> = sess
        .index
        .lock()
        .unwrap()
        .items
        .iter()
        .filter_map(|i| {
            let need_media = i.media.is_none();
            // A video that didn't open (no usable size) is not opened again just for a picture.
            let opens = i.kind == Kind::Video && i.media.as_ref().is_none_or(|m| m.known());
            let need_thumb = opens && i.thumb.is_none();
            let need_strip = opens && i.media.as_ref().is_none_or(|m| m.strip.is_none());
            let due = retry.get(&i.id).is_none_or(|t| t.elapsed() > RETRY_AFTER);
            ((need_media || need_thumb || need_strip) && due).then(|| (i.id.clone(), i.kind, i.size, need_media, need_thumb, need_strip))
        })
        .collect();
    let mut found: Vec<(String, MediaInfo)> = Vec::new();
    let flush = |found: &mut Vec<(String, MediaInfo)>| {
        if sess.set_media(std::mem::take(found)).is_ok() {
            st.bump_index();
        }
    };
    for (id, kind, size, need_media, need_thumb, need_strip) in todo {
        if !st.is_current(sess) || st.importing.load(Ordering::SeqCst) {
            break;
        }
        let info = match kind {
            Kind::Image => Some(photo(sess, &id, size)),
            Kind::Video => {
                if *no_mpv {
                    continue;
                }
                if prober.is_none() {
                    match Prober::new(st.clone()) {
                        Ok(p) => *prober = Some(p),
                        Err(e) => {
                            eprintln!("probe: libmpv unavailable, video sizes are skipped: {e:#}");
                            *no_mpv = true;
                            continue;
                        }
                    }
                }
                let (probed, pics) = prober.as_mut().unwrap().probe_frame(sess, &id, need_thumb, need_strip);
                let mut strip_id = None;
                if need_strip {
                    let frames: Vec<image::DynamicImage> =
                        pics.strip.into_iter().filter_map(|(w, h, d)| image::RgbImage::from_raw(w, h, d)).map(image::DynamicImage::ImageRgb8).collect();
                    strip_id = thumbs::strip_jpeg(&frames).and_then(|jpeg| sess.store_blob(&jpeg).ok());
                    if strip_id.is_none() {
                        retry.insert(id.clone(), Instant::now() + NO_FRAME_RETRY);
                    }
                }
                if need_thumb {
                    match pics.thumb.and_then(|(w, h, rgb)| image::RgbImage::from_raw(w, h, rgb)).and_then(|img| thumbs::jpeg_thumb(&image::DynamicImage::ImageRgb8(img))) {
                        Some(jpeg) => {
                            if sess.set_thumb(&id, &jpeg).is_ok() {
                                st.bump_index();
                            }
                        }
                        // No picture (sound only, or it didn't decode): not again during this run.
                        None => {
                            retry.insert(id.clone(), Instant::now() + NO_FRAME_RETRY);
                        }
                    }
                }
                match probed {
                    // Its numbers are saved below (strip and all); a video that already has them only gets the strip.
                    Probed::Found(mut i) => {
                        if need_media {
                            i.strip = strip_id;
                        } else if let Some(s) = strip_id {
                            let _ = sess.set_strip(&id, s);
                            st.bump_index();
                        }
                        Some(i)
                    }
                    Probed::Unreadable => Some(MediaInfo::default()),
                    Probed::Skipped => None,
                }
            }
        };
        match info {
            Some(i) if need_media => found.push((id, i)),
            Some(_) => {}
            None => {
                retry.insert(id, Instant::now());
            }
        }
        if found.len() >= SAVE_EVERY {
            flush(&mut found);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    flush(&mut found);
}

fn photo(sess: &Session, id: &str, size: u64) -> MediaInfo {
    if size > PHOTO_LIMIT {
        return MediaInfo::default();
    }
    object::read_all(sess.key(), id, &sess.vault.object_path(id))
        .ok()
        .and_then(|b| thumbs::image_dims(&b))
        .map(|(w, h)| MediaInfo { w, h, ..Default::default() })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto;
    use crate::index::Item;

    fn photo_item(sess: &Session, name: &str, bytes: &[u8]) -> String {
        let id = crypto::random_id();
        object::encrypt_to(sess.key(), &id, bytes, bytes.len() as u64, &sess.vault.object_path(&id)).unwrap();
        sess.index.lock().unwrap().items.push(Item {
            id: id.clone(),
            name: name.into(),
            folder: String::new(),
            album: None,
            tags: Vec::new(),
            kind: Kind::Image,
            mime: "image/png".into(),
            size: bytes.len() as u64,
            added: 1,
            modified: 1,
            sha256: id.clone(),
            thumb: None,
            subs: Vec::new(),
            resume: None,
            media: None,
        });
        id
    }

    #[test]
    fn old_photos_get_their_size_and_broken_ones_are_not_retried() {
        let dir = std::env::temp_dir().join(format!("dpv-probe-{}", crypto::random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let st = Arc::new(Shared::for_test(&dir));
        crate::library::setup(&st, &dir.join("lib"), false).unwrap();
        let sess = st.public().unwrap();

        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(30, 20).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let good = photo_item(&sess, "a.png", &png);
        let bad = photo_item(&sess, "b.png", b"not a picture");

        let (mut prober, mut no_mpv, mut retry) = (None, false, HashMap::new());
        pass(&st, &sess, &mut prober, &mut no_mpv, &mut retry);
        let media = |id: &str| sess.find(id).unwrap().media;
        assert_eq!(media(&good), Some(MediaInfo { w: 30, h: 20, ..Default::default() }));
        let broken = media(&bad).expect("looked at, so it is not tried on every start");
        assert!(!broken.known());

        // Nothing left to do: a second pass changes nothing.
        let before = sess.index.lock().unwrap().items.len();
        pass(&st, &sess, &mut prober, &mut no_mpv, &mut retry);
        assert_eq!(sess.index.lock().unwrap().items.len(), before);
        assert!(prober.is_none(), "no video, no mpv started");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
