//! Subtitles: files kept next to a video (SRT, VTT, ASS/SSA) and text tracks inside MKV/WebM.
//!
//! The desktop player reads all of them itself. Browsers only know WebVTT, so the server converts here;
//! ASS keeps its text but loses its styling, and picture subtitles (PGS, VobSub) are left out.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use matroska_demuxer::{ContentCompAlgo, ContentEncodingValue, Frame, MatroskaFile, TrackEntry, TrackType};

use crate::object::ObjectReader;

pub const EXTENSIONS: &[&str] = &["srt", "vtt", "ass", "ssa"];
pub const MAX_SIZE: u64 = 20 << 20;

/// WebVTT by track number.
pub type Tracks = HashMap<u64, String>;

fn ext(name: &str) -> String {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn stem(name: &str) -> String {
    Path::new(name).file_stem().map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default()
}

pub fn is_sub(path: &Path) -> bool {
    EXTENSIONS.contains(&ext(&path.to_string_lossy()).as_str())
}

/// What follows the video's name in the subtitle's: "Film.mkv" + "Film.en.srt" → ".en". None: not for this video.
fn suffix(video: &str, sub: &str) -> Option<String> {
    let (v, s) = (stem(video).to_lowercase(), stem(sub).to_lowercase());
    let rest = s.strip_prefix(&v).filter(|_| !v.is_empty())?;
    // Digits: more likely another episode than a language.
    let ok = rest.is_empty() || (!rest.starts_with(char::is_alphanumeric) && !rest.contains(|c: char| c.is_ascii_digit()));
    ok.then(|| rest.to_string())
}

pub fn matches(video: &str, sub: &str) -> bool {
    suffix(video, sub).is_some()
}

/// Name for subtitle `sub` of `video` when the video is saved as `stem`: "Film.en.srt" → "Film (2).en.srt".
pub fn name_for(video: &str, sub: &str, stem: &str) -> String {
    let (base, ext) = sub.rsplit_once('.').unwrap_or((sub, "srt"));
    match suffix(video, sub) {
        Some(rest) => format!("{stem}{rest}.{ext}"),
        None => format!("{stem}.{base}.{ext}"),
    }
}

fn language(code: &str) -> Option<&'static str> {
    Some(match code.split('-').next()?.to_ascii_lowercase().as_str() {
        "id" | "ind" | "in" => "Indonesian",
        "en" | "eng" => "English",
        "ms" | "may" | "msa" => "Malay",
        "ja" | "jpn" | "jp" => "Japanese",
        "ko" | "kor" => "Korean",
        "zh" | "chi" | "zho" => "Chinese",
        "th" | "tha" => "Thai",
        "vi" | "vie" => "Vietnamese",
        "ar" | "ara" => "Arabic",
        "es" | "spa" => "Spanish",
        "pt" | "por" => "Portuguese",
        "fr" | "fre" | "fra" => "French",
        "de" | "ger" | "deu" => "German",
        "it" | "ita" => "Italian",
        "nl" | "dut" | "nld" => "Dutch",
        "ru" | "rus" => "Russian",
        _ => return None,
    })
}

/// Menu text for a subtitle file: its language if the name says so.
pub fn file_label(video: &str, sub: &str) -> String {
    let Some(rest) = suffix(video, sub) else { return stem(sub) };
    let parts: Vec<&str> = rest.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return "Subtitle".into();
    }
    parts.iter().map(|p| language(p).unwrap_or(p)).collect::<Vec<_>>().join(" ")
}

/// Menu text for a track inside the video.
pub fn track_label(title: Option<&str>, lang: Option<&str>, n: u64) -> String {
    let lang = lang.filter(|l| !l.is_empty() && *l != "und").map(|l| language(l).unwrap_or(l));
    match (title.map(str::trim).filter(|t| !t.is_empty()), lang) {
        (Some(t), Some(l)) if !t.to_lowercase().contains(&l.to_lowercase()) => format!("{l} ({t})"),
        (Some(t), _) => t.to_string(),
        (None, Some(l)) => l.to_string(),
        (None, None) => format!("Track {n}"),
    }
}

// ------------------------------------------------------------ text → WebVTT

/// UTF-8, UTF-16 with a byte order mark, else Latin-1.
fn decode(b: &[u8]) -> String {
    let wide = |f: fn([u8; 2]) -> u16| String::from_utf16_lossy(&b[2..].chunks_exact(2).map(|c| f([c[0], c[1]])).collect::<Vec<_>>());
    match b {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        _ => match std::str::from_utf8(b) {
            Ok(s) => s.trim_start_matches('\u{feff}').to_string(),
            Err(_) => b.iter().map(|&c| c as char).collect(),
        },
    }
}

/// Keeps <i> <b> <u>; drops other tags and {\an8}-style codes; no blank lines (they would end the cue).
fn clean(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        match c {
            '<' => {
                let tag = after.find('>').map(|e| &after[..e]).filter(|t| t.trim_start_matches('/').starts_with(|c: char| c.is_ascii_alphabetic()));
                if let Some(t) = tag {
                    let l = t.to_ascii_lowercase();
                    if matches!(l.trim_start_matches('/'), "i" | "b" | "u") {
                        out.push_str(&format!("<{l}>"));
                    }
                    rest = &after[t.len() + 1..];
                    continue;
                }
                out.push_str("&lt;");
            }
            '{' if after.starts_with('\\') && after.contains('}') => {
                rest = &after[after.find('}').unwrap() + 1..];
                continue;
            }
            '>' => out.push_str("&gt;"),
            '&' if !["amp;", "lt;", "gt;", "nbsp;"].iter().any(|e| after.starts_with(e)) => out.push_str("&amp;"),
            '\r' => {}
            c => out.push(c),
        }
        rest = after;
    }
    out.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// Text field of an ASS event. None: a drawing, not text.
fn ass_text(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('{') {
        let Some(len) = rest[a..].find('}') else { break };
        let code = &rest[a..a + len];
        if code.match_indices("\\p").any(|(i, _)| code[i + 2..].starts_with(|c: char| ('1'..='9').contains(&c))) {
            return None;
        }
        out.push_str(&rest[..a]);
        rest = &rest[a + len + 1..];
    }
    out.push_str(rest);
    Some(clean(&out.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ")))
}

/// "1:02:03,450" / "02:03.45" → ms.
fn parse_time(s: &str) -> Option<u64> {
    let (hms, frac) = s.trim().split_once([',', '.']).unwrap_or((s.trim(), "0"));
    let mut secs = 0u64;
    for p in hms.split(':') {
        secs = secs.checked_mul(60)?.checked_add(p.trim().parse().ok()?)?;
    }
    let digits: String = frac.chars().take_while(char::is_ascii_digit).chain("000".chars()).take(3).collect();
    secs.checked_mul(1000)?.checked_add(digits.parse().ok()?)
}

fn time(ms: u64) -> String {
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// (start ms, end ms, cleaned text)
type Cue = (u64, u64, String);

fn write_vtt(mut cues: Vec<Cue>) -> String {
    cues.sort_by_key(|c| c.0);
    let mut out = String::from("WEBVTT\n\n");
    for (a, b, text) in cues.iter().filter(|(a, b, t)| b > a && !t.is_empty()) {
        out.push_str(&format!("{} --> {}\n{text}\n\n", time(*a), time(*b)));
    }
    out
}

fn srt_cues(s: &str) -> Vec<Cue> {
    let mut out = Vec::new();
    let mut lines = s.lines();
    while let Some(l) = lines.next() {
        let Some((a, b)) = l.split_once("-->") else { continue };
        let (Some(a), Some(b)) = (parse_time(a), b.split_whitespace().next().and_then(parse_time)) else { continue };
        let text: Vec<&str> = lines.by_ref().take_while(|l| !l.trim().is_empty()).collect();
        out.push((a, b, clean(&text.join("\n"))));
    }
    out
}

fn ass_cues(s: &str) -> Vec<Cue> {
    let mut out = Vec::new();
    // Usual column order, unless the [Events] section names another.
    let (mut start, mut end, mut n) = (1, 2, 10);
    let mut events = false;
    for l in s.lines().map(str::trim) {
        if l.starts_with('[') {
            events = l.eq_ignore_ascii_case("[events]");
        } else if let Some(f) = l.strip_prefix("Format:").filter(|_| events) {
            let cols: Vec<String> = f.split(',').map(|c| c.trim().to_lowercase()).collect();
            let at = |name: &str| cols.iter().position(|c| c == name);
            if let (Some(a), Some(b)) = (at("start"), at("end")) {
                (start, end, n) = (a, b, cols.len());
            }
        } else if let Some(d) = l.strip_prefix("Dialogue:").filter(|_| events) {
            let f: Vec<&str> = d.splitn(n, ',').collect();
            if f.len() != n || start >= n || end >= n {
                continue;
            }
            if let (Some(a), Some(b), Some(t)) = (parse_time(f[start]), parse_time(f[end]), ass_text(f[n - 1])) {
                out.push((a, b, t));
            }
        }
    }
    out
}

/// A subtitle file as WebVTT.
pub fn to_vtt(name: &str, data: &[u8]) -> String {
    let s = decode(data).replace("\r\n", "\n").replace('\r', "\n");
    match ext(name).as_str() {
        "vtt" if s.starts_with("WEBVTT") => s,
        "ass" | "ssa" => write_vtt(ass_cues(&s)),
        _ => write_vtt(srt_cues(&s)),
    }
}

/// Refuse files that hold no subtitles before they are stored.
pub fn check(name: &str, data: &[u8]) -> Result<()> {
    if data.len() as u64 > MAX_SIZE {
        bail!("Subtitle file is too big");
    }
    if !is_sub(Path::new(name)) || !to_vtt(name, data).contains("-->") {
        bail!("No subtitles in this file (use SRT, VTT, ASS or SSA)");
    }
    Ok(())
}

// ------------------------------------------------------------ inside MKV / WebM

/// An object as a seekable file. `stop` ends reading, and is set when reading fails.
pub struct ObjectFile<F> {
    reader: ObjectReader,
    pos: u64,
    chunk: Option<(u64, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    allowed: F,
}

impl<F: Fn() -> bool> ObjectFile<F> {
    /// `allowed` is asked before every chunk (vault still open?).
    pub fn new(reader: ObjectReader, stop: Arc<AtomicBool>, allowed: F) -> Self {
        Self { reader, pos: 0, chunk: None, stop, allowed }
    }
}

impl<F: Fn() -> bool> Read for ObjectFile<F> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.reader.len() || out.is_empty() {
            return Ok(0);
        }
        let cs = self.reader.chunk_size();
        let i = self.pos / cs;
        if self.chunk.as_ref().map(|c| c.0) != Some(i) {
            if self.stop.load(Ordering::Relaxed) || !(self.allowed)() {
                self.stop.store(true, Ordering::Relaxed);
                return Err(io::Error::other("stopped"));
            }
            let data = self.reader.read_chunk(i).map_err(|e| {
                self.stop.store(true, Ordering::Relaxed);
                io::Error::other(e.to_string())
            })?;
            self.chunk = Some((i, data));
        }
        let data = &self.chunk.as_ref().unwrap().1[(self.pos - i * cs) as usize..];
        let n = data.len().min(out.len());
        out[..n].copy_from_slice(&data[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl<F> Seek for ObjectFile<F> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => self.reader.len().checked_add_signed(d),
        };
        self.pos = pos.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}

pub fn has_tracks(mime: &str) -> bool {
    matches!(mime, "video/x-matroska" | "video/webm")
}

pub struct Track {
    pub number: u64,
    pub label: String,
    pub lang: String,
}

pub struct Info {
    pub subs: Vec<Track>,
    /// Audio format when no audio track can be decoded by browsers.
    pub silent: Option<&'static str>,
}

fn is_text(t: &TrackEntry) -> bool {
    t.track_type() == TrackType::Subtitle && (t.codec_id().starts_with("S_TEXT/") || matches!(t.codec_id(), "S_ASS" | "S_SSA"))
}

/// Surround formats browsers don't ship a decoder for.
fn undecodable(codec: &str) -> Option<&'static str> {
    ["A_AC3", "A_EAC3", "A_DTS", "A_TRUEHD", "A_MLP"].iter().zip(["AC-3", "E-AC-3", "DTS", "TrueHD", "MLP"]).find(|(p, _)| codec.starts_with(**p)).map(|(_, n)| n)
}

fn open<R: Read + Seek>(r: R) -> Result<MatroskaFile<R>> {
    MatroskaFile::open(r).map_err(|e| anyhow!("can't read the video's tracks ({e})"))
}

/// Tracks, from the file header only.
pub fn info<R: Read + Seek>(r: R) -> Result<Info> {
    let mkv = open(r)?;
    let subs = mkv.tracks().iter().filter(|t| is_text(t)).enumerate().map(|(i, t)| {
        // Matroska: no language means English.
        let lang = t.language_bcp47().or(t.language()).unwrap_or("eng").to_string();
        Track { number: t.track_number().get(), label: track_label(t.name(), Some(&lang), i as u64 + 1), lang }
    });
    let subs = subs.collect();
    let audio: Vec<_> = mkv.tracks().iter().filter(|t| t.track_type() == TrackType::Audio).map(|t| undecodable(t.codec_id())).collect();
    let silent = if audio.iter().all(Option::is_some) { audio.first().copied().flatten() } else { None };
    Ok(Info { subs, silent })
}

/// Undo the track's compression.
fn unpack(t: &TrackEntry, data: &[u8]) -> Option<Vec<u8>> {
    let mut data = data.to_vec();
    for e in t.content_encodings().unwrap_or_default().iter().rev() {
        let ContentEncodingValue::Compression(c) = e.encoding() else { return None };
        data = match c.algo() {
            ContentCompAlgo::Zlib => {
                let mut out = Vec::new();
                flate2::read::ZlibDecoder::new(data.as_slice()).take(MAX_SIZE).read_to_end(&mut out).ok()?;
                out
            }
            ContentCompAlgo::Stripping => [c.settings().unwrap_or_default(), &data].concat(),
            _ => return None,
        };
    }
    Some(data)
}

/// Every text track as WebVTT. Reads the whole file: subtitles are spread all over it.
pub fn extract<R: Read + Seek>(r: R, stop: &AtomicBool) -> Result<Tracks> {
    let mut mkv = open(r)?;
    let tracks: HashMap<u64, TrackEntry> = mkv.tracks().iter().filter(|t| is_text(t)).map(|t| (t.track_number().get(), t.clone())).collect();
    let scale = mkv.info().timestamp_scale().get() as f64 / 1e6;
    let ms = |t: u64| (t as f64 * scale) as u64;
    let mut cues: HashMap<u64, Vec<Cue>> = tracks.keys().map(|n| (*n, Vec::new())).collect();
    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).map_err(|e| anyhow!("can't read the subtitles ({e})"))? {
        let Some(t) = tracks.get(&frame.track) else { continue };
        let Some(raw) = unpack(t, &frame.data) else { continue };
        let text = decode(&raw);
        let text = if t.codec_id().ends_with("ASS") || t.codec_id().ends_with("SSA") {
            // ReadOrder, Layer, Style, Name, MarginL, MarginR, MarginV, Effect, Text
            text.splitn(9, ',').nth(8).and_then(ass_text)
        } else {
            Some(clean(&text))
        };
        if let Some(text) = text {
            let start = ms(frame.timestamp);
            cues.get_mut(&frame.track).unwrap().push((start, start + frame.duration.map_or(4000, ms), text));
        }
    }
    // The demuxer takes a read error for the end of the file.
    if stop.load(Ordering::Relaxed) {
        bail!("reading stopped");
    }
    Ok(cues.into_iter().map(|(n, c)| (n, write_vtt(c))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_videos() {
        for (v, s, want) in [
            ("Film.mkv", "film.srt", Some("Subtitle")),
            ("Film.mkv", "Film.id.srt", Some("Indonesian")),
            ("Film (2020).mkv", "Film (2020).en.forced.ass", Some("English forced")),
            ("Film.mkv", "Filmography.srt", None),
            ("Show.mkv", "Show - 02.srt", None),
            ("Film.mkv", "Other.srt", None),
        ] {
            assert_eq!(matches(v, s).then(|| file_label(v, s)).as_deref(), want, "{v} + {s}");
        }
        assert_eq!(track_label(Some("Signs"), Some("eng"), 1), "English (Signs)");
        assert_eq!(track_label(Some("English SDH"), Some("eng"), 1), "English SDH");
        assert_eq!(track_label(None, Some("und"), 2), "Track 2");
    }

    #[test]
    fn converts_to_vtt() {
        let srt = "\u{feff}1\r\n00:00:01,500 --> 00:00:03,000\r\n{\\an8}<font color=\"red\">Tom</font> & <I>Jerry</I>\r\n1 < 2\r\n\r\n2\r\n01:00:00,000 --> 01:00:01,000 X1:5\r\nBye\r\n";
        let want = "WEBVTT\n\n00:00:01.500 --> 00:00:03.000\nTom &amp; <i>Jerry</i>\n1 &lt; 2\n\n01:00:00.000 --> 01:00:01.000\nBye\n\n";
        assert_eq!(to_vtt("a.srt", srt.as_bytes()), want);
        let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain(srt[3..].encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(to_vtt("a.SRT", &utf16), want);
        assert!(to_vtt("a.srt", b"1\n00:00:01,000 --> 00:00:02,000\ncaf\xe9\n").contains("café"));

        let ass = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
            Dialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,{\\b1}Hello, {\\i1}you\\Nthere\n\
            Dialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,{\\p1}m 0 0 l 5 5\n";
        assert_eq!(to_vtt("a.ass", ass.as_bytes()), "WEBVTT\n\n00:00:01.000 --> 00:00:02.500\nHello, you\nthere\n\n");
        assert!(check("a.srt", b"not subtitles").is_err());
    }
}
