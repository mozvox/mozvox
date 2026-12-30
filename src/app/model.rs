//! The app's state and actions, without the window: the stores, the engine,
//! the track lists of each view, playlists, scanning, converting, and what
//! the next start restores. Nothing here touches the interface; the `shell`
//! reads it and shows it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::undo::{Change, Entry};
use crate::engine::{Callbacks, Current, Ended, Engine};
use crate::favorites;
use crate::history;
use crate::home;
use crate::library::{self, Library, Track};
use crate::lyrics::{self, Lyrics};
use crate::playlist::{self, Playlist};
use crate::queue::Repeat;
use crate::search;
use crate::settings::{self};
use crate::smart;
use crate::stats::Stats;
use crate::trackid;
use crate::util;
use crate::{core, crash, dirs};

/// The sidebar's pages; a playlist's is "pl:" and its ID.
pub const VIEW_HOME: &str = "home";
pub const VIEW_LIBRARY: &str = "library";
pub const VIEW_QUEUE: &str = "queue";
pub const VIEW_FAVORITES: &str = "favorites";
pub const VIEW_STATS: &str = "stats";
pub const PL_PREFIX: &str = "pl:";
/// A virtual smart playlist: one that is not stored, nor in the sidebar, until added.
pub const PRESET_PREFIX: &str = "preset:";

/// One line of a track list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowData {
    /// Unique in the list (queue rows can repeat a path).
    pub key: String,
    pub path: String,
    /// The place in the queue or playlist; -1 in the library.
    pub idx: i32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: String,
    pub format: String,
    pub kind: String,
    pub folder: String,
    pub file: String,
    pub track_no: i64,
    pub duration: Duration,
    pub fav: bool,
    pub plays: u32,
    /// Unix seconds of the last counted play; 0 if never.
    pub last: i64,
    pub lyrics: bool,
    pub err: String,
}

/// The extra column's choices: key, label.
pub const COLUMNS: &[(&str, &str)] = &[
    ("format", "Format"),
    ("artist", "Artist"),
    ("album", "Album"),
    ("genre", "Genre"),
    ("year", "Year"),
    ("type", "File type"),
    ("folder", "Folder"),
    ("file", "File name"),
    ("plays", "Plays"),
    ("last_played", "Last played"),
];

pub fn column_label(key: &str) -> &'static str {
    COLUMNS
        .iter()
        .find(|c| c.0 == key)
        .map(|c| c.1)
        .unwrap_or("Format")
}

impl RowData {
    /// The text of the extra column.
    pub fn extra(&self, col: &str) -> String {
        match col {
            "artist" => self.artist.clone(),
            "album" => self.album.clone(),
            "genre" => self.genre.clone(),
            "year" => self.year.clone(),
            "type" => self.kind.clone(),
            "folder" => self.folder.clone(),
            "file" => self.file.clone(),
            "plays" => {
                if self.plays == 0 {
                    String::new()
                } else {
                    self.plays.to_string()
                }
            }
            "last_played" => {
                if self.last == 0 {
                    String::new()
                } else {
                    let (y, m, d, ..) = util::local_civil(self.last);
                    format!("{y:04}-{m:02}-{d:02}")
                }
            }
            _ => self.format.clone(),
        }
    }
}

/// Keeps the rows matching the search words, exact matches first.
pub fn filter(rows: Vec<RowData>, q: &str) -> Vec<RowData> {
    let query = search::Query::new(q);
    if query.is_empty() {
        return rows;
    }
    let (mut exact, mut fuzzy) = (Vec::new(), Vec::new());
    for r in rows {
        let ix = search::Index::new(
            &[
                r.title.as_str(),
                &r.artist,
                &r.album,
                &r.genre,
                &r.year,
                &r.format,
                &r.folder,
                &r.file,
            ]
            .join(" "),
        );
        match query.matches(&ix) {
            (false, _) => {}
            (true, true) => exact.push(r),
            (true, false) => fuzzy.push(r),
        }
    }
    exact.extend(fuzzy);
    exact
}

/// Orders rows by a column; "" keeps their order.
pub fn sort(mut rows: Vec<RowData>, key: &str, desc: bool) -> Vec<RowData> {
    if key.is_empty() {
        return rows;
    }
    let lc = |s: &str| s.to_lowercase();
    rows.sort_by(|a, b| {
        let o = match key {
            "title" => lc(&a.title).cmp(&lc(&b.title)),
            "artist" => lc(&a.artist).cmp(&lc(&b.artist)),
            "album" => lc(&a.album).cmp(&lc(&b.album)),
            "genre" => lc(&a.genre).cmp(&lc(&b.genre)),
            "year" => a.year.cmp(&b.year),
            "format" => a.format.cmp(&b.format),
            "type" => a.kind.cmp(&b.kind),
            "folder" => lc(&a.folder).cmp(&lc(&b.folder)),
            "file" => lc(&a.file).cmp(&lc(&b.file)),
            "plays" => a.plays.cmp(&b.plays),
            "last_played" => a.last.cmp(&b.last),
            "track" => a.track_no.cmp(&b.track_no),
            "length" => a.duration.cmp(&b.duration),
            _ => std::cmp::Ordering::Equal,
        };
        if desc { o.reverse() } else { o }
    });
    rows
}

/// Where `meta` keeps the last session's state and the home page's lists.
pub const STATE_KEY: &str = "state";
pub const HOME_KEY: &str = "home";

/// What the next start restores: the list the queue came from, the playing
/// track of the queue and where it was. The queue itself is kept in
/// the database's queue table, written only when it changes.
#[derive(Serialize, Deserialize, Default, Debug)]
struct SavedState {
    /// The page the queue was made from.
    view: String,
    /// Queue index of the track, -1 for none.
    index: i64,
    /// Where it was.
    pos_ms: i64,
    /// A check that the stored queue belongs to it.
    queue_len: usize,
}

/// The home page's playlists, kept between visits.
#[derive(Serialize, Deserialize, Default)]
pub struct HomeSaved {
    /// Unix nanoseconds.
    #[serde(default, with = "util::rfc3339")]
    pub updated: i64,
    #[serde(default)]
    pub seed: i64,
    #[serde(default)]
    pub lists: Vec<HomeCached>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct HomeCached {
    #[serde(flatten)]
    pub list: home::HomeList,
    pub paths: Vec<String>,
}

/// A home playlist with the tracks it selects; `ready` is false while they
/// are being worked out.
#[derive(Clone, Debug, PartialEq)]
pub struct HomeCard {
    pub list: home::HomeList,
    pub paths: Vec<String>,
    pub ready: bool,
}

#[derive(Default)]
struct Inner {
    /// The view the queue was made from.
    play_view: String,
    saved_qv: u64,
    restoring: bool,
    /// A track was restored: select it once it is open.
    pub restored: bool,
    probing: HashSet<String>,
    last_notified: String,
    home_cards: Vec<HomeCard>,
    home_updated: i64,
    home_seed: i64,
    home_loaded: bool,
}

/// The app's state and actions.
pub struct Model {
    pub db: Arc<crate::db::Db>,
    pub set: settings::Store,
    pub lib: Library,
    pub favs: favorites::Store,
    pub hist: history::Store,
    pub stats: Stats,
    pub lists: playlist::Store,
    pub eng: Engine,
    inner: Mutex<Inner>,
    undo: Mutex<super::undo::Undo>,
    /// Files that failed to play in this run, with why.
    bad: Mutex<std::collections::HashMap<String, String>>,
    scan_cancel: Mutex<Option<Arc<AtomicBool>>>,
    export_cancel: Mutex<Option<Arc<AtomicBool>>>,
    home_gen: AtomicI64,
    /// Bumped whenever the library, favorites, queue or lists change.
    pub rev: std::sync::atomic::AtomicU64,
    pub warnings: Vec<String>,
    data_dir: PathBuf,
}

/// Where the interface learns of what the engine does.
pub struct Hooks {
    pub changed: Box<dyn Fn() + Send + Sync>,
    pub error: Box<dyn Fn(String, String) + Send + Sync>,
}

impl Model {
    /// Opens the stores in the user's folders.
    pub fn open(hooks: Hooks, silent: bool) -> Result<Arc<Model>, String> {
        let mut warnings = Vec::new();
        let (set, err) = settings::Store::open();
        warnings.extend(err.map(|e| format!("settings: {e}")));
        let data = dirs::data_dir().ok_or("no home folder")?;
        std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
        let db = crate::db::Db::open(&data.join("mozvox.db"))?;
        let (lib, err) = Library::open(db.clone());
        warnings.extend(err);
        let favs = favorites::Store::open(db.clone())?;
        let lists = playlist::Store::new(db.clone());
        let hist = history::Store::open(db.clone())?;
        let stats = match Stats::load(&hist) {
            Ok(s) => s,
            Err(e) => {
                warnings.push(format!("statistics: {e}"));
                Stats::new()
            }
        };
        let s = set.get();
        let model = Arc::new_cyclic(|weak: &std::sync::Weak<Model>| {
            let (w1, w2) = (weak.clone(), weak.clone());
            let changed = hooks.changed;
            let error = hooks.error;
            let cb = Callbacks {
                changed: Box::new(move || changed()),
                ended: Box::new(move |e: Ended| {
                    if let Some(m) = w1.upgrade() {
                        m.record_play(&e);
                    }
                }),
                error: Box::new(move |p, e| {
                    if let Some(m) = w2.upgrade() {
                        m.bad
                            .lock()
                            .unwrap_or_else(|x| x.into_inner())
                            .insert(p.clone(), e.clone());
                        m.bump();
                    }
                    error(p, e)
                }),
            };
            let eng = if silent {
                Engine::silent(cb)
            } else {
                Engine::new(cb)
            };
            Model {
                db,
                set,
                lib,
                favs,
                hist,
                stats,
                lists,
                eng,
                inner: Mutex::new(Inner::default()),
                undo: Mutex::new(super::undo::Undo::default()),
                bad: Mutex::new(Default::default()),
                scan_cancel: Mutex::new(None),
                export_cancel: Mutex::new(None),
                home_gen: AtomicI64::new(0),
                rev: std::sync::atomic::AtomicU64::new(0),
                warnings,
                data_dir: data,
            }
        });
        model.apply_core_files();
        model.eng.set_volume(s.volume);
        model.eng.set_effects(s.effects.clone());
        model.eng.set_gapless(s.gapless);
        model.eng.set_previous_restarts(s.previous == "restart");
        model.eng.set_shuffle(s.shuffle);
        model.eng.set_repeat(Repeat::parse(&s.repeat));
        Ok(model)
    }

    fn g(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn bump(&self) {
        self.rev.fetch_add(1, Ordering::Relaxed);
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Gives mozvox-core the SoundFont, BIOS and ROM of the settings.
    pub fn apply_core_files(&self) {
        if core::load().is_err() {
            return;
        }
        let s = self.set.get();
        for (path, f) in [
            (
                s.core.soundfont.as_str(),
                core::set_soundfont as fn(&str) -> Result<(), String>,
            ),
            (s.core.psf_bios.as_str(), core::set_psf_bios),
            (s.core.rhythm_rom.as_str(), core::set_rhythm_rom),
        ] {
            if let Err(e) = f(path) {
                crash::logf(format_args!("{e}"));
            }
        }
    }

    // ---- the history ----

    /// Stores a finished play in the history and statistics.
    pub fn record_play(&self, e: &Ended) {
        match self.hist.record(&e.to_history()) {
            Ok(Some(p)) => {
                self.stats.add(p);
                self.bump();
            }
            Ok(None) => {}
            Err(err) => crash::logf(format_args!("history: {err}")),
        }
    }

    // ---- favorites ----

    pub fn sum_of(&self, path: &str) -> String {
        match self.lib.get(path) {
            Some(t) if !t.sum.is_empty() => t.sum,
            _ => trackid::file(Path::new(path)).unwrap_or_default(),
        }
    }

    /// Whether the track at `path` is liked.
    pub fn is_fav(&self, path: &str) -> bool {
        if let Some(t) = self.lib.get(path) {
            if !t.sum.is_empty() {
                return self.favs.has(&t.sum);
            }
        }
        trackid::file(Path::new(path))
            .map(|s| self.favs.has(&s))
            .unwrap_or(false)
    }

    /// Likes or unlikes the tracks at `paths` (all liked when any is not).
    pub fn toggle_fav(&self, paths: &[String]) -> Result<(), String> {
        let on = paths.iter().any(|p| !self.is_fav(p));
        let mut before = Vec::new();
        for p in paths {
            let sum = self.sum_of(p);
            if !sum.is_empty() {
                before.push((sum.clone(), p.clone(), self.favs.has(&sum)));
                self.favs.set(&sum, p, on)?;
            }
        }
        if !before.is_empty() {
            let what = match (on, before.len()) {
                (true, 1) => "liked a song".to_string(),
                (false, 1) => "unliked a song".to_string(),
                (true, n) => format!("liked {n} songs"),
                (false, n) => format!("unliked {n} songs"),
            };
            self.note(what, Change::Likes(before));
        }
        self.bump();
        Ok(())
    }

    // ---- lists ----

    /// A row never reads a file: a track the library does not know yet shows
    /// its file name, and is read in the background (see `probe`).
    fn row(&self, path: &str, idx: i32, unknown: &mut Vec<String>) -> RowData {
        let t = match self.lib.get(path) {
            Some(t) => t,
            None => {
                unknown.push(path.to_string());
                Track {
                    path: path.into(),
                    ..Default::default()
                }
            }
        };
        let mut r = self.row_of(&t, idx);
        // A file that is gone, or that failed to play, is marked as such.
        if r.err.is_empty() {
            if let Some(e) = self.bad.lock().unwrap_or_else(|x| x.into_inner()).get(path) {
                r.err = e.clone();
            } else if !Path::new(path).exists() {
                r.err = "File not found".into();
            }
        }
        r
    }

    fn row_of(&self, t: &Track, idx: i32) -> RowData {
        let st = self.stats.track(&t.path);
        RowData {
            key: t.path.clone(),
            path: t.path.clone(),
            idx,
            title: t.name(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            genre: t.genre.clone(),
            year: t.year.clone(),
            format: t.format.clone(),
            kind: t.kind.clone(),
            folder: Path::new(&t.path)
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            file: util::base_name(&t.path),
            track_no: t.track_no,
            duration: t.duration(),
            fav: !t.sum.is_empty() && self.favs.has(&t.sum),
            plays: st.plays,
            last: st.last_played,
            lyrics: t.lyrics,
            err: t.error.clone(),
        }
    }

    /// Builds the track list of a view. Tracks the library does not know yet
    /// are read in the background (`on_probed` is called when they are).
    pub fn rows(
        self: &Arc<Self>,
        view: &str,
        on_probed: &Arc<dyn Fn() + Send + Sync>,
    ) -> Vec<RowData> {
        let mut unknown = Vec::new();
        let keyed = |mut r: RowData, i: usize| {
            r.key = format!("{i}|{}", r.path);
            r
        };
        let rows: Vec<RowData> = if view == VIEW_QUEUE {
            self.eng
                .queue()
                .iter()
                .enumerate()
                .map(|(i, p)| keyed(self.row(p, i as i32, &mut unknown), i))
                .collect()
        } else if view == VIEW_FAVORITES {
            let mut rows = Vec::new();
            for f in self.favs.list() {
                let path = self
                    .lib
                    .by_sum(&f.checksum)
                    .map(|t| t.path)
                    .unwrap_or(f.path);
                if std::fs::metadata(&path).is_err() {
                    continue;
                }
                rows.push(self.row(&path, -1, &mut unknown));
            }
            rows
        } else if let Some(id) = view.strip_prefix(PRESET_PREFIX) {
            self.home_tracks(id)
                .iter()
                .map(|t| self.row_of(t, -1))
                .collect()
        } else if let Some(id) = view.strip_prefix(PL_PREFIX) {
            match self.lists.get(id) {
                Err(_) => vec![],
                Ok(pl) if pl.smart.is_some() => self
                    .smart_tracks(&pl)
                    .iter()
                    .map(|t| self.row_of(t, -1))
                    .collect(),
                Ok(pl) => pl
                    .tracks
                    .iter()
                    .enumerate()
                    .map(|(i, p)| keyed(self.row(p, i as i32, &mut unknown), i))
                    .collect(),
            }
        } else {
            self.lib
                .tracks()
                .iter()
                .filter(|t| t.error.is_empty() && self.lib.in_folders(&t.path))
                .map(|t| self.row_of(t, -1))
                .collect()
        };
        if !unknown.is_empty() {
            self.probe(unknown, on_probed.clone());
        }
        rows
    }

    /// The rows of a view that match a search, exact matches first. In the
    /// library the full-text index finds them at once; the typo-tolerant pass
    /// over every row runs only when there are few exact ones.
    pub fn search_rows(
        self: &Arc<Self>,
        view: &str,
        query: &str,
        on_probed: &Arc<dyn Fn() + Send + Sync>,
    ) -> Vec<RowData> {
        const TYPOS_BELOW: usize = 30;
        if view == VIEW_LIBRARY {
            if let Some(found) = self.lib.search(query) {
                let exact: Vec<RowData> = self
                    .lib
                    .tracks()
                    .iter()
                    .filter(|t| found.contains(&t.path))
                    .filter(|t| t.error.is_empty() && self.lib.in_folders(&t.path))
                    .map(|t| self.row_of(t, -1))
                    .collect();
                if exact.len() >= TYPOS_BELOW {
                    return exact;
                }
            }
        }
        filter(self.rows(view, on_probed), query)
    }

    pub fn smart_tracks(&self, pl: &Playlist) -> Vec<Track> {
        match &pl.smart {
            Some(q) => smart::evaluate(
                q,
                &self.lib.tracks(),
                &|p| self.stats.track(p),
                util::unix_now(),
            ),
            None => vec![],
        }
    }

    /// Reads tags of files the library does not know yet, in the background,
    /// and tells when a burst has been read.
    fn probe(self: &Arc<Self>, paths: Vec<String>, done: Arc<dyn Fn() + Send + Sync>) {
        let todo: Vec<String> = {
            let mut g = self.g();
            paths
                .into_iter()
                .filter(|p| g.probing.insert(p.clone()))
                .collect()
        };
        if todo.is_empty() {
            return;
        }
        let m = self.clone();
        crash::spawn("tag reader", move || {
            for p in &todo {
                crash::guard("tag reader", || {
                    m.lib.ensure(p);
                });
                m.g().probing.remove(p);
            }
            let _ = m.lib.save(); // what was read is kept for the next start
            done();
        });
    }

    // ---- playlists ----

    pub fn create_playlist(&self, name: &str, paths: &[String]) -> Option<Playlist> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let pl = self.lists.create(name, paths).ok()?;
        self.note(
            format!("created “{}”", pl.name),
            Change::Playlist {
                id: pl.id.clone(),
                before: None,
            },
        );
        Some(pl)
    }

    // ---- undo ----

    fn note(&self, what: String, change: Change) {
        self.undo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Entry { what, change });
    }

    /// Remembers a playlist as it is, before a change of it.
    fn note_playlist(&self, pl: &Playlist, what: String) {
        self.note(
            what,
            Change::Playlist {
                id: pl.id.clone(),
                before: Some(pl.clone()),
            },
        );
    }

    /// Takes back the last change; what it was, if there was one.
    pub fn undo(&self) -> Option<String> {
        self.step(true)
    }

    /// Does again what was taken back.
    pub fn redo(&self) -> Option<String> {
        self.step(false)
    }

    fn step(&self, undoing: bool) -> Option<String> {
        let entry = {
            let mut u = self.undo.lock().unwrap_or_else(|e| e.into_inner());
            if undoing { u.pop_undo() } else { u.pop_redo() }?
        };
        let inverse = self.apply(entry.change.clone());
        let mut u = self.undo.lock().unwrap_or_else(|e| e.into_inner());
        match inverse {
            Ok(change) => {
                let back = Entry {
                    what: entry.what.clone(),
                    change,
                };
                if undoing {
                    u.keep_for_redo(back)
                } else {
                    u.keep_for_undo(back)
                }
                drop(u);
                self.bump();
                Some(entry.what)
            }
            Err(_) => {
                // What it referred to is gone: forget the history.
                u.clear();
                None
            }
        }
    }

    /// Puts a state back; returns the change that undoes this one.
    fn apply(&self, change: Change) -> Result<Change, String> {
        match change {
            Change::Playlist { id, before } => {
                let current = self.lists.get(&id).ok();
                match &before {
                    Some(p) => self.lists.restore(p).map_err(|e| e.to_string())?,
                    None => {
                        let _ = self.lists.delete(&id);
                    }
                }
                Ok(Change::Playlist {
                    id,
                    before: current,
                })
            }
            Change::Likes(items) => {
                let mut inverse = Vec::new();
                for (sum, path, on) in items {
                    inverse.push((sum.clone(), path.clone(), self.favs.has(&sum)));
                    self.favs.set(&sum, &path, on)?;
                }
                Ok(Change::Likes(inverse))
            }
        }
    }

    /// Renames a playlist.
    pub fn rename_playlist(&self, id: &str, name: &str) -> Result<(), String> {
        let mut pl = self.lists.get(id).map_err(|e| e.to_string())?;
        self.note_playlist(&pl, format!("renamed “{}”", pl.name));
        pl.name = name.into();
        self.lists.save(&mut pl).map_err(|e| e.to_string())
    }

    /// Deletes a playlist (Ctrl+Z brings it back).
    pub fn delete_playlist(&self, id: &str) {
        if let Ok(pl) = self.lists.get(id) {
            self.note_playlist(&pl, format!("deleted “{}”", pl.name));
        }
        let _ = self.lists.delete(id);
    }

    /// Saves a playlist whose rules or name were edited.
    pub fn save_playlist_edit(
        &self,
        before: Option<&Playlist>,
        pl: &mut Playlist,
    ) -> Result<(), String> {
        if let Some(b) = before {
            self.note_playlist(b, format!("changed “{}”", b.name));
        }
        self.lists.save(pl).map_err(|e| e.to_string())
    }

    /// Appends paths to a playlist; returns its name.
    pub fn add_to_playlist(&self, id: &str, paths: &[String]) -> Result<String, String> {
        self.insert_into_playlist(id, None, paths)
    }

    /// Puts paths into a playlist before position `at` (None: at the end);
    /// returns its name.
    pub fn insert_into_playlist(
        &self,
        id: &str,
        at: Option<usize>,
        paths: &[String],
    ) -> Result<String, String> {
        let mut pl = self.lists.get(id).map_err(|e| e.to_string())?;
        if pl.smart.is_some() {
            return Err("A smart playlist is made by its rules".into());
        }
        self.note_playlist(
            &pl,
            format!(
                "added {} to “{}”",
                util::plural(paths.len(), "a song", &format!("{} songs", paths.len())),
                pl.name
            ),
        );
        pl.add(at.unwrap_or(pl.tracks.len()), paths);
        self.lists.save(&mut pl).map_err(|e| e.to_string())?;
        self.bump();
        Ok(pl.name)
    }

    /// Removes rows from the queue or the playlist shown.
    pub fn remove_from_list(&self, view: &str, idx: &[usize]) {
        if view == VIEW_QUEUE {
            self.eng.remove(idx);
            return;
        }
        let Some(id) = view.strip_prefix(PL_PREFIX) else {
            return;
        };
        let Ok(mut pl) = self.lists.get(id) else {
            return;
        };
        if pl.smart.is_some() {
            return;
        }
        self.note_playlist(&pl, format!("removed songs from “{}”", pl.name));
        pl.remove(idx);
        let _ = self.lists.save(&mut pl);
        self.bump();
    }

    /// Reorders the queue or the playlist shown.
    pub fn move_in_list(&self, view: &str, order: &[usize]) {
        if view == VIEW_QUEUE {
            self.eng.permute(order);
            return;
        }
        let Some(id) = view.strip_prefix(PL_PREFIX) else {
            return;
        };
        let Ok(mut pl) = self.lists.get(id) else {
            return;
        };
        if pl.smart.is_some() || order.len() != pl.tracks.len() {
            return;
        }
        self.note_playlist(&pl, format!("moved songs in “{}”", pl.name));
        pl.tracks = order.iter().map(|&o| pl.tracks[o].clone()).collect();
        let _ = self.lists.save(&mut pl);
        self.bump();
    }

    /// Puts playlist `id` before playlist `target` ("" puts it last). It works
    /// by IDs, not positions, so the list may have changed since the place was
    /// chosen.
    pub fn place_before(&self, id: &str, target: &str) {
        let ids: Vec<String> = self
            .lists
            .list()
            .into_iter()
            .map(|p| p.id)
            .filter(|p| p != id)
            .collect();
        let at = ids.iter().position(|x| x == target).unwrap_or(ids.len());
        let mut out = ids.clone();
        out.insert(at, id.to_string());
        let _ = self.lists.set_order(&out);
        self.bump();
    }

    pub fn playlist_is_smart(&self, id: &str) -> bool {
        self.lists
            .get(id)
            .map(|p| p.smart.is_some())
            .unwrap_or(false)
    }

    /// Makes (or refreshes) the playlist named after a folder.
    pub fn folder_playlist(&self, folder: &str, paths: &[String]) -> Option<String> {
        for mut pl in self.lists.list() {
            if pl.folder == folder {
                pl.tracks = paths.to_vec();
                let _ = self.lists.save(&mut pl);
                self.bump();
                return Some(pl.id);
            }
        }
        let mut pl = self.lists.create(&util::base_name(folder), paths).ok()?;
        pl.folder = folder.into();
        let _ = self.lists.save(&mut pl);
        self.bump();
        Some(pl.id)
    }

    // ---- the library ----

    pub fn add_folder(self: &Arc<Self>, dir: &str, progress: ScanProgress) {
        self.set.update(|s| {
            if !s.library.folders.iter().any(|f| f == dir) {
                s.library.folders.push(dir.into());
            }
        });
        self.rescan(progress);
    }

    pub fn remove_folder(self: &Arc<Self>, dir: &str, progress: ScanProgress) {
        self.set.update(|s| s.library.folders.retain(|f| f != dir));
        self.rescan(progress);
    }

    /// Reads the library folders in the background.
    pub fn rescan(self: &Arc<Self>, progress: ScanProgress) {
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(old) = self
            .scan_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(cancel.clone())
        {
            old.store(true, Ordering::Relaxed);
        }
        let roots = self.set.get().library.folders;
        let m = self.clone();
        crash::spawn("scan", move || {
            (progress)(ScanEvent::Started);
            let res = m.lib.scan(&cancel, &roots, &|d, t| {
                (progress)(ScanEvent::Reading(d, t))
            });
            let cancelled = cancel.load(Ordering::Relaxed);
            if !cancelled {
                m.bump();
            }
            (progress)(ScanEvent::Finished(res, cancelled));
        });
    }

    pub fn cancel_scan(&self) {
        if let Some(c) = self
            .scan_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            c.store(true, Ordering::Relaxed);
        }
    }

    // ---- opening files ----

    /// Turns files, folders and playlist files into track paths; the second
    /// value is the last folder found.
    pub fn expand(&self, inputs: &[String]) -> (Vec<String>, Option<String>) {
        let mut paths = Vec::new();
        let mut folder = None;
        for input in inputs {
            let Ok(md) = std::fs::metadata(input) else {
                continue;
            };
            if md.is_dir() {
                folder = Some(input.clone());
                let root = crate::playlist::plain(
                    std::fs::canonicalize(input).unwrap_or_else(|_| PathBuf::from(input)),
                );
                let mut it = walkdir::WalkDir::new(&root).follow_links(true).into_iter();
                while let Some(e) = it.next() {
                    let Ok(e) = e else { continue };
                    if e.file_type().is_dir() {
                        if e.depth() > 0 && e.file_name().to_string_lossy().starts_with('.') {
                            it.skip_current_dir();
                        }
                        continue;
                    }
                    let p = e.path().to_string_lossy().into_owned();
                    if library::supported(&p) {
                        paths.push(p);
                    }
                }
                paths.sort_by_key(|p| p.to_lowercase());
            } else if is_playlist_file(input) {
                if let Ok(es) = crate::player::read_playlist(Path::new(input)) {
                    paths.extend(
                        es.into_iter()
                            .map(|e| e.path)
                            .filter(|p| library::supported(p)),
                    );
                }
            } else if library::supported(input) {
                paths.push(input.clone());
            }
        }
        (paths, folder)
    }

    // ---- sound ----

    pub fn set_volume(&self, v: f64) -> f64 {
        let limit = if self.set.get().volume_boost {
            2.0
        } else {
            1.0
        };
        let v = v.clamp(0.0, limit);
        self.eng.set_volume(v);
        self.set.update(|s| s.volume = v);
        v
    }

    pub fn set_effects(&self, mut fx: settings::Effects) {
        fx.validate();
        self.eng.set_effects(fx.clone());
        self.set.update(|s| s.effects = fx);
    }

    // ---- state of the last session ----

    /// Writes the playing state (when the setting is on). Cheap enough to call
    /// every few seconds: the queue is written only after it changed.
    pub fn save_state(&self) {
        if !self.set.get().restore_state || self.g().restoring {
            return;
        }
        let qv = self.eng.queue_version();
        let write_queue = {
            let mut g = self.g();
            let changed = qv != g.saved_qv;
            g.saved_qv = qv;
            changed
        };
        if write_queue {
            let _ = self.db.set_queue(&self.eng.queue());
        }
        let queue_len = self.eng.queue_len();
        let mut st = SavedState {
            view: self.g().play_view.clone(),
            index: self.eng.index().map(|i| i as i64).unwrap_or(-1),
            pos_ms: 0,
            queue_len,
        };
        if self.eng.current().is_some() {
            st.pos_ms = self.eng.position().as_millis() as i64;
        } else if self.eng.loading().is_none() {
            st.index = -1;
        } else {
            return; // opening a track: keep what was saved
        }
        if let Ok(j) = serde_json::to_string(&st) {
            let _ = self.db.set_meta(STATE_KEY, &j);
        }
    }

    /// Reopens the saved queue, paused on its track at its position. Returns
    /// the view to show.
    pub fn restore_state(&self) -> Option<String> {
        if !self.set.get().restore_state {
            return None;
        }
        let st: SavedState = serde_json::from_str(&self.db.meta(STATE_KEY)?).ok()?;
        let queue = self.db.queue();
        if queue.is_empty() || queue.len() != st.queue_len {
            return None;
        }
        {
            let mut g = self.g();
            g.saved_qv = u64::MAX;
            g.restoring = true;
        }
        let start = usize::try_from(st.index).ok().filter(|i| *i < queue.len());
        self.eng.set_queue(queue, start, false);
        if start.is_some() {
            self.eng
                .seek(Duration::from_millis(st.pos_ms.max(0) as u64));
        }
        let mut view = st.view.clone();
        let has_list = |v: &str| {
            v.strip_prefix(PL_PREFIX)
                .is_some_and(|id| self.lists.get(id).is_ok())
        };
        if view.is_empty()
            || view == VIEW_STATS
            || view == VIEW_HOME
            || (view.starts_with(PL_PREFIX) && !has_list(&view))
        {
            view = VIEW_QUEUE.into();
        }
        let mut g = self.g();
        g.play_view = view.clone();
        g.restoring = false;
        g.restored = start.is_some();
        Some(view)
    }

    pub fn set_play_view(&self, view: &str) {
        self.g().play_view = view.into();
    }

    pub fn play_view(&self) -> String {
        self.g().play_view.clone()
    }

    /// Takes the "a track was restored" flag.
    pub fn take_restored(&self) -> bool {
        std::mem::take(&mut self.g().restored)
    }

    pub fn last_notified(&self) -> String {
        self.g().last_notified.clone()
    }

    pub fn set_last_notified(&self, s: String) {
        self.g().last_notified = s;
    }

    /// Stops playback and saves what is open.
    pub fn close(&self) {
        self.save_state();
        self.cancel_scan();
        self.cancel_export();
        self.eng.close();
        self.hist.close();
        let _ = self.lib.save();
        self.db.checkpoint();
    }

    // ---- lyrics ----

    /// The track's lyrics: the file's tags, then a lyrics file.
    pub fn lyrics_for(&self, cur: &Current) -> Option<Lyrics> {
        match lyrics::from_text(&cur.lyrics, "tags") {
            Some(l) if l.synced => Some(l),
            Some(l) => match lyrics::find_file(&cur.path) {
                Some(side) if side.synced => Some(side),
                _ => Some(l),
            },
            None => lyrics::find_file(&cur.path),
        }
    }

    // ---- converting ----

    /// Converts the paths in the background; `progress` hears of each file.
    pub fn run_export(
        self: &Arc<Self>,
        paths: Vec<String>,
        o: crate::export::Options,
        progress: ExportProgress,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(old) = self
            .export_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(cancel.clone())
        {
            old.store(true, Ordering::Relaxed);
        }
        self.set.update(|s| {
            s.export.dir = o.dir.to_string_lossy().into_owned();
            s.export.replace = o.replace;
            s.export.quality = o.quality.as_str().into();
        });
        crash::spawn("export", move || {
            let total = paths.len();
            progress(ExportEvent::Progress(0, total));
            let res = crate::export::run(&cancel, &paths, &o, &|d, t| {
                progress(ExportEvent::Progress(d, t))
            });
            progress(ExportEvent::Done(
                crate::export::summary(&res),
                cancel.load(Ordering::Relaxed),
            ));
        });
    }

    pub fn cancel_export(&self) {
        if let Some(c) = self
            .export_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            c.store(true, Ordering::Relaxed);
        }
    }

    // ---- the home page's playlists ----

    /// Fills the home page's playlists from what the last visit (maybe of an
    /// earlier run) found, so that the page is whole when it opens; fixed lists
    /// not known yet show as being prepared.
    pub fn init_home(&self) {
        let mut g = self.g();
        if g.home_loaded {
            return;
        }
        g.home_loaded = true;
        let saved: HomeSaved = self
            .db
            .meta(HOME_KEY)
            .and_then(|d| serde_json::from_str(&d).ok())
            .unwrap_or_default();
        g.home_updated = saved.updated / 1_000_000_000;
        g.home_seed = saved.seed;
        let mut cards: Vec<HomeCard> = saved
            .lists
            .iter()
            .map(|c| HomeCard {
                list: c.list.clone(),
                paths: c.paths.clone(),
                ready: true,
            })
            .collect();
        for l in home::static_lists() {
            if !cards.iter().any(|c| c.list.id == l.id) {
                cards.push(HomeCard {
                    list: l,
                    paths: vec![],
                    ready: false,
                });
            }
        }
        g.home_cards = sorted_cards(cards);
    }

    pub fn home_cards(&self) -> Vec<HomeCard> {
        self.g().home_cards.clone()
    }

    /// Describes a home list for its page: as the card was made, else from its ID.
    pub fn home_info_of(&self, id: &str) -> Option<home::HomeList> {
        self.g()
            .home_cards
            .iter()
            .find(|c| c.list.id == id)
            .map(|c| c.list.clone())
            .or_else(|| home::info(id))
    }

    /// What the home list with the ID holds now.
    pub fn home_tracks(&self, id: &str) -> Vec<Track> {
        let seed = self.g().home_seed;
        let tracks = self.lib.tracks();
        home::Env {
            tracks: &tracks,
            stats: &self.stats,
            seed,
            now: util::unix_now(),
        }
        .eval(id)
    }

    /// How often the home playlists are worked out again.
    pub const HOME_EVERY: i64 = 3600;

    /// Works the home playlists out again when it is time (or `force`).
    /// Nothing is made while there are no statistics. `on_group` hears of each
    /// group as it is done, `on_done` when all are.
    pub fn refresh_home_if_due(
        self: &Arc<Self>,
        force: bool,
        on_group: Arc<dyn Fn() + Send + Sync>,
        on_done: Arc<dyn Fn() + Send + Sync>,
    ) -> bool {
        if self.stats.is_empty() {
            return false;
        }
        self.init_home();
        let due = {
            let g = self.g();
            force
                || util::unix_now() - g.home_updated >= Self::HOME_EVERY
                || g.home_cards.iter().any(|c| !c.ready)
        };
        if !due {
            return false;
        }
        let epoch = self.home_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let seed = util::unix_now() * 1_000_000_007 ^ std::process::id() as i64;
        self.g().home_seed = seed;
        let m = self.clone();
        crash::spawn("home playlists", move || {
            let tracks = m.lib.tracks();
            let env = home::Env {
                tracks: &tracks,
                stats: &m.stats,
                seed,
                now: util::unix_now(),
            };
            let mut all: Vec<HomeCached> = Vec::new();
            for group in home::GROUPS {
                if m.home_gen.load(Ordering::Relaxed) != epoch {
                    return;
                }
                let mut made = Vec::new();
                for l in env.group_lists(group) {
                    let paths: Vec<String> = env.eval(&l.id).into_iter().map(|t| t.path).collect();
                    made.push(HomeCard {
                        list: l.clone(),
                        paths: paths.clone(),
                        ready: true,
                    });
                    all.push(HomeCached { list: l, paths });
                }
                {
                    let mut g = m.g();
                    if m.home_gen.load(Ordering::Relaxed) != epoch {
                        return;
                    }
                    let mut next: Vec<HomeCard> = std::mem::take(&mut g.home_cards)
                        .into_iter()
                        .filter(|c| c.list.group != *group)
                        .collect();
                    next.extend(made);
                    g.home_cards = sorted_cards(next);
                }
                on_group();
            }
            let now = util::unix_now();
            let saved = HomeSaved {
                updated: now * 1_000_000_000,
                seed,
                lists: all,
            };
            if let Ok(j) = serde_json::to_string(&saved) {
                let _ = m.db.set_meta(HOME_KEY, &j);
            }
            if m.home_gen.load(Ordering::Relaxed) == epoch {
                m.g().home_updated = now;
                on_done();
            }
        });
        true
    }
}

/// Puts the cards in the order of their groups (the order within a group stays).
pub fn sorted_cards(mut cards: Vec<HomeCard>) -> Vec<HomeCard> {
    cards.sort_by_key(|c| home::group_index(&c.list.group));
    cards
}

pub fn is_playlist_file(p: &str) -> bool {
    matches!(
        util::ext_of(p).as_str(),
        "m3u" | "m3u8" | "pls" | "xspf" | "wpl" | "asx" | "cue"
    )
}

/// What a scan tells.
pub enum ScanEvent {
    Started,
    Reading(usize, usize),
    /// The result, and whether it was cancelled.
    Finished(Result<library::Stats, String>, bool),
}

pub type ScanProgress = Arc<dyn Fn(ScanEvent) + Send + Sync>;

/// What a conversion tells.
pub enum ExportEvent {
    Progress(usize, usize),
    /// The summary, and whether it was cancelled.
    Done(String, bool),
}

pub type ExportProgress = Arc<dyn Fn(ExportEvent) + Send + Sync>;

/// A subtitle for a track: artist and album.
pub fn subtitle(artist: &str, album: &str) -> String {
    match (artist.is_empty(), album.is_empty()) {
        (false, false) => format!("{artist} · {album}"),
        (false, true) => artist.into(),
        _ => album.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(title: &str, artist: &str) -> RowData {
        RowData {
            key: title.into(),
            path: format!("/m/{title}"),
            title: title.into(),
            artist: artist.into(),
            ..Default::default()
        }
    }

    #[test]
    fn filter_puts_exact_matches_before_typos() {
        let rows = vec![
            r("Moonlight", "A"),
            r("Mondlicht", "B"),
            r("Other", "Mooon"),
        ];
        let out = filter(rows, "moonlight");
        assert_eq!(
            out.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(),
            vec!["Moonlight"]
        );
        let rows = vec![r("Moonligth song", "A"), r("Moonlight", "A")];
        let out = filter(rows, "moonlight");
        assert_eq!(out[0].title, "Moonlight");
        assert_eq!(out.len(), 2);
        assert_eq!(filter(vec![r("a", "b")], "").len(), 1);
    }

    #[test]
    fn sort_by_columns() {
        let mut a = r("b", "x");
        a.duration = Duration::from_secs(5);
        let mut b = r("A", "y");
        b.duration = Duration::from_secs(9);
        let rows = vec![a, b];
        assert_eq!(sort(rows.clone(), "title", false)[0].title, "A");
        assert_eq!(sort(rows.clone(), "length", true)[0].title, "A");
        assert_eq!(sort(rows.clone(), "", true)[0].title, "b");
        assert_eq!(sort(rows, "artist", true)[0].artist, "y");
    }

    #[test]
    fn extra_columns() {
        let mut x = r("t", "Art");
        x.plays = 3;
        x.last = 1_700_000_000;
        x.format = "XM".into();
        assert_eq!(x.extra("artist"), "Art");
        assert_eq!(x.extra("plays"), "3");
        assert_eq!(x.extra("format"), "XM");
        assert_eq!(x.extra("anything"), "XM");
        assert!(x.extra("last_played").starts_with("2023-11-1"));
        assert_eq!(r("t", "").extra("plays"), "");
        assert_eq!(column_label("last_played"), "Last played");
        assert_eq!(column_label("zzz"), "Format");
    }

    #[test]
    fn subtitles() {
        assert_eq!(subtitle("A", "B"), "A · B");
        assert_eq!(subtitle("A", ""), "A");
        assert_eq!(subtitle("", "B"), "B");
    }

    #[test]
    fn playlist_files_by_extension() {
        assert!(is_playlist_file("/a/b.M3U8") && is_playlist_file("x.cue"));
        assert!(!is_playlist_file("x.xm"));
    }

    #[test]
    fn cards_are_grouped_in_order() {
        let c = |id: &str, g: &str| HomeCard {
            list: home::HomeList {
                id: id.into(),
                group: g.into(),
                ..Default::default()
            },
            paths: vec![],
            ready: true,
        };
        let out = sorted_cards(vec![
            c("a", home::GRP_TIDY),
            c("b", home::GRP_JUMP),
            c("c", home::GRP_TIDY),
            c("d", home::GRP_JUMP),
        ]);
        assert_eq!(
            out.iter().map(|x| x.list.id.as_str()).collect::<Vec<_>>(),
            vec!["b", "d", "a", "c"]
        );
    }
}
