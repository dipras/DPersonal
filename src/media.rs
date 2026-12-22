use std::path::Path;

use crate::index::Kind;

pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jfif", "png", "gif", "webp", "bmp", "avif", "heic", "heif", "tif", "tiff", "mp4", "m4v", "webm", "mov", "mkv",
    "avi", "wmv", "flv", "3gp", "ts", "m2ts", "mts", "mpg", "mpeg", "ogv",
];

/// Detect media by extension; other files are skipped.
pub fn classify(path: &Path) -> Option<(Kind, &'static str)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let r = match ext.as_str() {
        "jpg" | "jpeg" | "jfif" => (Kind::Image, "image/jpeg"),
        "png" => (Kind::Image, "image/png"),
        "gif" => (Kind::Image, "image/gif"),
        "webp" => (Kind::Image, "image/webp"),
        "bmp" => (Kind::Image, "image/bmp"),
        "avif" => (Kind::Image, "image/avif"),
        "heic" => (Kind::Image, "image/heic"),
        "heif" => (Kind::Image, "image/heif"),
        "tif" | "tiff" => (Kind::Image, "image/tiff"),
        "mp4" | "m4v" => (Kind::Video, "video/mp4"),
        "webm" => (Kind::Video, "video/webm"),
        "mov" => (Kind::Video, "video/quicktime"),
        "mkv" => (Kind::Video, "video/x-matroska"),
        "avi" => (Kind::Video, "video/x-msvideo"),
        "wmv" => (Kind::Video, "video/x-ms-wmv"),
        "flv" => (Kind::Video, "video/x-flv"),
        "3gp" => (Kind::Video, "video/3gpp"),
        "ts" | "m2ts" | "mts" => (Kind::Video, "video/mp2t"),
        "mpg" | "mpeg" => (Kind::Video, "video/mpeg"),
        "ogv" => (Kind::Video, "video/ogg"),
        _ => return None,
    };
    Some(r)
}
