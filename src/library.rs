//! Indexes the tunes under the user's music folders: path, size and
//! modification time, and metadata read from each file. The index is a JSON
//! file; rescans only read new or changed files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::player;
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

#[derive(Serialize, Deserialize)]
struct Index {
    version: i64,
    #[serde(default)]
    roots: Vec<String>,
    #[serde(default)]
    tracks: Vec<Track>,
}

/// Index version 2 added the checksum and album, genre, year, track number and
/// tracker, 3 the lyrics flag; older entries are read again on the next scan.
const INDEX_VERSION: i64 = 3;

struct Inner {
    roots: Vec<String>,
    tracks: HashMap<String, Track>,
    /// Bumped on every change.
    rev: u64,
    sorted: Option<(u64, Arc<Vec<Track>>)>,
}

/// Safe for concurrent use.
pub struct Library {
    path: PathBuf,
    inner: RwLock<Inner>,
    /// Serializes writes of the index file.
    save_lock: Mutex<()>,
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
    /// Loads the index at `path`; a missing file gives an empty library. The
    /// message is for a damaged index (the library then starts empty).
    pub fn open(path: &Path) -> (Library, Option<String>) {
        let mut inner = Inner {
            roots: vec![],
            tracks: HashMap::new(),
            rev: 0,
            sorted: None,
        };
        let mut err = None;
        match std::fs::read(path) {
            Ok(data) => match serde_json::from_slice::<Index>(&data) {
                Ok(ix) => {
                    inner.roots = ix.roots;
                    for mut t in ix.tracks {
                        if ix.version < INDEX_VERSION {
                            t.size = -1; // stale: the next scan reads it again
                        }
                        inner.tracks.insert(t.path.clone(), t);
                    }
                }
                Err(e) => err = Some(format!("library.json: {e}")),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => err = Some(e.to_string()),
        }
        (
            Library {
                path: path.to_path_buf(),
                inner: RwLock::new(inner),
                save_lock: Mutex::new(()),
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
        self.r().tracks.values().find(|t| t.sum == sum).cloned()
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
                let p = std::fs::canonicalize(r).unwrap_or_else(|_| PathBuf::from(r));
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

        {
            let mut g = self.w();
            g.roots = abs;
            g.tracks = next;
            g.rev += 1;
        }
        self.save().map_err(|e| e.to_string())?;
        Ok(st)
    }

    /// Writes the index atomically.
    pub fn save(&self) -> std::io::Result<()> {
        let _g = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        let ix = Index {
            version: INDEX_VERSION,
            roots: self.roots(),
            tracks: (*self.tracks()).clone(),
        };
        let data = serde_json::to_vec(&ix)?;
        util::write_atomic(&self.path, &data)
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
        g.tracks.insert(path.to_string(), t.clone());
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
                .is_some_and(|rest| rest.starts_with('/'))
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
    }

    #[test]
    fn track_numbers() {
        assert_eq!(track_no("3"), 3);
        assert_eq!(track_no("3/12"), 3);
        assert_eq!(track_no("x"), 0);
    }

    #[test]
    fn index_round_trips_in_the_go_format() {
        let json = r#"{"version":3,"roots":["/m"],"tracks":[{"path":"/m/a.xm","size":10,"mtime":"2025-12-19T07:50:00.5+03:30","title":"A","format":"XM","type":"xm","duration_ms":1000}]}"#;
        let dir = std::env::temp_dir().join(format!("mozvox-lib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("library.json");
        std::fs::write(&f, json).unwrap();
        let (lib, err) = Library::open(&f);
        assert!(err.is_none());
        let t = lib.get("/m/a.xm").unwrap();
        assert_eq!(
            (t.title.as_str(), t.duration_ms, t.kind.as_str()),
            ("A", 1000, "xm")
        );
        assert_eq!(t.name(), "A");
        assert_eq!(lib.tracks().len(), 1);
        assert!(lib.in_folders("/m/a.xm") && lib.count_in_folders() == 1);
        lib.save().unwrap();
        let (lib2, _) = Library::open(&f);
        assert_eq!(lib2.get("/m/a.xm").unwrap(), t);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_damaged_index_starts_empty() {
        let dir = std::env::temp_dir().join(format!("mozvox-lib2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("library.json");
        std::fs::write(&f, "{nope").unwrap();
        let (lib, err) = Library::open(&f);
        assert!(err.is_some() && lib.len() == 0);
        std::fs::remove_dir_all(dir).ok();
    }
}
