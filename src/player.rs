//! Opening songs: the built-in decoders (see `builtin`) always, and mozvox-core when its
//! library is found beside the program, which adds its formats (module and chip music, game
//! music, WMA, APE, Opus, MIDI, and hundreds more).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::builtin;
use crate::core;
pub use crate::core::{Chapter, Picture, PlaylistEntry, State};
use crate::util;

enum Backend {
    Core(core::Player),
    Builtin(builtin::Player),
}

/// An open song. Its methods are safe for concurrent use, but not after `close`.
pub struct Player {
    b: Backend,
    pub rate: u32,
    pub channels: u32,
}

/// Where a song is decoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decoder {
    Builtin,
    Core,
}

macro_rules! each {
    ($s:expr, $p:ident => $e:expr) => {
        match &$s.b {
            Backend::Core($p) => $e,
            Backend::Builtin($p) => $e,
        }
    };
}

/// Whether the core library is loaded and knows `ext`.
fn core_has(ext: &str) -> bool {
    core_extensions().contains(ext)
}

fn core_extensions() -> &'static HashSet<String> {
    static E: OnceLock<HashSet<String>> = OnceLock::new();
    E.get_or_init(|| {
        if core::load().is_ok() {
            core::extensions()
        } else {
            HashSet::new()
        }
    })
}

/// Whether mozvox-core was found and loaded.
pub fn has_core() -> bool {
    core::load().is_ok()
}

/// The extensions of the songs that can be opened: the built-in ones, and those of
/// mozvox-core when it is there.
pub fn extensions() -> &'static HashSet<String> {
    static E: OnceLock<HashSet<String>> = OnceLock::new();
    E.get_or_init(|| {
        let mut e: HashSet<String> = builtin::EXTENSIONS.iter().map(|s| s.to_string()).collect();
        e.extend(core_extensions().iter().cloned());
        e
    })
}

/// Whether a file with this name can be opened.
pub fn supported(path: &str) -> bool {
    extensions().contains(&util::ext_of(path))
}

impl Player {
    /// Opens a song, detecting its format from the content. mozvox-core, when it is there,
    /// opens what it knows; the built-in decoders open the rest (and anything the core fails on).
    pub fn open(path: &Path) -> Result<Player, String> {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let builtin_ok = builtin::EXTENSIONS.contains(&ext.as_str());
        let mut core_err = None;
        if has_core() && (core_has(&ext) || !builtin_ok) {
            match core::Player::open(path) {
                Ok(p) => {
                    let (rate, channels) = (p.rate, p.channels);
                    return Ok(Player {
                        b: Backend::Core(p),
                        rate,
                        channels,
                    });
                }
                Err(e) => core_err = Some(e),
            }
        }
        if builtin_ok || core_err.is_none() {
            match builtin::Player::open(path) {
                Ok(p) => {
                    let (rate, channels) = (p.rate, p.channels);
                    return Ok(Player {
                        b: Backend::Builtin(p),
                        rate,
                        channels,
                    });
                }
                Err(e) => return Err(core_err.unwrap_or(e)),
            }
        }
        Err(core_err.unwrap_or_else(|| "unsupported format".into()))
    }

    /// Which decoder has the song.
    pub fn decoder(&self) -> Decoder {
        match self.b {
            Backend::Core(_) => Decoder::Core,
            Backend::Builtin(_) => Decoder::Builtin,
        }
    }

    pub fn close(&self) {
        each!(self, p => p.close())
    }

    pub fn play(&self) -> Result<(), String> {
        each!(self, p => p.play())
    }

    pub fn pause(&self) {
        each!(self, p => p.pause())
    }

    pub fn seek_ms(&self, ms: i64) -> Result<(), String> {
        each!(self, p => p.seek_ms(ms))
    }

    /// Decodes up to `frames` frames of interleaved float32 into `buf`; fewer than asked means
    /// the song ended (or is not playing).
    pub fn read(&self, buf: &mut [f32], frames: usize) -> usize {
        each!(self, p => p.read(buf, frames))
    }

    pub fn state(&self) -> State {
        each!(self, p => p.state())
    }

    pub fn position_ms(&self) -> i64 {
        each!(self, p => p.position_ms())
    }

    /// The length, -1 when unknown.
    pub fn duration_ms(&self) -> i64 {
        each!(self, p => p.duration_ms())
    }

    pub fn metadata(&self) -> std::collections::HashMap<String, String> {
        each!(self, p => p.metadata())
    }

    pub fn subsong_count(&self) -> u32 {
        match &self.b {
            Backend::Core(p) => p.subsong_count(),
            Backend::Builtin(_) => 1,
        }
    }

    pub fn lyrics(&self) -> String {
        each!(self, p => p.lyrics())
    }

    pub fn pictures(&self) -> Vec<Picture> {
        each!(self, p => p.pictures())
    }

    pub fn chapters(&self) -> Vec<Chapter> {
        each!(self, p => p.chapters())
    }
}

// ---- playlist files ----

/// Reads a playlist or cue sheet: with mozvox-core, all its formats; without it, M3U, M3U8, PLS,
/// XSPF, WPL, ASX and CUE (the files they name, without track times).
pub fn read_playlist(path: &Path) -> Result<Vec<PlaylistEntry>, String> {
    if has_core() {
        if let Ok(e) = core::read_playlist(path) {
            return Ok(e);
        }
    }
    read_playlist_builtin(path)
}

fn entry(index: usize, path: String) -> PlaylistEntry {
    PlaylistEntry {
        index: index as i64,
        path,
        ..Default::default()
    }
}

/// The text between `<tag>` and `</tag>`, each time it occurs.
fn xml_texts(s: &str, tag: &str) -> Vec<String> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find(&open) {
        let from = i + open.len();
        let Some(j) = rest[from..].find(&close) else {
            break;
        };
        out.push(xml_unescape(rest[from..from + j].trim()));
        rest = &rest[from + j + close.len()..];
    }
    out
}

/// The value of attribute `attr` in every `<tag ...>` element.
fn xml_attrs(s: &str, tag: &str, attr: &str) -> Vec<String> {
    let open = format!("<{tag}");
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.to_lowercase().find(&open.to_lowercase()) {
        let el_end = rest[i..].find('>').map(|e| i + e).unwrap_or(rest.len());
        let el = &rest[i..el_end];
        let lower = el.to_lowercase();
        if let Some(a) = lower.find(&format!("{attr}=")) {
            let v = &el[a + attr.len() + 1..];
            if let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') {
                if let Some(e) = v[1..].find(q) {
                    out.push(xml_unescape(&v[1..1 + e]));
                }
            }
        }
        rest = &rest[el_end.min(rest.len())..];
        if rest.is_empty() {
            break;
        }
        rest = &rest[1.min(rest.len())..];
    }
    out
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A path as a playlist writes it: relative to the playlist's folder, a `file://` address, or
/// absolute. Network addresses are left out.
fn resolve(base: &Path, p: &str) -> Option<String> {
    let p = p.trim();
    if p.is_empty() {
        return None;
    }
    let p = if let Some(rest) = p.strip_prefix("file://") {
        percent_decode(rest)
    } else if p.contains("://") {
        return None;
    } else {
        p.replace('\\', "/")
    };
    let pb = PathBuf::from(&p);
    let pb = if pb.is_absolute() { pb } else { base.join(pb) };
    Some(crate::playlist::clean(&pb).to_string_lossy().into_owned())
}

fn read_playlist_builtin(path: &Path) -> Result<Vec<PlaylistEntry>, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = crate::lyrics::decode(&data);
    let base = path.parent().unwrap_or(Path::new("."));
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let raw: Vec<String> = match ext.as_str() {
        "pls" => text
            .lines()
            .filter_map(|l| {
                let (k, v) = l.split_once('=')?;
                let k = k.trim().to_lowercase();
                (k.starts_with("file") && k[4..].chars().all(|c| c.is_ascii_digit()))
                    .then(|| v.trim().to_string())
            })
            .collect(),
        "xspf" => xml_texts(&text, "location"),
        "wpl" => xml_attrs(&text, "media", "src"),
        "asx" => xml_attrs(&text, "ref", "href"),
        "cue" => {
            let mut files: Vec<String> = Vec::new();
            for l in text.lines() {
                let l = l.trim();
                if l.len() > 5 && l[..5].eq_ignore_ascii_case("FILE ") {
                    let rest = l[5..].trim();
                    let name = match rest.strip_prefix('"') {
                        Some(r) => r.split('"').next().unwrap_or("").to_string(),
                        None => rest.split_whitespace().next().unwrap_or("").to_string(),
                    };
                    if !files.contains(&name) {
                        files.push(name);
                    }
                }
            }
            files
        }
        _ => text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(String::from)
            .collect(),
    };
    let entries: Vec<PlaylistEntry> = raw
        .iter()
        .filter_map(|p| resolve(base, p))
        .enumerate()
        .map(|(i, p)| entry(i, p))
        .collect();
    if entries.is_empty() {
        Err("no tracks in that playlist".into())
    } else {
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mozvox-player-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn paths(p: &Path) -> Vec<String> {
        read_playlist_builtin(p)
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect()
    }

    // Written with Unix paths; the Windows rules are tested in `playlist`.
    #[cfg(unix)]
    #[test]
    fn reads_the_playlist_formats_without_the_core() {
        let d = dir("pl");
        let w = |n: &str, c: &str| {
            let p = d.join(n);
            std::fs::write(&p, c).unwrap();
            p
        };
        let abs = |n: &str| d.join(n).to_string_lossy().into_owned();
        assert_eq!(
            paths(&w(
                "a.m3u",
                "#EXTM3U\n#EXTINF:1,x\none.mp3\nsub/two.flac\nhttp://x/y.mp3\n"
            )),
            vec![abs("one.mp3"), abs("sub/two.flac")]
        );
        assert_eq!(
            paths(&w(
                "a.pls",
                "[playlist]\nFile1=one.mp3\nTitle1=One\nFile2=C:\\music\\x.mp3\nNumberOfEntries=2\n"
            )),
            vec![abs("one.mp3"), abs("C:/music/x.mp3")]
        );
        assert_eq!(
            paths(&w(
                "a.xspf",
                "<playlist><trackList><track><location>file:///m/a%20b.ogg</location></track><track><location>c.ogg</location></track></trackList></playlist>"
            )),
            vec!["/m/a b.ogg".to_string(), abs("c.ogg")]
        );
        assert_eq!(
            paths(&w(
                "a.wpl",
                "<smil><body><seq><media src=\"a.wma\"/><media src='b.wma'/></seq></body></smil>"
            )),
            vec![abs("a.wma"), abs("b.wma")]
        );
        assert_eq!(
            paths(&w(
                "a.asx",
                "<asx><entry><ref href=\"a.mp3\"/></entry><entry><REF HREF=\"b.mp3\"/></entry></asx>"
            )),
            vec![abs("a.mp3"), abs("b.mp3")]
        );
        assert_eq!(
            paths(&w(
                "a.cue",
                "PERFORMER \"x\"\nFILE \"album.flac\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\nFILE \"album.flac\" WAVE\nFILE b.wav WAVE\n"
            )),
            vec![abs("album.flac"), abs("b.wav")]
        );
        assert!(read_playlist_builtin(&w("empty.m3u", "#EXTM3U\n")).is_err());
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn extensions_include_the_built_in_ones() {
        for e in ["mp3", "flac", "ogg", "wav", "m4a", "aiff"] {
            assert!(supported(&format!("/x/song.{}", e.to_uppercase())), "{e}");
        }
        assert!(!supported("/x/song.txt"));
    }
}
