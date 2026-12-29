//! Indexes the tunes under the user's music folders: path, size and
//! modification time, and metadata read from each file. The index lives in
//! the database (see `db`) and is also held in memory; changes are written
//! to it row by row, and rescans only read new or changed files.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::player;
use crate::search;
use crate::trackid;
use crate::util::{self, rfc3339};

/// One tune in the library.
#[derive(Clone, Serialize, Deserialize, Debug, Default, PartialEq)]
pub struct Track {
    pub path: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default, rename = "mtime", with = "rfc3339")]
    pub mod_time: i64,
    /// Identifies the content (see `trackid`), as the history and favorites do.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sum: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub genre: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub year: String,
    #[serde(default, rename = "track", skip_serializing_if = "is_zero")]
    pub track_no: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tracker: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// The decoded format as an extension, e.g. "xm".
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backend: String,
    /// Lyrics in the file's tags.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lyrics: bool,
    /// The length in milliseconds, 0 while unknown.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub duration_ms: i64,
    /// Set for files that could not be read as a tune.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

impl Track {
    /// The track length; zero while unknown.
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.duration_ms.max(0) as u64)
    }

    /// The title, or the file name for tunes without one.
    pub fn name(&self) -> String {
        if self.title.is_empty() {
            util::base_name(&self.path)
        } else {
            self.title.clone()
        }
    }
}

struct Inner {
    roots: Vec<String>,
    tracks: HashMap<String, Track>,
    /// Checksum -> path of a track with it. May name a track that is gone.
    sums: HashMap<String, String>,
    /// Tracks changed in memory and not yet written to the database.
    dirty: HashSet<String>,
    /// Bumped on every change.
    rev: u64,
    sorted: Option<(u64, Arc<Vec<Track>>)>,
}

/// Safe for concurrent use.
pub struct Library {
    db: Arc<Db>,
    inner: RwLock<Inner>,
}

/// What a scan did.
#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub files: usize,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub failed: usize,
}

impl Library {
    /// Loads the library from the database. The message is for a database
    /// that could not be read (the library then starts empty).
    pub fn open(db: Arc<Db>) -> (Library, Option<String>) {
        let mut inner = Inner {
            roots: vec![],
            tracks: HashMap::new(),
            sums: HashMap::new(),
            dirty: HashSet::new(),
            rev: 0,
            sorted: None,
        };
        let loaded = db.with(|c| {
            let roots = c
                .prepare("SELECT path FROM root ORDER BY pos")?
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            let mut st = c.prepare(&format!("SELECT {COLUMNS} FROM track"))?;
            let tracks = st
                .query_map([], track_of_row)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok((roots, tracks))
        });
        let mut err = None;
        match loaded {
            Ok((roots, tracks)) => {
                inner.roots = roots;
                for t in tracks {
                    inner.put(t);
                }
            }
            Err(e) => err = Some(format!("library: {e}")),
        }
        (
            Library {
                db,
                inner: RwLock::new(inner),
            },
            err,
        )
    }

    fn r(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    fn w(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes whenever the library does, so views can tell when to refresh.
    pub fn revision(&self) -> u64 {
        self.r().rev
    }

    /// The folders of the last scan.
    pub fn roots(&self) -> Vec<String> {
        self.r().roots.clone()
    }

    /// All tracks, sorted by path (case-insensitively). The list is kept until
    /// the library changes and shared.
    pub fn tracks(&self) -> Arc<Vec<Track>> {
        {
            let g = self.r();
            if let Some((rev, l)) = &g.sorted {
                if *rev == g.rev {
                    return l.clone();
                }
            }
        }
        let mut g = self.w();
        let mut list: Vec<(String, &Track)> = g
            .tracks
            .values()
            .map(|t| (t.path.to_lowercase(), t))
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path)));
        let out = Arc::new(list.into_iter().map(|(_, t)| t.clone()).collect::<Vec<_>>());
        let rev = g.rev;
        g.sorted = Some((rev, out.clone()));
        out
    }

    /// A track with the given content checksum.
    pub fn by_sum(&self, sum: &str) -> Option<Track> {
        if sum.is_empty() {
            return None;
        }
        let g = self.r();
        match g.sums.get(sum).and_then(|p| g.tracks.get(p)) {
            Some(t) if t.sum == sum => Some(t.clone()),
            // The remembered one is gone or changed: look for another.
            _ => g.tracks.values().find(|t| t.sum == sum).cloned(),
        }
    }

    pub fn get(&self, path: &str) -> Option<Track> {
        self.r().tracks.get(path).cloned()
    }

    pub fn len(&self) -> usize {
        self.r().tracks.len()
    }

    /// Records a length learned elsewhere. Returns whether the track exists
    /// and changed; call `save` to keep it.
    pub fn set_duration(&self, path: &str, d: Duration) -> bool {
        let mut g = self.w();
        let ms = d.as_millis() as i64;
        let Some(t) = g.tracks.get_mut(path) else {
            return false;
        };
        if ms <= 0 || t.duration_ms == ms {
            return false;
        }
        t.duration_ms = ms;
        g.dirty.insert(path.to_string());
        g.rev += 1;
        true
    }

    /// Makes the library the supported files under `roots`: new and changed
    /// files are read, missing ones dropped, and the index is saved. `progress`
    /// is called as files are read. A cancelled scan changes nothing.
    pub fn scan(
        &self,
        cancel: &AtomicBool,
        roots: &[String],
        progress: &(dyn Fn(usize, usize) + Sync),
    ) -> Result<Stats, String> {
        let mut st = Stats::default();
        let abs: Vec<String> = roots
            .iter()
            .map(|r| {
                let p = crate::playlist::plain(
                    std::fs::canonicalize(r).unwrap_or_else(|_| PathBuf::from(r)),
                );
                crate::playlist::clean(&std::path::absolute(&p).unwrap_or(p))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();

        struct File {
            path: String,
            size: i64,
            mod_time: i64,
        }
        let mut found: Vec<File> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for root in &abs {
            let mut it = walkdir::WalkDir::new(root).follow_links(true).into_iter();
            while let Some(entry) = it.next() {
                if cancel.load(Ordering::Relaxed) {
                    return Err("cancelled".into());
                }
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) => {
                        if e.depth() == 0 {
                            return Err(e.to_string());
                        }
                        continue; // unreadable subfolder: skip it
                    }
                };
                if entry.file_type().is_dir() {
                    if entry.depth() > 0 && entry.file_name().to_string_lossy().starts_with('.') {
                        it.skip_current_dir();
                    }
                    continue;
                }
                let p = entry.path().to_string_lossy().into_owned();
                if !entry.file_type().is_file() || seen.contains(&p) || !supported(&p) {
                    continue;
                }
                let Ok(md) = entry.metadata() else { continue };
                seen.insert(p.clone());
                found.push(File {
                    path: p,
                    size: md.len() as i64,
                    mod_time: mtime_nanos(&md),
                });
            }
        }
        st.files = found.len();

        let old = self.r().tracks.clone();
        let mut next: HashMap<String, Track> = HashMap::with_capacity(found.len());
        let mut todo: Vec<&File> = Vec::new();
        for f in &found {
            match old.get(&f.path) {
                Some(t) if t.size == f.size && t.mod_time == f.mod_time => {
                    next.insert(f.path.clone(), t.clone());
                }
                _ => todo.push(f),
            }
        }

        // Read new and changed files in parallel.
        let results: Mutex<Vec<Track>> = Mutex::new(Vec::with_capacity(todo.len()));
        let idx = AtomicUsize::new(0);
        let done = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .min(8);
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| {
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let i = idx.fetch_add(1, Ordering::Relaxed);
                        let Some(f) = todo.get(i) else { return };
                        let t = crate::crash::guard("library read", || {
                            read(&f.path, f.size, f.mod_time)
                        })
                        .unwrap_or_else(|| Track {
                            path: f.path.clone(),
                            size: f.size,
                            mod_time: f.mod_time,
                            error: "crashed".into(),
                            ..Default::default()
                        });
                        results.lock().unwrap_or_else(|e| e.into_inner()).push(t);
                        progress(done.fetch_add(1, Ordering::Relaxed) + 1, todo.len());
                    }
                });
            }
        });
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        for t in results.into_inner().unwrap_or_default() {
            if old.contains_key(&t.path) {
                st.updated += 1;
            } else {
                st.added += 1;
            }
            if !t.error.is_empty() {
                st.failed += 1;
            }
            next.insert(t.path.clone(), t);
        }
        // Songs outside the folders (opened, dropped or in a playlist from
        // elsewhere) keep what was read of them, so that a restart does not
        // read them all again.
        for (p, t) in &old {
            if !next.contains_key(p) && !under(p, &abs) && t.error.is_empty() {
                next.insert(p.clone(), t.clone());
            }
        }
        st.removed = old.keys().filter(|p| !next.contains_key(*p)).count();

        // What the database must change: what was read or left unsaved, and what
        // is gone.
        let dirty = std::mem::take(&mut self.w().dirty);
        let gone: Vec<&String> = old.keys().filter(|p| !next.contains_key(*p)).collect();
        let kept = dirty.iter().filter_map(|p| next.get(p));
        let fresh = next
            .values()
            .filter(|t| old.get(&t.path).is_none_or(|o| o != *t));
        let write: HashMap<&str, &Track> =
            kept.chain(fresh).map(|t| (t.path.as_str(), t)).collect();
        let saved = self.db.transaction(|tx| {
            for p in &gone {
                tx.execute("DELETE FROM track WHERE path = ?1", [p])?;
            }
            for t in write.values() {
                write_track(tx, t)?;
            }
            tx.execute("DELETE FROM root", [])?;
            for (i, r) in abs.iter().enumerate() {
                tx.execute("INSERT INTO root(pos, path) VALUES (?1, ?2)", (i as i64, r))?;
            }
            Ok(())
        });
        if let Err(e) = saved {
            self.w().dirty.extend(dirty);
            return Err(e);
        }
        {
            let mut g = self.w();
            g.roots = abs;
            g.sums.clear();
            g.tracks.clear();
            for (_, t) in next {
                g.put(t);
            }
            g.rev += 1;
        }
        Ok(st)
    }

    /// Writes the tracks changed since the last write to the database.
    pub fn save(&self) -> Result<(), String> {
        let (dirty, list): (HashSet<String>, Vec<Track>) = {
            let mut g = self.w();
            let dirty = std::mem::take(&mut g.dirty);
            let list = dirty
                .iter()
                .filter_map(|p| g.tracks.get(p).cloned())
                .collect();
            (dirty, list)
        };
        if list.is_empty() {
            return Ok(());
        }
        let r = self.db.transaction(|tx| {
            for t in &list {
                write_track(tx, t)?;
            }
            Ok(())
        });
        if r.is_err() {
            self.w().dirty.extend(dirty);
        }
        r
    }

    /// The paths of the tracks whose text has every word of the query inside
    /// it (anywhere in a word), found with the full-text index. None when the
    /// index cannot tell: a word of fewer than three letters, or no words.
    pub fn search(&self, query: &str) -> Option<HashSet<String>> {
        let words = search::words(&search::fold(query));
        if words.is_empty() || words.iter().any(|w| w.chars().count() < 3) {
            return None;
        }
        let _ = self.save();
        let m = words
            .iter()
            .map(|w| format!("\"{w}\""))
            .collect::<Vec<_>>()
            .join(" AND ");
        self.db
            .with(|c| {
                c.prepare_cached(
                    "SELECT t.path FROM track_fts f JOIN track t ON t.id = f.rowid
                     WHERE track_fts MATCH ?1",
                )?
                .query_map([m], |r| r.get::<_, String>(0))?
                .collect::<Result<HashSet<_>, _>>()
            })
            .ok()
    }

    /// The track at `path`, reading the file when the library does not hold it
    /// yet (files opened or dropped from outside the library folders). Such
    /// tracks stay in the index only until the next scan. The flag says the
    /// track is readable.
    pub fn ensure(&self, path: &str) -> Option<Track> {
        if let Some(t) = self.get(path) {
            return if t.error.is_empty() { Some(t) } else { None };
        }
        let md = std::fs::metadata(path).ok()?;
        if md.is_dir() {
            return None;
        }
        let t = read(path, md.len() as i64, mtime_nanos(&md));
        let mut g = self.w();
        g.dirty.insert(path.to_string());
        g.put(t.clone());
        g.rev += 1;
        if t.error.is_empty() { Some(t) } else { None }
    }

    /// Whether the song is under the library's folders: the songs the library
    /// shows, as against those only a playlist or the queue knows.
    pub fn in_folders(&self, path: &str) -> bool {
        under(path, &self.r().roots)
    }

    /// The number of songs under the library's folders.
    pub fn count_in_folders(&self) -> usize {
        let g = self.r();
        g.tracks
            .iter()
            .filter(|(p, t)| t.error.is_empty() && under(p, &g.roots))
            .count()
    }
}

impl Inner {
    /// Holds a track, replacing the one at its path.
    fn put(&mut self, t: Track) {
        if !t.sum.is_empty() {
            self.sums.insert(t.sum.clone(), t.path.clone());
        }
        self.tracks.insert(t.path.clone(), t);
    }
}

/// The columns of `track` that make a `Track`, in the order `track_of_row` reads.
const COLUMNS: &str = "path, size, mtime, sum, title, artist, album, genre, year, track_no, \
                       tracker, format, kind, backend, lyrics, duration_ms, error";

fn track_of_row(r: &rusqlite::Row) -> rusqlite::Result<Track> {
    Ok(Track {
        path: r.get(0)?,
        size: r.get(1)?,
        mod_time: r.get(2)?,
        sum: r.get(3)?,
        title: r.get(4)?,
        artist: r.get(5)?,
        album: r.get(6)?,
        genre: r.get(7)?,
        year: r.get(8)?,
        track_no: r.get(9)?,
        tracker: r.get(10)?,
        format: r.get(11)?,
        kind: r.get(12)?,
        backend: r.get(13)?,
        lyrics: r.get::<_, i64>(14)? != 0,
        duration_ms: r.get(15)?,
        error: r.get(16)?,
    })
}

/// The folded text the full-text index searches: what `model::filter` looks
/// in, so that both find the same tracks.
fn search_text(t: &Track) -> String {
    let folder = Path::new(&t.path)
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    search::fold(
        &[
            t.name().as_str(),
            &t.artist,
            &t.album,
            &t.genre,
            &t.year,
            &t.format,
            &folder,
            &util::base_name(&t.path),
        ]
        .join(" "),
    )
}

/// Inserts a track, or updates the one at its path.
fn write_track(c: &rusqlite::Connection, t: &Track) -> rusqlite::Result<()> {
    c.prepare_cached(
        "INSERT INTO track(path, size, mtime, sum, title, artist, album, genre, year, track_no,
                           tracker, format, kind, backend, lyrics, duration_ms, error, search)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(path) DO UPDATE SET
            size = excluded.size, mtime = excluded.mtime, sum = excluded.sum,
            title = excluded.title, artist = excluded.artist, album = excluded.album,
            genre = excluded.genre, year = excluded.year, track_no = excluded.track_no,
            tracker = excluded.tracker, format = excluded.format, kind = excluded.kind,
            backend = excluded.backend, lyrics = excluded.lyrics,
            duration_ms = excluded.duration_ms, error = excluded.error,
            search = excluded.search",
    )?
    .execute(rusqlite::params![
        t.path,
        t.size,
        t.mod_time,
        t.sum,
        t.title,
        t.artist,
        t.album,
        t.genre,
        t.year,
        t.track_no,
        t.tracker,
        t.format,
        t.kind,
        t.backend,
        t.lyrics as i64,
        t.duration_ms,
        t.error,
        search_text(t),
    ])
    .map(|_| ())
}

#[cfg(unix)]
fn mtime_nanos(md: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    md.mtime() * 1_000_000_000 + md.mtime_nsec()
}

#[cfg(windows)]
fn mtime_nanos(md: &std::fs::Metadata) -> i64 {
    use std::os::windows::fs::MetadataExt;
    // 100 ns steps since 1601, as Unix nanoseconds.
    (md.last_write_time() as i64 - 116_444_736_000_000_000) * 100
}

/// Whether a song decoder (built in, or mozvox-core) opens files like `p`.
pub fn supported(p: &str) -> bool {
    player::supported(p)
}

/// Builds a track from a file's contents.
fn read(path: &str, size: i64, mod_time: i64) -> Track {
    let mut t = Track {
        path: path.into(),
        size,
        mod_time,
        ..Default::default()
    };
    let p = match player::Player::open(Path::new(path)) {
        Ok(p) => p,
        Err(e) => {
            t.error = e;
            return t;
        }
    };
    let m = p.metadata();
    let get = |k: &str| m.get(k).cloned().unwrap_or_default();
    let first = |keys: &[&str]| {
        keys.iter()
            .map(|k| get(k))
            .find(|v| !v.is_empty())
            .unwrap_or_default()
    };
    t.title = get("title");
    t.artist = get("artist");
    t.album = get("album");
    t.genre = get("genre");
    t.year = first(&["year", "date"]);
    t.track_no = track_no(&first(&["track", "tracknumber", "track_number"]));
    t.format = get("format");
    t.tracker = get("tracker");
    t.kind = util::ext_of(path);
    t.lyrics = !p.lyrics().is_empty();
    t.duration_ms = p.duration_ms().max(0);
    t.sum = trackid::file(Path::new(path)).unwrap_or_default();
    t
}

/// Reads "3" or "3/12".
fn track_no(s: &str) -> i64 {
    s.split('/')
        .next()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

/// Whether `path` is inside one of the folders.
pub fn under(path: &str, roots: &[String]) -> bool {
    roots.iter().any(|r| {
        path == r
            || path
                .strip_prefix(r.as_str())
                .is_some_and(|rest| rest.starts_with(std::path::is_separator))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_matches_folders_not_prefixes() {
        let roots = vec!["/m/music".to_string()];
        assert!(under("/m/music/a.xm", &roots));
        assert!(under("/m/music", &roots));
        assert!(!under("/m/music2/a.xm", &roots));
        let win = vec![r"D:\Music".to_string()];
        assert!(under(r"D:\Music\a.mp3", &win) || !cfg!(windows));
    }

    #[test]
    fn track_numbers() {
        assert_eq!(track_no("3"), 3);
        assert_eq!(track_no("3/12"), 3);
        assert_eq!(track_no("x"), 0);
    }

    fn put(db: &Db, tracks: &[Track]) {
        db.transaction(|tx| {
            for t in tracks {
                write_track(tx, t)?;
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn changes_are_written_to_the_database_and_kept_across_opens() {
        let db = Db::memory();
        put(
            &db,
            &[Track {
                path: "/m/a.xm".into(),
                size: 10,
                title: "A".into(),
                format: "XM".into(),
                kind: "xm".into(),
                duration_ms: 1000,
                sum: "abc".into(),
                ..Default::default()
            }],
        );
        db.with(|c| c.execute("INSERT INTO root(pos, path) VALUES (0, '/m')", []))
            .unwrap();
        let (lib, err) = Library::open(db.clone());
        assert!(err.is_none());
        let t = lib.get("/m/a.xm").unwrap();
        assert_eq!(
            (t.title.as_str(), t.duration_ms, t.kind.as_str()),
            ("A", 1000, "xm")
        );
        assert_eq!(t.name(), "A");
        assert_eq!(lib.tracks().len(), 1);
        assert!(lib.in_folders("/m/a.xm") && lib.count_in_folders() == 1);
        assert_eq!(
            lib.by_sum("abc").map(|t| t.path).as_deref(),
            Some("/m/a.xm")
        );
        assert_eq!(lib.by_sum("").map(|t| t.path), None);
        // A change is written to the database, and a new open sees it.
        assert!(lib.set_duration("/m/a.xm", Duration::from_secs(5)));
        lib.save().unwrap();
        let (lib2, _) = Library::open(db);
        assert_eq!(lib2.get("/m/a.xm").unwrap().duration_ms, 5000);
    }

    /// `cargo test -- --nocapture bench` prints the time of a search.
    #[test]
    fn bench_search_of_a_big_library() {
        let db = Db::memory();
        db.transaction(|tx| {
            for i in 0..50_000 {
                write_track(
                    tx,
                    &Track {
                        path: format!("/m/artist {}/album {}/track {i}.mp3", i % 500, i % 50),
                        title: format!("Song number {i} of the chip tune"),
                        artist: format!("Artist {}", i % 500),
                        ..Default::default()
                    },
                )?;
            }
            Ok(())
        })
        .unwrap();
        let (lib, _) = Library::open(db);
        let t = std::time::Instant::now();
        let n = lib.search("number 4999").unwrap().len();
        println!("search among 50000: {n} found in {:?}", t.elapsed());
        assert_eq!(n, 15); // 4999, x4999 (4), 49990..49999
    }

    #[test]
    fn full_text_search_finds_parts_of_words_in_any_field() {
        let db = Db::memory();
        db.transaction(|tx| {
            for (path, title, artist) in [
                ("/m/Chip Tunes/a.xm", "Moonlight Sonata", "Beethoven"),
                ("/m/b.xm", "Café du Monde", "Zaz"),
                ("/m/c.xm", "کتاب", ""),
            ] {
                write_track(
                    tx,
                    &Track {
                        path: path.into(),
                        title: title.into(),
                        artist: artist.into(),
                        ..Default::default()
                    },
                )?;
            }
            Ok(())
        })
        .unwrap();
        let (lib, _) = Library::open(db);
        let found = |q: &str| {
            let mut v: Vec<String> = lib.search(q).unwrap().into_iter().collect();
            v.sort();
            v
        };
        assert_eq!(found("moonl"), vec!["/m/Chip Tunes/a.xm"]);
        assert_eq!(found("cafe monde"), vec!["/m/b.xm"]); // folded, every word
        assert_eq!(found("beet chip"), vec!["/m/Chip Tunes/a.xm"]); // artist and folder
        assert_eq!(found("کتاب"), vec!["/m/c.xm"]);
        assert!(found("nothing").is_empty());
        assert!(lib.search("mo").is_none()); // too short for the index
        assert!(lib.search("").is_none());
    }
}
