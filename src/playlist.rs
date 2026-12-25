//! Named track lists, kept in the database, and M3U/M3U8 reading and writing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::smart;
use crate::util::rfc3339;

/// An ordered list of track paths.
#[derive(Clone, Serialize, Deserialize, Debug, Default, PartialEq)]
pub struct Playlist {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default, with = "rfc3339")]
    pub created: i64,
    #[serde(default, with = "rfc3339")]
    pub updated: i64,
    #[serde(default)]
    pub tracks: Vec<String>,
    /// Makes this a smart playlist: its tracks are chosen by the rules, and
    /// `tracks` is unused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart: Option<smart::Query>,
    /// The folder the playlist was made from (opened with or dropped on
    /// mozvox); opening it again refreshes the tracks.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
}

impl Playlist {
    /// Inserts paths before index `at` (clamped; use `tracks.len()` to append).
    pub fn add(&mut self, at: usize, paths: &[String]) {
        let at = at.min(self.tracks.len());
        let tail = self.tracks.split_off(at);
        self.tracks.extend_from_slice(paths);
        self.tracks.extend(tail);
    }

    /// Deletes the tracks at the given indexes.
    pub fn remove(&mut self, idx: &[usize]) {
        let mut i = 0;
        self.tracks.retain(|_| {
            let keep = !idx.contains(&i);
            i += 1;
            keep
        });
    }

    /// Moves the track at `from` to index `to`.
    pub fn move_track(&mut self, from: usize, to: usize) {
        if from >= self.tracks.len() {
            return;
        }
        let t = self.tracks.remove(from);
        self.tracks.insert(to.min(self.tracks.len()), t);
    }

    pub fn is_smart(&self) -> bool {
        self.smart.is_some()
    }
}

#[derive(Debug)]
pub enum Error {
    NotFound,
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotFound => write!(f, "playlist not found"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::NotFound
        } else {
            Error::Io(e.to_string())
        }
    }
}

impl From<String> for Error {
    fn from(e: String) -> Self {
        Error::Io(e)
    }
}

/// Keeps playlists in the `playlist` and `playlist_track` tables.
pub struct Store {
    db: Arc<Db>,
}

const COLUMNS: &str = "id, name, created, updated, folder, smart";

fn playlist_of_row(r: &rusqlite::Row) -> rusqlite::Result<Playlist> {
    let smart: Option<String> = r.get(5)?;
    Ok(Playlist {
        id: r.get(0)?,
        name: r.get(1)?,
        created: r.get(2)?,
        updated: r.get(3)?,
        folder: r.get(4)?,
        smart: smart.and_then(|j| serde_json::from_str(&j).ok()),
        tracks: Vec::new(),
    })
}

impl Store {
    pub fn new(db: Arc<Db>) -> Store {
        Store { db }
    }

    /// All playlists: in the order `set_order` stored, then the others by
    /// name.
    pub fn list(&self) -> Vec<Playlist> {
        self.db
            .with(|c| {
                let mut lists: Vec<Playlist> = c
                    .prepare(&format!(
                        "SELECT {COLUMNS} FROM playlist
                         ORDER BY position IS NULL, position, lower(name), id"
                    ))?
                    .query_map([], playlist_of_row)?
                    .collect::<Result<_, _>>()?;
                let at: std::collections::HashMap<String, usize> = lists
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.id.clone(), i))
                    .collect();
                let mut st =
                    c.prepare("SELECT playlist, path FROM playlist_track ORDER BY playlist, pos")?;
                let mut rows = st.query([])?;
                while let Some(r) = rows.next()? {
                    if let Some(&i) = at.get(&r.get::<_, String>(0)?) {
                        lists[i].tracks.push(r.get(1)?);
                    }
                }
                Ok(lists)
            })
            .unwrap_or_default()
    }

    /// Stores the order `list` returns: `ids` first, in this order.
    pub fn set_order(&self, ids: &[String]) -> Result<(), Error> {
        Ok(self.db.transaction(|tx| {
            tx.execute("UPDATE playlist SET position = NULL", [])?;
            for (i, id) in ids.iter().enumerate() {
                tx.execute(
                    "UPDATE playlist SET position = ?2 WHERE id = ?1",
                    (id, i as i64 + 1),
                )?;
            }
            Ok(())
        })?)
    }

    /// Loads one playlist.
    pub fn get(&self, id: &str) -> Result<Playlist, Error> {
        if !valid_id(id) {
            return Err(Error::NotFound);
        }
        let found = self.db.with(|c| {
            let p = match c.query_row(
                &format!("SELECT {COLUMNS} FROM playlist WHERE id = ?1"),
                [id],
                playlist_of_row,
            ) {
                Ok(p) => p,
                Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
                Err(e) => return Err(e),
            };
            let tracks = c
                .prepare("SELECT path FROM playlist_track WHERE playlist = ?1 ORDER BY pos")?
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(Playlist { tracks, ..p }))
        })?;
        found.ok_or(Error::NotFound)
    }

    /// Stores a new playlist.
    pub fn create(&self, name: &str, tracks: &[String]) -> Result<Playlist, Error> {
        let now = crate::util::unix_now() * 1_000_000_000;
        let p = Playlist {
            id: new_id(),
            name: name.into(),
            created: now,
            updated: now,
            tracks: tracks.to_vec(),
            smart: None,
            folder: String::new(),
        };
        self.write(&p)?;
        Ok(p)
    }

    /// Stores changes to an existing playlist.
    pub fn save(&self, p: &mut Playlist) -> Result<(), Error> {
        self.get(&p.id)?;
        p.updated = crate::util::unix_now() * 1_000_000_000;
        self.write(p)
    }

    /// Puts a playlist back as it was (undo), with the times it had.
    pub fn restore(&self, p: &Playlist) -> Result<(), Error> {
        self.write(p)
    }

    /// Writes the playlist and all its tracks, or nothing.
    fn write(&self, p: &Playlist) -> Result<(), Error> {
        let smart = match &p.smart {
            Some(q) => Some(serde_json::to_string(q).map_err(|e| Error::Io(e.to_string()))?),
            None => None,
        };
        Ok(self.db.transaction(|tx| {
            tx.execute(
                "INSERT INTO playlist(id, name, created, updated, folder, smart)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, updated = excluded.updated,
                    folder = excluded.folder, smart = excluded.smart",
                (&p.id, &p.name, p.created, p.updated, &p.folder, &smart),
            )?;
            tx.execute("DELETE FROM playlist_track WHERE playlist = ?1", [&p.id])?;
            let mut ins =
                tx.prepare("INSERT INTO playlist_track(playlist, pos, path) VALUES (?1, ?2, ?3)")?;
            for (i, t) in p.tracks.iter().enumerate() {
                ins.execute((&p.id, i as i64, t))?;
            }
            Ok(())
        })?)
    }

    /// Removes a playlist.
    pub fn delete(&self, id: &str) -> Result<(), Error> {
        if !valid_id(id) {
            return Err(Error::NotFound);
        }
        let n = self
            .db
            .with(|c| c.execute("DELETE FROM playlist WHERE id = ?1", [id]))?;
        if n == 0 { Err(Error::NotFound) } else { Ok(()) }
    }
}

/// IDs are random hex, so names can change freely and never collide.
fn new_id() -> String {
    let n: u64 = rand::random();
    format!("{n:016x}")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

// ---- M3U ----

/// Reads an M3U or M3U8 playlist (UTF-8, with or without a BOM or #EXTM3U
/// header). Relative paths are resolved against the file's folder and file://
/// URLs are converted; other URLs are skipped. The name is the #PLAYLIST name,
/// or the file name without its extension.
pub fn read_m3u(path: &Path) -> std::io::Result<(String, Vec<String>)> {
    let data = std::fs::read(path)?;
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data);
    let text = String::from_utf8_lossy(data);
    let base = path.parent().unwrap_or(Path::new("."));
    let mut name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut tracks = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(n) = line.strip_prefix("#PLAYLIST:") {
            if !n.trim().is_empty() {
                name = n.trim().into();
            }
        } else if !line.starts_with('#') {
            if let Some(p) = resolve(base, line) {
                tracks.push(p);
            }
        }
    }
    Ok((name, tracks))
}

fn resolve(base: &Path, entry: &str) -> Option<String> {
    if let Some(i) = entry.find("://") {
        if i > 0 {
            let rest = entry.strip_prefix("file://")?;
            let path = percent_decode(rest);
            // file:///C:/music/a.mp3 is the path C:\music\a.mp3.
            if cfg!(windows) {
                let drive = path.as_bytes().get(2) == Some(&b':');
                let path = if drive {
                    path.trim_start_matches('/')
                } else {
                    &path
                };
                return Some(path.replace('/', "\\"));
            }
            return Some(path);
        }
    }
    // Playlists written elsewhere use / in paths; Windows takes both, but the paths are kept
    // in its own form.
    let entry = if cfg!(windows) {
        entry.replace('/', "\\")
    } else {
        entry.to_string()
    };
    let p = PathBuf::from(entry);
    let p = if p.is_absolute() { p } else { base.join(p) };
    Some(clean(&p).to_string_lossy().into_owned())
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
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

/// Lexically cleans a path (`.` and `..`).
pub fn clean(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// What `write_m3u` knows of a track for #EXTINF: title, length in seconds.
pub type TrackInfo<'a> = &'a dyn Fn(&str) -> Option<(String, i64)>;

/// Writes `p` as an extended M3U (UTF-8). With `relative` set, tracks are
/// written relative to the playlist's folder where possible.
pub fn write_m3u(
    path: &Path,
    p: &Playlist,
    relative: bool,
    info: Option<TrackInfo>,
) -> std::io::Result<()> {
    let one_line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut b = String::from("#EXTM3U\n");
    b.push_str(&format!("#PLAYLIST:{}\n", one_line(&p.name)));
    let dir = plain(std::fs::canonicalize(
        path.parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )?);
    for t in &p.tracks {
        if let Some(info) = info {
            if let Some((title, secs)) = info(t) {
                b.push_str(&format!(
                    "#EXTINF:{},{}\n",
                    if secs > 0 { secs } else { -1 },
                    one_line(&title)
                ));
            }
        }
        let mut entry = t.clone();
        if relative {
            if let Some(rel) = relative_to(&dir, Path::new(t)) {
                // Written with /, which every player reads.
                entry = rel.to_string_lossy().replace('\\', "/");
            }
        }
        b.push_str(&entry);
        b.push('\n');
    }
    std::fs::write(path, b)
}

/// A path without Windows' `\\?\` prefix (which `canonicalize` adds), so that it compares with
/// the paths the rest of the app has.
pub fn plain(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => p,
    }
}

fn relative_to(base: &Path, target: &Path) -> Option<PathBuf> {
    let target = clean(target);
    if !target.is_absolute() {
        return None;
    }
    let (bc, tc): (Vec<_>, Vec<_>) = (base.components().collect(), target.components().collect());
    let common = bc.iter().zip(&tc).take_while(|(a, b)| a == b).count();
    if common == 0 {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in common..bc.len() {
        out.push("..");
    }
    for c in &tc[common..] {
        out.push(c.as_os_str());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mozvox-pl-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        // The temporary folder may be named by its short form on Windows.
        plain(std::fs::canonicalize(d).unwrap())
    }

    fn store() -> Store {
        Store::new(Db::memory())
    }

    #[test]
    fn create_get_save_delete() {
        let s = store();
        let mut p = s.create("Mix", &["/a".into(), "/b".into()]).unwrap();
        assert_eq!(s.get(&p.id).unwrap().tracks, vec!["/a", "/b"]);
        p.add(1, &["/x".into()]);
        p.name = "Renamed".into();
        s.save(&mut p).unwrap();
        assert_eq!(s.get(&p.id).unwrap().tracks, vec!["/a", "/x", "/b"]);
        s.delete(&p.id).unwrap();
        assert!(matches!(s.get(&p.id), Err(Error::NotFound)));
        assert!(matches!(s.get("../etc"), Err(Error::NotFound)));
        assert!(matches!(s.delete(&p.id), Err(Error::NotFound)));
    }

    #[test]
    fn list_orders_by_stored_order_then_name() {
        let s = store();
        let b = s.create("b", &[]).unwrap();
        let a = s.create("a", &[]).unwrap();
        let c = s.create("C", &[]).unwrap();
        let names = |s: &Store| s.list().into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(&s), vec!["a", "b", "C"]);
        s.set_order(&[c.id.clone(), b.id.clone()]).unwrap();
        assert_eq!(names(&s), vec!["C", "b", "a"]);
        let _ = a;
    }

    #[test]
    fn edit_helpers() {
        let mut p = Playlist {
            tracks: (0..5).map(|i| i.to_string()).collect(),
            ..Default::default()
        };
        p.remove(&[1, 3]);
        assert_eq!(p.tracks, vec!["0", "2", "4"]);
        p.move_track(0, 2);
        assert_eq!(p.tracks, vec!["2", "4", "0"]);
    }

    #[test]
    fn m3u_round_trip_with_relative_paths() {
        let d = dir("m3u");
        let pl = Playlist {
            name: "My  list".into(),
            tracks: vec![
                d.join("a.xm").to_string_lossy().into(),
                d.join("sub").join("b.xm").to_string_lossy().into(),
            ],
            ..Default::default()
        };
        let f = d.join("out.m3u8");
        let info = |p: &str| {
            if p.ends_with("a.xm") {
                Some(("A tune".to_string(), 61))
            } else {
                None
            }
        };
        write_m3u(&f, &pl, true, Some(&info)).unwrap();
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(
            text.contains("#PLAYLIST:My list")
                && text.contains("#EXTINF:61,A tune")
                && text.contains("\nsub/b.xm\n"),
            "{text}"
        );
        let (name, tracks) = read_m3u(&f).unwrap();
        assert_eq!(name, "My list");
        assert_eq!(
            tracks,
            pl.tracks.iter().map(|t| t.to_string()).collect::<Vec<_>>()
        );
        std::fs::remove_dir_all(d).ok();
    }

    // Unix paths in the test; Windows turns them into its own form.
    #[cfg(unix)]
    #[test]
    fn m3u_skips_urls_and_decodes_file_urls() {
        let d = dir("urls");
        let f = d.join("l.m3u");
        std::fs::write(
            &f,
            "#EXTM3U\nhttp://x/y.mp3\nfile:///m/a%20b.xm\n../up.xm\n",
        )
        .unwrap();
        let (_, t) = read_m3u(&f).unwrap();
        assert_eq!(t[0], "/m/a b.xm");
        assert_eq!(t[1], clean(&d.join("../up.xm")).to_string_lossy());
        assert_eq!(t.len(), 2);
        std::fs::remove_dir_all(d).ok();
    }
}
