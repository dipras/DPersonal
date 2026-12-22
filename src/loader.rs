//! Background workers that decrypt and decode thumbnails and full images.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use eframe::egui::ColorImage;
use image::DynamicImage;

use crate::object;
use crate::shared::Shared;
use crate::thumbs;

pub enum Done {
    /// (thumbnail object id, image or None on failure)
    Thumb(String, Option<ColorImage>),
    /// (item id, result)
    Full(String, Result<ColorImage, String>),
}

pub struct Loader {
    thumb_tx: Sender<String>,
    full_tx: Sender<(String, u32)>,
    pub rx: Receiver<Done>,
}

fn to_color_image(img: DynamicImage) -> ColorImage {
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
}

impl Loader {
    pub fn new(shared: Arc<Shared>, thumb_workers: usize) -> Self {
        let (done_tx, rx) = mpsc::channel();

        let (thumb_tx, thumb_rx) = mpsc::channel::<String>();
        let thumb_rx = Arc::new(Mutex::new(thumb_rx));
        for _ in 0..thumb_workers.max(1) {
            let (rx, tx, st) = (thumb_rx.clone(), done_tx.clone(), shared.clone());
            std::thread::spawn(move || loop {
                let Ok(tid) = rx.lock().unwrap().recv() else { return };
                let img = load_thumb(&st, &tid);
                if tx.send(Done::Thumb(tid, img)).is_err() {
                    return;
                }
                st.notify();
            });
        }

        // Full images get their own worker so they don't queue behind thumbnails.
        let (full_tx, full_rx) = mpsc::channel::<(String, u32)>();
        {
            let (tx, st) = (done_tx, shared);
            std::thread::spawn(move || {
                while let Ok((id, max_side)) = full_rx.recv() {
                    let res = load_full(&st, &id, max_side);
                    if tx.send(Done::Full(id, res)).is_err() {
                        return;
                    }
                    st.notify();
                }
            });
        }

        Self { thumb_tx, full_tx, rx }
    }

    pub fn thumb(&self, thumb_id: String) {
        let _ = self.thumb_tx.send(thumb_id);
    }

    pub fn full(&self, item_id: String, max_side: u32) {
        let _ = self.full_tx.send((item_id, max_side));
    }
}

fn load_thumb(st: &Shared, tid: &str) -> Option<ColorImage> {
    let sess = st.session()?;
    let bytes = object::read_all(sess.key(), tid, &sess.vault.object_path(tid)).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    Some(to_color_image(img))
}

fn load_full(st: &Shared, id: &str, max_side: u32) -> Result<ColorImage, String> {
    let sess = st.session().ok_or("Vault is locked")?;
    let bytes = object::read_all(sess.key(), id, &sess.vault.object_path(id)).map_err(|e| format!("{e:#}"))?;
    let mut img = thumbs::decode_image(&bytes).map_err(|e| format!("{e:#}"))?;
    drop(bytes);
    if img.width() > max_side || img.height() > max_side {
        img = img.resize(max_side, max_side, image::imageops::FilterType::Triangle);
    }
    Ok(to_color_image(img))
}
