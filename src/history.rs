//! Records every play for listening reports and smart playlists: when it
//! started, how long was listened, where it stopped and why. The plays are in
//! the database's `play` table, and `played` has every track ever played,
//! keyed by a checksum of the file's content.
//!
//! A track is its content, so a moved or renamed file keeps its history: the
//! next play finds the checksum and updates the path. `at` is the start in
//! Unix seconds, `heard` and `pos` are milliseconds; `reason` and `pos` are
//! left empty for a play that finished.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::db::Db;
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

/// The history in the database. Safe for concurrent use.
pub struct Store {
    db: Arc<Db>,
    sums: Mutex<HashMap<String, FileSum>>,
    closed: AtomicBool,
}

impl Store {
    pub fn open(db: Arc<Db>) -> Result<Store, String> {
        Ok(Store {
            db,
            sums: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        })
    }

    /// Whether no play has been recorded.
    pub fn is_empty(&self) -> bool {
        self.db
            .with(|c| c.query_row("SELECT NOT EXISTS (SELECT 1 FROM play)", [], |r| r.get(0)))
            .unwrap_or(true)
    }

    /// Stores the play an event describes. None for events that are not plays:
    /// the player closing on a track nobody heard.
    pub fn record(&self, e: &Ended) -> Result<Option<Play>, String> {
        if e.reason == CLOSED && e.listened_ms == 0 {
            return Ok(None);
        }
        if self.closed.load(Ordering::Relaxed) {
            return Err("history closed".into());
        }
        let ext = if e.kind.is_empty() {
            crate::util::ext_of(&e.path)
        } else {
            e.kind.clone()
        };
        let sum = self.checksum(&e.path);
        // A play that finished has no reason and no position.
        let (reason, pos) = if e.reason == FINISHED {
            ("", 0)
        } else {
            (e.reason.as_str(), e.position_ms)
        };
        let err = e.error.clone().unwrap_or_default();
        let line = Line {
            at: e.started,
            sum: &sum,
            heard: e.listened_ms,
            pos,
            reason,
            err: &err,
        };
        let track = (&e.path, &ext, &e.title, &e.artist, e.duration_ms);
        let id = self.db.transaction(|tx| {
            upsert_played(tx, &sum, track)?;
            insert_play(tx, &line)
        })?;
        let play = self
            .db
            .with(|c| c.query_row(&format!("{PLAYS} WHERE p.id = ?1"), [id], play_of_row))?;
        Ok(Some(resolve(play)))
    }

    /// Identifies a file by its content: the first 64 bits of its SHA-256, in
    /// hex. A file that cannot be read (deleted, say) is identified by its
    /// path instead, marked with a leading "~".
    fn checksum(&self, path: &str) -> String {
        let cache = || self.sums.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(md) = std::fs::metadata(path) {
            let (size, mod_time) = (md.len(), md.modified().unwrap_or(SystemTime::UNIX_EPOCH));
            if let Some(c) = cache().get(path) {
                if c.size == size && c.mod_time == mod_time {
                    return c.id.clone();
                }
            }
            if let Ok(id) = trackid::file(Path::new(path)) {
                cache().insert(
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

    /// Stops recording: later plays are refused.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    /// Calls `f` for every play, oldest first. `f` can stop the read by
    /// returning false.
    pub fn read(&self, mut f: impl FnMut(Play) -> bool) -> Result<(), String> {
        self.db.with(|c| {
            let mut st = c.prepare(&format!("{PLAYS} ORDER BY p.id"))?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                if !f(resolve(play_of_row(r)?)) {
                    break;
                }
            }
            Ok(())
        })
    }
}

/// A play as it is stored.
struct Line<'a> {
    at: i64,
    sum: &'a str,
    heard: i64,
    pos: i64,
    reason: &'a str,
    err: &'a str,
}

/// A play and the track it is of, as the database has them.
const PLAYS: &str = "SELECT p.at, p.sum, p.heard, p.pos, p.reason, p.err,
                            t.path, t.ext, t.title, t.artist, t.length_ms
                     FROM play p LEFT JOIN played t ON t.sum = p.sum";

fn play_of_row(r: &rusqlite::Row) -> rusqlite::Result<Play> {
    Ok(Play {
        start: r.get(0)?,
        id: r.get(1)?,
        listened_ms: r.get(2)?,
        position_ms: r.get(3)?,
        reason: r.get(4)?,
        error: r.get(5)?,
        path: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
        ext: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
        title: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
        artist: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
        length_ms: r.get::<_, Option<i64>>(10)?.unwrap_or(0),
    })
}

/// Adds a track, or merges what a play learned of it: the path is always the
/// latest, the rest only when the play knew it.
fn upsert_played(
    c: &rusqlite::Connection,
    sum: &str,
    (path, ext, title, artist, length_ms): (&String, &String, &String, &String, i64),
) -> rusqlite::Result<()> {
    c.prepare_cached(
        "INSERT INTO played(sum, path, ext, title, artist, length_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(sum) DO UPDATE SET
            path = excluded.path,
            ext = iif(excluded.ext != '', excluded.ext, ext),
            title = iif(excluded.title != '', excluded.title, title),
            artist = iif(excluded.artist != '', excluded.artist, artist),
            length_ms = iif(excluded.length_ms > 0, excluded.length_ms, length_ms)",
    )?
    .execute((sum, path, ext, title, artist, length_ms))
    .map(|_| ())
}

fn insert_play(c: &rusqlite::Connection, l: &Line) -> rusqlite::Result<i64> {
    c.prepare_cached(
        "INSERT INTO play(at, sum, heard, pos, reason, err) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute((l.at, l.sum, l.heard, l.pos, l.reason, l.err))?;
    Ok(c.last_insert_rowid())
}

/// A play of the database as the rest of the app sees it: one that has no
/// reason finished.
fn resolve(mut p: Play) -> Play {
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

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("mozvox-hist-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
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
        std::fs::write(&song, b"some song bytes").unwrap();
        let s = Store::open(Db::memory()).unwrap();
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
        s.read(|p| {
            plays.push(p);
            true
        })
        .unwrap();
        assert_eq!(plays.len(), 2);
        assert_eq!(plays[0].id, plays[1].id);
        assert_eq!(plays[1].reason, SKIPPED);
        assert_eq!(plays[1].title, "T");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn closing_on_an_unheard_track_is_not_a_play() {
        let s = Store::open(Db::memory()).unwrap();
        assert!(s.record(&ended("/nope.xm", CLOSED, 0)).unwrap().is_none());
        assert!(s.is_empty());
        s.close();
        assert!(s.record(&ended("/nope.xm", STOPPED, 5)).is_err());
    }

    #[test]
    fn missing_files_are_identified_by_path() {
        let s = Store::open(Db::memory()).unwrap();
        let p = s
            .record(&ended("/gone/x.xm", STOPPED, 1000))
            .unwrap()
            .unwrap();
        assert!(p.id.starts_with('~'));
    }
}
