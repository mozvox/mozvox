//! Records every play for listening reports and smart playlists: when it
//! started, how long was listened, where it stopped and why. A `Store` keeps
//! two files in its directory:
//!
//! * `tracks.json`: every track ever played, keyed by a checksum of the file's
//!   content, one entry per line.
//! * `plays.jsonl`: one JSON object per play, appended:
//!   `{"at":1790000000,"id":"3f0c9a1b2d4e5f60","heard":75000,"pos":90000,"end":"skipped"}`
//!
//! A track is its content, so a moved or renamed file keeps its history: the
//! next play finds the checksum and updates the path. `at` is the start in
//! Unix seconds, `heard` and `pos` are milliseconds; `end` and `pos` are left
//! out for a play that finished. Appending a line never rewrites the file, and
//! a crash can damage at most the last line, which readers skip.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::trackid;

// Reasons a play ended.
pub const FINISHED: &str = "finished";
pub const SKIPPED: &str = "skipped";
pub const STOPPED: &str = "stopped";
pub const ERROR: &str = "error";
pub const CLOSED: &str = "closed";

/// One play, resolved against its track.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Play {
    /// Unix seconds.
    pub start: i64,
    /// The track: checksum of the file.
    pub id: String,
    /// The track's latest known path.
    pub path: String,
    pub title: String,
    pub artist: String,
    /// The format that was decoded, as a file extension ("xm").
    pub ext: String,
    /// The track length, 0 if unknown.
    pub length_ms: i64,
    /// The audio actually heard, not counting skipped-over parts.
    pub listened_ms: i64,
    /// Where in the track playback stopped.
    pub position_ms: i64,
    pub reason: String,
    pub error: String,
}

/// An entry of tracks.json.
#[derive(Clone, Serialize, Deserialize, Debug, Default, PartialEq)]
pub struct Track {
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ext: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(default, rename = "ms", skip_serializing_if = "is_zero")]
    pub length_ms: i64,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// A play in plays.jsonl.
#[derive(Serialize, Deserialize, Default)]
struct Line {
    at: i64,
    id: String,
    heard: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pos: i64,
    /// Empty: finished.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    end: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    err: String,
}

/// What the history needs to know of an ended play (see `engine::Ended`).
#[derive(Clone, Debug, Default)]
pub struct Ended {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub kind: String,
    /// Unix seconds.
    pub started: i64,
    pub duration_ms: i64,
    pub reason: String,
    pub position_ms: i64,
    pub listened_ms: i64,
    pub error: Option<String>,
}

struct FileSum {
    size: u64,
    mod_time: SystemTime,
    id: String,
}

struct Inner {
    tracks: BTreeMap<String, Track>,
    plays: Option<File>,
    sums: HashMap<String, FileSum>,
}

/// The history in a directory. Safe for concurrent use.
pub struct Store {
    dir: PathBuf,
    inner: Mutex<Inner>,
}

const TRACKS_FILE: &str = "tracks.json";
const PLAYS_FILE: &str = "plays.jsonl";

impl Store {
    /// Opens (creating) the history in `dir`.
    pub fn open(dir: &Path) -> Result<Store, String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let tracks = match std::fs::read(dir.join(TRACKS_FILE)) {
            Ok(data) => serde_json::from_slice(&data).map_err(|e| format!("{TRACKS_FILE}: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.to_string()),
        };
        let plays = OpenOptions::new()
            .append(true)
            .create(true)
            .open(dir.join(PLAYS_FILE))
            .map_err(|e| e.to_string())?;
        Ok(Store {
            dir: dir.to_path_buf(),
            inner: Mutex::new(Inner {
                tracks,
                plays: Some(plays),
                sums: HashMap::new(),
            }),
        })
    }

    fn g(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether no play has been recorded.
    pub fn is_empty(&self) -> bool {
        let g = self.g();
        match &g.plays {
            None => true,
            Some(f) => f.metadata().map(|m| m.len() == 0).unwrap_or(false),
        }
    }

    /// Stores the play an event describes. None for events that are not plays:
    /// the player closing on a track nobody heard.
    pub fn record(&self, e: &Ended) -> Result<Option<Play>, String> {
        if e.reason == CLOSED && e.listened_ms == 0 {
            return Ok(None);
        }
        let ext = if e.kind.is_empty() {
            crate::util::ext_of(&e.path)
        } else {
            e.kind.clone()
        };
        let l = Line {
            at: e.started,
            id: self.checksum(&e.path),
            heard: e.listened_ms,
            pos: e.position_ms,
            end: e.reason.clone(),
            err: e.error.clone().unwrap_or_default(),
        };
        let t = Track {
            path: e.path.clone(),
            ext,
            title: e.title.clone(),
            artist: e.artist.clone(),
            length_ms: e.duration_ms,
        };
        let mut g = self.g();
        if g.plays.is_none() {
            return Err("history closed".into());
        }
        if update(&mut g.tracks, &l.id, t) {
            self.save_tracks(&g.tracks).map_err(|e| e.to_string())?;
        }
        append(g.plays.as_mut().unwrap(), l_clone(&l)).map_err(|e| e.to_string())?;
        Ok(Some(resolve(&g.tracks, &l)))
    }

    fn save_tracks(&self, tracks: &BTreeMap<String, Track>) -> std::io::Result<()> {
        // One track per line, sorted by id.
        let mut b = String::from("{\n");
        let n = tracks.len();
        for (i, (id, t)) in tracks.iter().enumerate() {
            b.push_str(&serde_json::to_string(id)?);
            b.push_str(": ");
            b.push_str(&serde_json::to_string(t)?);
            if i + 1 < n {
                b.push(',');
            }
            b.push('\n');
        }
        b.push_str("}\n");
        crate::util::write_atomic(&self.dir.join(TRACKS_FILE), b.as_bytes())
    }

    /// Identifies a file by its content: the first 64 bits of its SHA-256, in
    /// hex. A file that cannot be read (deleted, say) is identified by its
    /// path instead, marked with a leading "~".
    fn checksum(&self, path: &str) -> String {
        if let Ok(md) = std::fs::metadata(path) {
            let (size, mod_time) = (md.len(), md.modified().unwrap_or(SystemTime::UNIX_EPOCH));
            if let Some(c) = self.g().sums.get(path) {
                if c.size == size && c.mod_time == mod_time {
                    return c.id.clone();
                }
            }
            if let Ok(id) = trackid::file(Path::new(path)) {
                self.g().sums.insert(
                    path.to_string(),
                    FileSum {
                        size,
                        mod_time,
                        id: id.clone(),
                    },
                );
                return id;
            }
        }
        let h = Sha256::digest(path.as_bytes());
        let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
        format!("~{}", &hex[..15])
    }

    pub fn close(&self) {
        self.g().plays = None;
    }

    /// Calls `f` for every play, oldest first. Damaged lines (from a crash
    /// mid-write) are skipped and counted in the result. `f` can stop the read
    /// by returning false.
    pub fn read(&self, mut f: impl FnMut(Play) -> bool) -> std::io::Result<usize> {
        let file = match File::open(self.dir.join(PLAYS_FILE)) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut bad = 0;
        for line in BufReader::new(file).split(b'\n') {
            let line = line?;
            if line.is_empty() {
                continue;
            }
            let l: Line = match serde_json::from_slice(&line) {
                Ok(l) if !is_blank(&l) => l,
                _ => {
                    bad += 1;
                    continue;
                }
            };
            let p = resolve(&self.g().tracks, &l);
            if !f(p) {
                break;
            }
        }
        Ok(bad)
    }
}

fn is_blank(l: &Line) -> bool {
    l.id.is_empty()
}

fn l_clone(l: &Line) -> Line {
    Line {
        at: l.at,
        id: l.id.clone(),
        heard: l.heard,
        pos: l.pos,
        end: l.end.clone(),
        err: l.err.clone(),
    }
}

/// Merges what a play learned about a track; returns whether tracks.json
/// needs saving.
fn update(tracks: &mut BTreeMap<String, Track>, id: &str, n: Track) -> bool {
    match tracks.get_mut(id) {
        None => {
            tracks.insert(id.into(), n);
            true
        }
        Some(t) => {
            let old = t.clone();
            t.path = n.path;
            if !n.ext.is_empty() {
                t.ext = n.ext;
            }
            if !n.title.is_empty() {
                t.title = n.title;
            }
            if !n.artist.is_empty() {
                t.artist = n.artist;
            }
            if n.length_ms > 0 {
                t.length_ms = n.length_ms;
            }
            *t != old
        }
    }
}

fn append(f: &mut File, mut l: Line) -> std::io::Result<()> {
    if l.end == FINISHED {
        l.end.clear();
        l.pos = 0;
    }
    let mut data = serde_json::to_vec(&l)?;
    data.push(b'\n');
    f.write_all(&data)
}

fn resolve(tracks: &BTreeMap<String, Track>, l: &Line) -> Play {
    let mut p = Play {
        start: l.at,
        id: l.id.clone(),
        listened_ms: l.heard,
        position_ms: l.pos,
        reason: l.end.clone(),
        error: l.err.clone(),
        ..Default::default()
    };
    if let Some(t) = tracks.get(&l.id) {
        p.path = t.path.clone();
        p.title = t.title.clone();
        p.artist = t.artist.clone();
        p.ext = t.ext.clone();
        p.length_ms = t.length_ms;
    }
    if p.reason.is_empty() {
        p.reason = FINISHED.into();
        if p.position_ms == 0 {
            p.position_ms = p.length_ms;
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mozvox-hist-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        d
    }

    fn ended(path: &str, reason: &str, listened: i64) -> Ended {
        Ended {
            path: path.into(),
            title: "T".into(),
            artist: "A".into(),
            kind: "xm".into(),
            started: 1_790_000_000,
            duration_ms: 100_000,
            reason: reason.into(),
            position_ms: listened,
            listened_ms: listened,
            error: None,
        }
    }

    #[test]
    fn records_and_reads_plays_by_content() {
        let d = dir("a");
        let song = d.join("s.xm");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&song, b"some song bytes").unwrap();
        let s = Store::open(&d).unwrap();
        assert!(s.is_empty());
        let p = s
            .record(&ended(song.to_str().unwrap(), FINISHED, 100_000))
            .unwrap()
            .unwrap();
        assert_eq!(
            (p.reason.as_str(), p.position_ms, p.length_ms),
            (FINISHED, 100_000, 100_000)
        );
        s.record(&ended(song.to_str().unwrap(), SKIPPED, 5_000))
            .unwrap();
        assert!(!s.is_empty());
        let mut plays = vec![];
        let bad = s
            .read(|p| {
                plays.push(p);
                true
            })
            .unwrap();
        assert_eq!(bad, 0);
        assert_eq!(plays.len(), 2);
        assert_eq!(plays[0].id, plays[1].id);
        assert_eq!(plays[1].reason, SKIPPED);
        assert_eq!(plays[1].title, "T");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn closing_on_an_unheard_track_is_not_a_play() {
        let d = dir("b");
        let s = Store::open(&d).unwrap();
        assert!(s.record(&ended("/nope.xm", CLOSED, 0)).unwrap().is_none());
        assert!(s.is_empty());
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn missing_files_are_identified_by_path_and_damaged_lines_skipped() {
        let d = dir("c");
        let s = Store::open(&d).unwrap();
        let p = s
            .record(&ended("/gone/x.xm", STOPPED, 1000))
            .unwrap()
            .unwrap();
        assert!(p.id.starts_with('~'));
        let mut f = OpenOptions::new()
            .append(true)
            .open(d.join(PLAYS_FILE))
            .unwrap();
        f.write_all(b"{\"at\":1,\"id\":\"zz\",\"he").unwrap();
        let mut n = 0;
        let bad = s
            .read(|_| {
                n += 1;
                true
            })
            .unwrap();
        assert_eq!((n, bad), (1, 1));
        std::fs::remove_dir_all(d).ok();
    }
}
