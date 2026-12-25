//! The window's side of the app: it owns the Slint models, turns what the
//! `Model` knows into what the window shows, and does what the window asks.
//! Everything here runs on the interface thread; other threads reach it
//! through `post`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Model as _, ModelRc, SharedString, VecModel};

use super::covers::{self, Job, Loader};
use super::model::{
    self, Model, PL_PREFIX, PRESET_PREFIX, RowData, VIEW_FAVORITES, VIEW_HOME, VIEW_LIBRARY,
    VIEW_QUEUE, VIEW_STATS,
};
use super::platform;
use crate::lyrics::Lyrics;
use crate::playlist::Playlist;
use crate::queue::Repeat;
use crate::ui::*;
use crate::util;

thread_local! {
    static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
}

/// Runs `f` on the interface thread, with the shell.
pub fn post(f: impl FnOnce(&Rc<Shell>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(sh) = SHELL.with(|s| s.borrow().clone()) {
            f(&sh);
        }
    });
}

pub fn install(sh: Rc<Shell>) {
    SHELL.with(|s| *s.borrow_mut() = Some(sh));
}

/// What a row of a list drags: the rows (resolved when dropped, from the
/// selection), or a playlist.
#[derive(Clone)]
pub enum Payload {
    Rows { view: String, index: usize },
    Playlist { id: String },
}

/// The playing track, as the window shows it.
#[derive(Clone, Default)]
pub struct Now {
    pub path: String,
    pub idx: i32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Duration,
    pub cover_raw: Option<Arc<Vec<u8>>>,
    pub meta: HashMap<String, String>,
}

/// What the confirmation dialog is about.
#[derive(Clone)]
pub enum Confirm {
    DeletePlaylist(String),
    RemoveFolder(String),
    /// Clearing all data takes two confirmations: the first, then the last.
    ClearData,
    ClearDataLast,
    ClearSearches,
}

pub struct St {
    pub view: String,
    pub query: String,
    pub sort_key: String,
    pub sort_desc: bool,
    pub column: String,
    pub rows: Vec<RowData>,
    pub list_gen: u64,
    pub selected: HashSet<String>,
    pub anchor: Option<usize>,
    pub key_index: HashMap<String, usize>,
    pub path_index: HashMap<String, Vec<usize>>,
    pub cover_cache: HashMap<String, Image>,
    pub cover_asked: HashSet<String>,
    pub thumbs: HashMap<String, Image>,
    pub grid_none: HashSet<String>,
    pub playlists: Vec<Playlist>,
    pub now: Option<Now>,
    pub now_cover: Option<Image>,
    pub lyrics: Option<Lyrics>,
    /// Until when the seek bar shows where a seek is going, not where the sound is.
    pub seek_hold: Option<Instant>,
    pub toast_gen: u64,
    pub pending_tracks: Vec<String>,
    pub rename_id: String,
    pub confirm: Option<Confirm>,
    pub export_paths: Vec<String>,
    pub edit_smart: Option<super::dialogs::SmartEdit>,
    pub tick: u64,
    pub last_rev: u64,
    pub last_media: String,
    pub last_playing: Option<bool>,
    pub last_pos_text: String,
    pub window_geometry_saved: Option<Instant>,
    /// The last press on a row had Ctrl or Shift held.
    pub press_mods: bool,
    /// The list the picker (Ctrl+P, Ctrl+Shift+P) is showing.
    pub picker: Option<super::commands::Picker>,
    /// The views visited, the latest first.
    pub recent: Vec<String>,
    /// The commands run from the palette, the latest first.
    pub recent_commands: Vec<String>,
    /// Songs copied where the system clipboard cannot hold files.
    pub clip: Vec<String>,
}

impl St {
    /// What the picker of `mode` ranks first among equals.
    pub fn recent_ids(&self, mode: super::commands::Mode) -> Vec<String> {
        match mode {
            super::commands::Mode::Views => self.recent.clone(),
            super::commands::Mode::Commands => self.recent_commands.clone(),
        }
    }
}

pub struct Shell {
    pub m: Arc<Model>,
    pub win: slint::Weak<MainWindow>,
    pub st: RefCell<St>,
    pub rows_model: Rc<VecModel<Row>>,
    pub playlists_model: Rc<VecModel<PlaylistItem>>,
    pub lyrics_model: Rc<VecModel<LyricLine>>,
    pub home_model: Rc<VecModel<HomeGroup>>,
    /// The cards of each group of `home_model`, kept to update them in place.
    pub home_cards: RefCell<Vec<Rc<VecModel<HomeCard>>>>,
    pub loader: RefCell<Option<Arc<Loader>>>,
    pub timers: RefCell<Vec<slint::Timer>>,
    pub media: RefCell<Option<platform::Media>>,
    pub tray: RefCell<Option<Tray>>,
    pub toast_timer: slint::Timer,
    pub quitting: Cell<bool>,
}

/// The "list changed" hook the model's tag reader calls.
fn probed() -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(|| {
        post(|sh| {
            sh.m.bump();
        })
    })
}

impl Shell {
    pub fn new(m: Arc<Model>, win: &MainWindow) -> Rc<Shell> {
        let s = m.set.get();
        let st = St {
            view: VIEW_LIBRARY.into(),
            query: String::new(),
            sort_key: s.ui.library_sort.clone(),
            sort_desc: false,
            column: s.ui.column.clone(),
            rows: vec![],
            list_gen: 0,
            selected: HashSet::new(),
            anchor: None,
            key_index: HashMap::new(),
            path_index: HashMap::new(),
            cover_cache: HashMap::new(),
            cover_asked: HashSet::new(),
            thumbs: HashMap::new(),
            grid_none: HashSet::new(),
            playlists: vec![],
            now: None,
            now_cover: None,
            lyrics: None,
            seek_hold: None,
            toast_gen: 0,
            pending_tracks: vec![],
            rename_id: String::new(),
            confirm: None,
            export_paths: vec![],
            edit_smart: None,
            tick: 0,
            last_rev: u64::MAX,
            last_media: String::new(),
            last_playing: None,
            last_pos_text: String::new(),
            window_geometry_saved: None,
            press_mods: false,
            picker: None,
            recent: vec![],
            recent_commands: if s.ui.remember_searches {
                Shell::saved_commands(&m.db)
            } else {
                vec![]
            },
            clip: vec![],
        };
        Rc::new(Shell {
            m,
            win: win.as_weak(),
            st: RefCell::new(st),
            rows_model: Rc::new(VecModel::default()),
            playlists_model: Rc::new(VecModel::default()),
            lyrics_model: Rc::new(VecModel::default()),
            home_model: Rc::new(VecModel::default()),
            home_cards: RefCell::new(vec![]),
            loader: RefCell::new(None),
            timers: RefCell::new(vec![]),
            media: RefCell::new(None),
            tray: RefCell::new(None),
            toast_timer: slint::Timer::default(),
            quitting: Cell::new(false),
        })
    }

    pub fn ui(&self) -> Option<MainWindow> {
        self.win.upgrade()
    }

    // ---- small messages ----

    /// Shows a short message above the player.
    pub fn toast(self: &Rc<Self>, msg: &str) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        a.set_toast(msg.into());
        a.set_toast_visible(true);
        let sh = self.clone();
        self.toast_timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(4000),
            move || {
                if let Some(ui) = sh.ui() {
                    ui.global::<App>().set_toast_visible(false);
                }
            },
        );
    }

    // ---- loading pictures ----

    pub fn loader(self: &Rc<Self>) -> Arc<Loader> {
        if let Some(l) = self.loader.borrow().as_ref() {
            return l.clone();
        }
        let dir = self.m.data_dir().join("thumbs");
        let l = Loader::start(
            dir,
            Duration::from_millis(600),
            Arc::new(|r: covers::Loaded| {
                post(move |sh| sh.picture_loaded(r));
            }),
        );
        *self.loader.borrow_mut() = Some(l.clone());
        l
    }

    fn picture_loaded(self: &Rc<Self>, r: covers::Loaded) {
        let img = r.pixels.map(Image::from_rgba8);
        if r.grid {
            {
                let mut st = self.st.borrow_mut();
                match img {
                    Some(i) => {
                        st.thumbs.insert(r.key, i);
                    }
                    None => {
                        st.grid_none.insert(r.key);
                    }
                }
            }
            self.refresh_home_ui();
            return;
        }
        if r.key.starts_with("pl|") {
            if let Some(i) = img {
                self.st.borrow_mut().thumbs.insert(r.key.clone(), i);
                self.rebuild_playlist_items();
            }
            return;
        }
        let Some(img) = img else { return };
        let path = r.key;
        let mut st = self.st.borrow_mut();
        if st.cover_cache.len() > 1500 {
            st.cover_cache.clear();
            st.cover_asked.clear();
        }
        st.cover_cache.insert(path.clone(), img.clone());
        let idxs = st.path_index.get(&path).cloned().unwrap_or_default();
        drop(st);
        for i in idxs {
            if let Some(mut row) = self.rows_model.row_data(i) {
                row.has_cover = true;
                row.cover = img.clone();
                self.rows_model.set_row_data(i, row);
            }
        }
    }

    // ---- the track list ----

    fn to_row(&self, st: &St, r: &RowData, sel: bool) -> Row {
        let sub = if !r.artist.is_empty() {
            r.artist.clone()
        } else if !r.err.is_empty() {
            r.err.clone()
        } else {
            r.album.clone()
        };
        let cover = st.cover_cache.get(&r.path);
        Row {
            key: r.key.as_str().into(),
            path: r.path.as_str().into(),
            idx: r.idx,
            title: r.title.as_str().into(),
            subtitle: sub.into(),
            extra: r.extra(&st.column).into(),
            length: util::length_text(r.duration).into(),
            track_no: if r.track_no > 0 {
                r.track_no.to_string().into()
            } else {
                SharedString::new()
            },
            fav: r.fav,
            lyrics: r.lyrics,
            err: !r.err.is_empty(),
            selected: sel,
            has_cover: cover.is_some(),
            cover: cover.cloned().unwrap_or_default(),
        }
    }

    /// Works the shown rows out in the background and puts them in the list.
    pub fn refresh_list(self: &Rc<Self>) {
        let (epoch, view, query, sort_key, sort_desc) = {
            let mut st = self.st.borrow_mut();
            st.list_gen += 1;
            (
                st.list_gen,
                st.view.clone(),
                st.query.clone(),
                st.sort_key.clone(),
                st.sort_desc,
            )
        };
        if view == VIEW_HOME || view == VIEW_STATS {
            return;
        }
        let m = self.m.clone();
        crate::crash::spawn("list", move || {
            let mut rows = if query.trim().is_empty() {
                m.rows(&view, &probed())
            } else {
                m.search_rows(&view, &query, &probed())
            };
            if query.is_empty() {
                rows = model::sort(rows, &sort_key, sort_desc);
            }
            post(move |sh| sh.apply_rows(epoch, rows));
        });
    }

    fn apply_rows(self: &Rc<Self>, epoch: u64, rows: Vec<RowData>) {
        let Some(ui) = self.ui() else { return };
        if self.st.borrow().list_gen != epoch {
            return;
        }
        let a = ui.global::<App>();
        let mut st = self.st.borrow_mut();
        // The same rows in the same order change in place, so that the list
        // keeps its place while a heart or a count changes.
        let same_shape =
            st.rows.len() == rows.len() && st.rows.iter().zip(&rows).all(|(a, b)| a.key == b.key);
        let valid: HashSet<String> = rows.iter().map(|r| r.key.clone()).collect();
        st.selected.retain(|k| valid.contains(k));
        let extra_chars = rows
            .iter()
            .map(|r| r.extra(&st.column).chars().count())
            .max()
            .unwrap_or(0)
            .max(column_label_len(&st.column));
        a.set_extra_chars(extra_chars as i32);
        if same_shape {
            let changed: Vec<usize> = (0..rows.len()).filter(|&i| st.rows[i] != rows[i]).collect();
            let updates: Vec<(usize, Row)> = changed
                .iter()
                .map(|&i| {
                    (
                        i,
                        self.to_row(&st, &rows[i], st.selected.contains(&rows[i].key)),
                    )
                })
                .collect();
            st.rows = rows;
            drop(st);
            for (i, r) in updates {
                self.rows_model.set_row_data(i, r);
            }
        } else {
            let slint_rows: Vec<Row> = rows
                .iter()
                .map(|r| self.to_row(&st, r, st.selected.contains(&r.key)))
                .collect();
            st.key_index = rows
                .iter()
                .enumerate()
                .map(|(i, r)| (r.key.clone(), i))
                .collect();
            let mut pi: HashMap<String, Vec<usize>> = HashMap::new();
            for (i, r) in rows.iter().enumerate() {
                pi.entry(r.path.clone()).or_default().push(i);
            }
            st.path_index = pi;
            st.rows = rows;
            let anchor_ok = st.anchor.is_some_and(|i| i < st.rows.len());
            if !anchor_ok {
                st.anchor = None;
            }
            drop(st);
            self.rows_model.set_vec(slint_rows);
        }
        self.update_empty_text(&ui);
    }

    fn update_empty_text(&self, ui: &MainWindow) {
        let st = self.st.borrow();
        let a = ui.global::<App>();
        let no_tracks = st.rows.is_empty() && st.query.is_empty();
        let text = if !st.query.is_empty() && st.rows.is_empty() {
            "No matches".to_string()
        } else {
            match st.view.as_str() {
                VIEW_QUEUE => "The queue is empty".into(),
                VIEW_FAVORITES => "No favorites yet: click the heart on a track".into(),
                v if v.starts_with(PRESET_PREFIX) => {
                    "Nothing matches this playlist right now".into()
                }
                v if v.starts_with(PL_PREFIX) => "This playlist is empty".into(),
                _ => "Your library is empty".into(),
            }
        };
        a.set_empty_text(text.into());
        a.set_empty_library(no_tracks && st.view == VIEW_LIBRARY);
    }

    /// Rebuilds one row of the model from the shown data.
    pub fn refresh_row(&self, i: usize) {
        let st = self.st.borrow();
        if let Some(r) = st.rows.get(i) {
            let row = self.to_row(&st, r, st.selected.contains(&r.key));
            drop(st);
            self.rows_model.set_row_data(i, row);
        }
    }

    // ---- selection ----

    pub fn set_selection_public(&self, sel: HashSet<String>, anchor: Option<usize>) {
        self.set_selection(sel, anchor);
    }

    fn set_selection(&self, sel: HashSet<String>, anchor: Option<usize>) {
        let (changed, _) = {
            let mut st = self.st.borrow_mut();
            let changed: Vec<usize> = st
                .selected
                .symmetric_difference(&sel)
                .filter_map(|k| st.key_index.get(k).copied())
                .collect();
            st.selected = sel;
            if anchor.is_some() {
                st.anchor = anchor;
            }
            (changed, ())
        };
        for i in changed {
            if let Some(mut row) = self.rows_model.row_data(i) {
                let on = self.st.borrow().selected.contains(row.key.as_str());
                row.selected = on;
                self.rows_model.set_row_data(i, row);
            }
        }
    }

    pub fn press_row(&self, i: usize, ctrl: bool, shift: bool) {
        self.focus_keys();
        let (key, mut sel, anchor, keys) = {
            let st = self.st.borrow();
            let Some(r) = st.rows.get(i) else { return };
            (
                r.key.clone(),
                st.selected.clone(),
                st.anchor,
                st.rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>(),
            )
        };
        self.st.borrow_mut().press_mods = ctrl || shift;
        if shift {
            let a = anchor.unwrap_or(i);
            let (lo, hi) = (a.min(i), a.max(i));
            sel = keys[lo..=hi.min(keys.len() - 1)].iter().cloned().collect();
            self.set_selection(sel, None);
        } else if ctrl {
            if !sel.remove(&key) {
                sel.insert(key);
            }
            self.set_selection(sel, Some(i));
        } else if !sel.contains(&key) {
            self.set_selection(HashSet::from([key]), Some(i));
        } else {
            // Pressed on a chosen row: the choice stays (it may be dragged) until the click is over.
            self.st.borrow_mut().anchor = Some(i);
        }
    }

    /// A click on a row (a press and release without a drag) leaves just that row chosen.
    pub fn row_clicked(&self, i: usize) {
        let (key, many, mods) = {
            let st = self.st.borrow();
            let Some(r) = st.rows.get(i) else { return };
            (r.key.clone(), st.selected.len() > 1, st.press_mods)
        };
        if many && !mods {
            self.set_selection(HashSet::from([key]), Some(i));
        }
    }

    /// Moves the selection by one row (extending it with Shift).
    pub fn select_move(self: &Rc<Self>, dir: i32, extend: bool) {
        let cur = self.selection_cursor();
        let n = self.st.borrow().rows.len();
        let next = match cur {
            None => 0,
            Some(c) => (c as i32 + dir).clamp(0, n as i32 - 1) as usize,
        };
        self.select_to(cur, next, extend, dir);
    }

    /// Home, End, Page Up and Page Down: `kind` is 0, 1, 2 or 3 (see `Logic.select-jump`).
    pub fn select_jump(self: &Rc<Self>, kind: i32, extend: bool) {
        let cur = self.selection_cursor();
        let n = self.st.borrow().rows.len();
        if n == 0 {
            return;
        }
        let page = self
            .ui()
            .map(|ui| ui.global::<App>().get_page_rows().max(1) as usize)
            .unwrap_or(10);
        let here = cur.unwrap_or(0);
        let (next, dir) = match kind {
            0 => (0, -1),
            1 => (n - 1, 1),
            2 => (here.saturating_sub(page), -1),
            _ => ((here + page).min(n - 1), 1),
        };
        self.select_to(cur, next, extend, dir);
    }

    /// Where the selection is: the row the last move or click ended on.
    fn selection_cursor(&self) -> Option<usize> {
        let st = self.st.borrow();
        st.anchor
            .or_else(|| st.rows.iter().position(|r| st.selected.contains(&r.key)))
    }

    /// Selects row `next` (the range from `cur` with `extend`) and scrolls to it. Where the key
    /// could go no further, the edge glows instead.
    fn select_to(self: &Rc<Self>, cur: Option<usize>, next: usize, extend: bool, dir: i32) {
        if self.st.borrow().rows.is_empty() {
            return;
        }
        // At the end the key could not pass the edge glows; moving off it puts the glow out.
        if let Some(ui) = self.ui() {
            let a = ui.global::<App>();
            a.set_edge(if cur == Some(next) { dir.signum() } else { 0 });
            a.set_edge_tick(a.get_edge_tick() + 1);
        }
        if extend {
            self.press_row(next, false, true);
            self.st.borrow_mut().anchor = cur.or(Some(next));
        } else {
            self.press_row(next, false, false);
        }
        self.scroll_to_row(next);
    }

    /// The rows an action on row `i` applies to: the chosen ones when `i` is
    /// among them, else just `i`.
    pub fn rows_for(&self, i: usize) -> Vec<usize> {
        let st = self.st.borrow();
        let Some(r) = st.rows.get(i) else {
            return vec![];
        };
        if !st.selected.contains(&r.key) {
            return vec![i];
        }
        st.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| st.selected.contains(&r.key))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn paths_of(&self, idx: &[usize]) -> Vec<String> {
        let st = self.st.borrow();
        idx.iter()
            .filter_map(|i| st.rows.get(*i))
            .map(|r| r.path.clone())
            .collect()
    }

    // ---- views ----

    /// Gives the keyboard back to the shortcuts, from the search box or a closed dialog.
    /// Scrolls the list so that row `i` is in sight.
    pub fn scroll_to_row(&self, i: usize) {
        if let Some(ui) = self.ui() {
            let a = ui.global::<App>();
            a.set_reveal_row(i as i32);
            a.set_reveal_tick(a.get_reveal_tick() + 1);
        }
    }

    pub fn focus_keys(&self) {
        if let Some(ui) = self.ui() {
            let a = ui.global::<App>();
            a.set_keys_focus_tick(a.get_keys_focus_tick() + 1);
        }
    }

    pub fn set_view(self: &Rc<Self>, view: &str) {
        {
            let mut st = self.st.borrow_mut();
            if st.view == view && st.list_gen > 0 {
                return;
            }
            st.view = view.into();
            st.selected.clear();
            st.anchor = None;
            st.recent.retain(|v| v != view);
            st.recent.insert(0, view.into());
            st.recent.truncate(20);
        }
        self.apply_view_state();
        if view == VIEW_HOME {
            self.refresh_home_ui();
            self.start_home_refresh(false);
        } else if view == VIEW_STATS {
            self.refresh_stats();
        } else {
            self.refresh_list();
        }
    }

    /// Tells the window what page it shows and what the page offers.
    pub fn apply_view_state(&self) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        let st = self.st.borrow();
        let view = st.view.as_str();
        a.set_view(view.into());
        let (page, mut title, mut desc) = match view {
            VIEW_HOME => (Page::Home, "Home".to_string(), String::new()),
            VIEW_STATS => (Page::Stats, "Statistics".into(), String::new()),
            VIEW_QUEUE => (Page::Queue, "Queue".into(), String::new()),
            VIEW_FAVORITES => (Page::Favorites, "Favorites".into(), String::new()),
            v if v.starts_with(PL_PREFIX) => (Page::Playlist, String::new(), String::new()),
            v if v.starts_with(PRESET_PREFIX) => (Page::Preset, String::new(), String::new()),
            _ => (Page::Library, "Library".into(), String::new()),
        };
        if let Some(id) = view.strip_prefix(PRESET_PREFIX) {
            if let Some(l) = self.m.home_info_of(id) {
                title = l.name;
                desc = l.desc;
            } else {
                title = id.into();
            }
        }
        if let Some(id) = view.strip_prefix(PL_PREFIX) {
            title = st
                .playlists
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone())
                .unwrap_or_default();
        }
        a.set_page(page);
        let list_name = title.clone();
        a.set_view_title(title.into());
        a.set_view_desc(desc.into());
        let smart = view
            .strip_prefix(PL_PREFIX)
            .is_some_and(|id| st.playlists.iter().any(|p| p.id == id && p.smart.is_some()));
        let is_pl = view.starts_with(PL_PREFIX);
        a.set_view_is_playlist(is_pl);
        a.set_view_is_library(view == VIEW_LIBRARY);
        a.set_view_is_queue(view == VIEW_QUEUE);
        a.set_view_has_add_all(view == VIEW_FAVORITES || is_pl || view.starts_with(PRESET_PREFIX));
        a.set_removable(view == VIEW_QUEUE || (is_pl && !smart));
        let plain = st.query.is_empty() && (st.sort_key.is_empty() || view == VIEW_QUEUE);
        a.set_reorderable((view == VIEW_QUEUE || (is_pl && !smart)) && plain);
        a.set_accepts_files(is_pl && !smart);
        a.set_search_placeholder(
            match view {
                VIEW_QUEUE => "Search the queue".to_string(),
                VIEW_FAVORITES => "Search favorites".into(),
                VIEW_HOME => "Search playlists".into(),
                v if v.starts_with(PL_PREFIX) => format!("Search in “{list_name}” playlist"),
                v if v.starts_with(PRESET_PREFIX) => format!("Search in “{list_name}”"),
                _ => "Search the library".into(),
            }
            .into(),
        );
        a.set_sort_key(st.sort_key.as_str().into());
        a.set_sort_desc(st.sort_desc);
        a.set_column_key(st.column.as_str().into());
        a.set_column_label(model::column_label(&st.column).into());
    }

    // ---- sidebar: playlists ----

    pub fn reload_playlists(self: &Rc<Self>) {
        let lists = self.m.lists.list();
        self.st.borrow_mut().playlists = lists;
        self.rebuild_playlist_items();
        self.apply_view_state();
    }

    pub fn rebuild_playlist_items(self: &Rc<Self>) {
        let mut asks: Vec<Job> = Vec::new();
        let items: Vec<PlaylistItem> = {
            let mut st = self.st.borrow_mut();
            let pls = st.playlists.clone();
            pls.iter()
                .map(|p| {
                    let key = format!("pl|{}|{}", p.id, p.tracks.len());
                    let thumb = st.thumbs.get(&key).cloned();
                    if thumb.is_none()
                        && p.smart.is_none()
                        && !p.tracks.is_empty()
                        && st.cover_asked.insert(key.clone())
                    {
                        asks.push(Job::First(
                            key.clone(),
                            p.tracks.iter().take(8).cloned().collect(),
                        ));
                    }
                    PlaylistItem {
                        id: p.id.as_str().into(),
                        name: p.name.as_str().into(),
                        menu_name: menu_name(&p.name).into(),
                        initial: initial(&p.name).into(),
                        initial_font: initial_font(&p.name).into(),
                        songs: if p.smart.is_some() {
                            "Smart playlist: its rules choose the songs".to_string()
                        } else {
                            format!(
                                "{} {}",
                                util::grouped(p.tracks.len()),
                                if p.tracks.len() == 1 { "song" } else { "songs" }
                            )
                        }
                        .into(),
                        smart: p.smart.is_some(),
                        has_thumb: thumb.is_some(),
                        thumb: thumb.unwrap_or_default(),
                    }
                })
                .collect()
        };
        self.playlists_model.set_vec(items);
        if !asks.is_empty() {
            let l = self.loader();
            for j in asks {
                l.push(j);
            }
        }
    }

    pub fn playlist_id_at(&self, i: usize) -> String {
        self.st
            .borrow()
            .playlists
            .get(i)
            .map(|p| p.id.clone())
            .unwrap_or_default()
    }

    // ---- playing ----

    /// Plays the list of the view from index `start`.
    pub fn play_paths(self: &Rc<Self>, view: &str, paths: Vec<String>, start: usize) {
        if paths.is_empty() {
            return;
        }
        self.m.set_play_view(view);
        self.m.eng.set_queue(paths, Some(start), true);
        self.m.bump();
    }

    pub fn play_rows(self: &Rc<Self>, rows: &[RowData], start: usize) {
        let view = self.st.borrow().view.clone();
        self.play_paths(&view, rows.iter().map(|r| r.path.clone()).collect(), start);
    }

    /// Plays the list of a view from its first track, without opening it.
    pub fn play_from_start(self: &Rc<Self>, view: &str) {
        let (m, view, key, desc, probed) = {
            let st = self.st.borrow();
            (
                self.m.clone(),
                view.to_string(),
                st.sort_key.clone(),
                st.sort_desc,
                probed(),
            )
        };
        let sh = self.clone();
        let _ = sh;
        crate::crash::spawn("play view", move || {
            let mut rows = m.rows(&view, &probed);
            if view == VIEW_LIBRARY && !key.is_empty() {
                rows = model::sort(rows, &key, desc);
            }
            let paths: Vec<String> = rows.into_iter().map(|r| r.path).collect();
            post(move |sh| sh.play_paths(&view, paths, 0));
        });
    }

    /// Plays (or starts) row `i`.
    pub fn activate_row(self: &Rc<Self>, i: usize) {
        let (view, rows, row) = {
            let st = self.st.borrow();
            let Some(r) = st.rows.get(i) else { return };
            (st.view.clone(), st.rows.clone(), r.clone())
        };
        if view == VIEW_QUEUE {
            self.m.set_play_view(VIEW_QUEUE);
            self.m.eng.play_index(row.idx.max(0) as usize);
        } else {
            self.play_paths(&view, rows.iter().map(|r| r.path.clone()).collect(), i);
        }
    }

    /// Adds files to the queue (`next`: after the current track).
    pub fn enqueue(self: &Rc<Self>, paths: Vec<String>, next: bool) {
        if paths.is_empty() {
            return;
        }
        let was_empty = self.m.eng.queue_len() == 0;
        let n = paths.len();
        self.m.eng.insert(None, paths, next);
        if was_empty {
            self.m.eng.play_index(0);
        }
        self.toast(&format!("Added {n} to the queue"));
        self.m.bump();
    }

    /// Opens files, folders or playlists: they replace the queue.
    pub fn open_inputs(self: &Rc<Self>, inputs: Vec<String>, enqueue: bool) {
        let m = self.m.clone();
        crate::crash::spawn("open files", move || {
            let (paths, folder) = m.expand(&inputs);
            post(move |sh| {
                if paths.is_empty() {
                    sh.toast("Nothing playable there");
                    return;
                }
                if let (Some(f), 1) = (folder, inputs.len()) {
                    sh.m.folder_playlist(&f, &paths);
                    sh.reload_playlists();
                }
                if enqueue {
                    sh.enqueue(paths, false);
                } else {
                    sh.m.eng.set_queue(paths, Some(0), true);
                    sh.m.bump();
                }
            });
        });
    }

    // ---- the seek bar and the volume ----

    pub fn seek_to(&self, sec: f64) {
        let dur = self.m.eng.duration().as_secs_f64();
        let sec = if dur > 0.0 { sec.min(dur - 0.05) } else { sec }.max(0.0);
        self.st.borrow_mut().seek_hold = Some(Instant::now() + Duration::from_millis(700));
        self.m.eng.seek(Duration::from_secs_f64(sec));
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        a.set_pos_seconds(sec as f32);
        if let Some(l) = &self.st.borrow().lyrics {
            a.set_lyrics_current(
                l.current(Duration::from_secs_f64(sec))
                    .map(|i| i as i32)
                    .unwrap_or(-1),
            );
        }
        a.set_pos_text(util::clock(Duration::from_secs_f64(sec)).into());
        if dur > 0.0 {
            a.set_seek_value((sec / dur * 1000.0) as f32);
        }
        self.media_seeked(sec);
    }

    pub fn seek_by(&self, delta: f64) {
        let held = self
            .st
            .borrow()
            .seek_hold
            .is_some_and(|t| Instant::now() < t);
        let base = if held {
            self.ui()
                .map(|u| u.global::<App>().get_pos_seconds() as f64)
                .unwrap_or(0.0)
        } else {
            self.m.eng.position().as_secs_f64()
        };
        self.seek_to(base + delta);
    }

    pub fn set_volume(&self, v: f64) {
        let v = self.m.set_volume(v);
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        a.set_volume(v as f32);
        a.set_muted(false);
        a.set_volume_text(format!("{:.0}%", v * 100.0).into());
    }

    pub fn toggle_mute(&self) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        if a.get_muted() {
            a.set_muted(false);
            self.m.eng.set_volume(a.get_volume() as f64);
        } else {
            a.set_muted(true);
            self.m.eng.set_volume(0.0);
        }
    }

    pub fn cycle_repeat(&self) {
        let r = Repeat::parse(&self.m.set.get().repeat).next();
        self.m.eng.set_repeat(r);
        self.m.set.update(|s| s.repeat = r.as_str().into());
        if let Some(ui) = self.ui() {
            ui.global::<App>().set_repeat(r.as_str().into());
        }
    }

    pub fn toggle_shuffle(&self) {
        let on = !self.m.set.get().shuffle;
        self.m.eng.set_shuffle(on);
        self.m.set.update(|s| s.shuffle = on);
        if let Some(ui) = self.ui() {
            ui.global::<App>().set_shuffle(on);
        }
    }

    // ---- what is playing ----

    /// Copies the engine's current track into the window.
    pub fn sync_now(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        a.set_playing(self.m.eng.playing());
        a.set_loading_text(
            self.m
                .eng
                .loading()
                .map(|p| format!("Opening {}…", util::base_name(&p)))
                .unwrap_or_default()
                .into(),
        );
        let cur = self.m.eng.current();
        let Some(cur) = cur else {
            if self.st.borrow().now.is_some() {
                self.st.borrow_mut().now = None;
                self.st.borrow_mut().lyrics = None;
                self.st.borrow_mut().now_cover = None;
                a.set_has_now(false);
                a.set_now_title("Nothing playing".into());
                a.set_now_subtitle("".into());
                a.set_now_path("".into());
                a.set_now_idx(-1);
                a.set_has_cover(false);
                a.set_now_has_lyrics(false);
                a.set_now_fav(false);
                a.set_seek_enabled(false);
                a.set_seek_value(0.0);
                a.set_pos_text("0:00".into());
                a.set_dur_text("0:00".into());
                a.set_pos_seconds(0.0);
                a.set_duration_seconds(0.0);
                a.set_lyrics_current(-1);
                self.lyrics_model.set_vec(vec![]);
                ui.set_win_title("mozvox".into());
                self.set_tray_tip("mozvox");
                self.media_clear();
            }
            self.m.bump();
            return;
        };
        let lib = self.m.lib.get(&cur.path);
        let meta = &cur.meta;
        let get = |k: &str| meta.get(k).cloned().unwrap_or_default();
        let mut title = get("title");
        if title.is_empty() {
            title = lib.as_ref().map(|t| t.name()).unwrap_or_default();
        }
        if title.is_empty() {
            title = util::base_name(&cur.path);
        }
        let artist = get("artist");
        let mut album = get("album");
        if album.is_empty() {
            album = std::path::Path::new(&cur.path)
                .parent()
                .map(|p| util::base_name(&p.to_string_lossy()))
                .unwrap_or_default();
        }
        let idx = self.m.eng.index().map(|i| i as i32).unwrap_or(-1);
        let same_track = self
            .st
            .borrow()
            .now
            .as_ref()
            .is_some_and(|n| n.path == cur.path && n.idx == idx);
        let now = Now {
            path: cur.path.clone(),
            idx,
            title: title.clone(),
            artist: artist.clone(),
            album: album.clone(),
            duration: cur.duration,
            cover_raw: cur.cover.clone(),
            meta: meta.clone(),
        };
        let fav = self.m.is_fav(&cur.path);
        a.set_has_now(true);
        a.set_now_title(title.as_str().into());
        a.set_now_subtitle(model::subtitle(&artist, &album).into());
        a.set_now_path(cur.path.as_str().into());
        a.set_now_idx(idx);
        a.set_now_fav(fav);
        a.set_seek_enabled(!cur.duration.is_zero());
        a.set_dur_text(if cur.duration.is_zero() {
            "–".into()
        } else {
            util::clock(cur.duration).into()
        });
        a.set_duration_seconds(cur.duration.as_secs_f32());
        if !same_track {
            a.set_pos_text("0:00".into());
            a.set_seek_value(0.0);
            a.set_pos_seconds(0.0);
        }
        // The lyrics: the file's tags, then a lyrics file.
        if !same_track {
            let lyr = self.m.lyrics_for(&cur);
            a.set_now_has_lyrics(lyr.is_some());
            a.set_lyrics_synced(lyr.as_ref().is_some_and(|l| l.synced));
            a.set_lyrics_has_words(lyr.as_ref().is_some_and(|l| l.has_words()));
            self.lyrics_model
                .set_vec(lyr.as_ref().map(lyric_lines).unwrap_or_default());
            a.set_lyrics_current(-1);
            self.st.borrow_mut().lyrics = lyr;
        }
        self.st.borrow_mut().now = Some(now.clone());
        ui.set_win_title(format!("{title} - {album} | mozvox").into());
        self.set_tray_tip(&format!("{title} - {artist}"));
        if !same_track {
            self.load_now_cover(&now);
            self.notify_track(&now);
            let m = self.m.clone();
            crate::crash::spawn("save state", move || m.save_state());
        }
        self.update_media(&now);
        self.m.bump();
    }

    /// Decodes the playing track's picture in the background.
    fn load_now_cover(self: &Rc<Self>, now: &Now) {
        let (path, raw) = (now.path.clone(), now.cover_raw.clone());
        {
            let mut st = self.st.borrow_mut();
            st.now_cover = None;
        }
        if let Some(ui) = self.ui() {
            ui.global::<App>().set_has_cover(false);
        }
        crate::crash::spawn("now cover", move || {
            let bytes = raw
                .map(|r| (*r).clone())
                .filter(|r| !r.is_empty())
                .or_else(|| covers::folder_art(&path));
            let pixels = bytes.as_ref().and_then(|b| covers::scaled(b, 1024));
            post(move |sh| sh.now_cover_loaded(path, bytes, pixels));
        });
    }

    fn now_cover_loaded(
        self: &Rc<Self>,
        path: String,
        bytes: Option<Vec<u8>>,
        pixels: Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>>,
    ) {
        let mut st = self.st.borrow_mut();
        let Some(now) = st.now.as_mut().filter(|n| n.path == path) else {
            return;
        };
        now.cover_raw = bytes.map(Arc::new);
        let raw = now.cover_raw.clone();
        let img = pixels.map(Image::from_rgba8);
        st.now_cover = img.clone();
        drop(st);
        if let Some(ui) = self.ui() {
            let a = ui.global::<App>();
            a.set_has_cover(img.is_some());
            if let Some(i) = img {
                a.set_now_cover(i);
            }
        }
        // The desktop's widgets read the picture from a file.
        let now = self.st.borrow().now.clone();
        if let (Some(raw), Some(now)) = (raw, now) {
            let _ = std::fs::write(platform::cover_file(), &*raw);
            self.update_media(&now);
        }
    }

    pub fn toggle_now_fav(self: &Rc<Self>) {
        let Some(path) = self.st.borrow().now.as_ref().map(|n| n.path.clone()) else {
            return;
        };
        self.toggle_fav(&[path]);
    }

    pub fn toggle_fav(self: &Rc<Self>, paths: &[String]) {
        if let Err(e) = self.m.toggle_fav(paths) {
            self.toast(&e);
        }
        if let (Some(ui), Some(now)) = (self.ui(), self.st.borrow().now.clone()) {
            ui.global::<App>().set_now_fav(self.m.is_fav(&now.path));
        }
    }

    /// Goes to the list the playing track plays from.
    pub fn show_playing(self: &Rc<Self>) {
        if self.st.borrow().now.is_none() {
            return;
        }
        let mut view = self.m.play_view();
        if view.is_empty()
            || view
                .strip_prefix(PL_PREFIX)
                .is_some_and(|id| !self.st.borrow().playlists.iter().any(|p| p.id == id))
        {
            view = VIEW_QUEUE.into();
        }
        if let Some(ui) = self.ui() {
            ui.global::<App>().set_lyrics_open(false);
        }
        self.set_view(&view);
        self.reveal_soon();
    }

    /// Selects the playing track in the list once the list has it, trying
    /// again while it is not there (a long list takes a while to build).
    pub fn reveal_soon(self: &Rc<Self>) {
        const DELAYS: [u64; 6] = [150, 300, 600, 1200, 2400, 4000];
        fn step(sh: Rc<Shell>, i: usize) {
            if i >= DELAYS.len() {
                return;
            }
            slint::Timer::single_shot(Duration::from_millis(DELAYS[i]), move || {
                if !sh.reveal_playing() {
                    step(sh, i + 1);
                }
            });
        }
        step(self.clone(), 0);
    }

    /// Selects the playing track in the shown list; false when it is not there.
    pub fn reveal_playing(self: &Rc<Self>) -> bool {
        let (found, view) = {
            let st = self.st.borrow();
            let Some(n) = &st.now else { return false };
            let view = st.view.clone();
            let found = st.rows.iter().position(|r| {
                r.path == n.path && (r.idx < 0 || r.idx == n.idx || view != VIEW_QUEUE)
            });
            (found, view)
        };
        let _ = view;
        match found {
            Some(i) => {
                let key = self.st.borrow().rows[i].key.clone();
                self.set_selection(HashSet::from([key]), Some(i));
                self.scroll_to_row(i);
                true
            }
            None => false,
        }
    }

    // ---- the ticker ----

    /// Moves the progress bar and notices what changed behind the window's back.
    pub fn tick(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        let (playing, loaded) = (self.m.eng.playing(), self.m.eng.loaded());
        a.set_playing(playing);
        let dur = self.m.eng.duration().as_secs_f64();
        let held = self
            .st
            .borrow()
            .seek_hold
            .is_some_and(|t| Instant::now() < t);
        if !held && loaded {
            let pos = self.m.eng.position().as_secs_f64();
            a.set_pos_seconds(pos as f32);
            let text = util::clock(Duration::from_secs_f64(pos));
            if text != self.st.borrow().last_pos_text {
                a.set_pos_text(text.as_str().into());
                self.st.borrow_mut().last_pos_text = text;
            }
            if dur > 0.0 {
                a.set_seek_value((pos / dur).min(1.0) as f32 * 1000.0);
            }
            if let Some(l) = &self.st.borrow().lyrics {
                let cur = l
                    .current(Duration::from_secs_f64(pos))
                    .map(|i| i as i32)
                    .unwrap_or(-1);
                if cur != a.get_lyrics_current() {
                    a.set_lyrics_current(cur);
                }
            }
        }
        let n = {
            let mut st = self.st.borrow_mut();
            st.tick += 1;
            st.tick
        };
        // Every few seconds: the place to come back to, and the media widgets' position.
        if n % 25 == 0 {
            let m = self.m.clone();
            crate::crash::spawn("save state", move || m.save_state());
            self.save_window_geometry(&ui);
        }
        if n % 5 == 0 {
            let state = if loaded { Some(playing) } else { None };
            if state != self.st.borrow().last_playing {
                self.st.borrow_mut().last_playing = state;
                if let Some(mc) = self.media.borrow_mut().as_mut() {
                    mc.set_playback(state, self.m.eng.position());
                }
            }
        }
        // The library, favorites, queue or lists changed: show it.
        let rev = self.m.rev.load(std::sync::atomic::Ordering::Relaxed);
        let changed = {
            let mut st = self.st.borrow_mut();
            let c = st.last_rev != rev;
            st.last_rev = rev;
            c
        };
        if changed {
            self.on_data_changed();
        }
    }

    /// The sidebar's counts, short ("1.2k") with the whole number for the tooltip.
    pub fn show_counts(&self, a: &App) {
        let (lib, queue) = (self.m.lib.count_in_folders(), self.m.eng.queue_len());
        a.set_library_count(util::short_count(lib).into());
        a.set_library_count_tip(format!("{} songs in the library", util::grouped(lib)).into());
        a.set_queue_count(util::short_count(queue).into());
        a.set_queue_count_tip(format!("{} songs in the queue", util::grouped(queue)).into());
    }

    /// Something the lists show has changed.
    pub fn on_data_changed(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        self.show_counts(&a);
        let view = self.st.borrow().view.clone();
        match view.as_str() {
            VIEW_HOME => self.refresh_home_ui(),
            VIEW_STATS => self.refresh_stats(),
            _ => self.refresh_list(),
        }
        if let Some(now) = self.st.borrow().now.clone() {
            a.set_now_fav(self.m.is_fav(&now.path));
        }
    }

    // ---- window geometry ----

    pub fn save_window_geometry(&self, ui: &MainWindow) {
        let w = ui.window();
        let size = w.size().to_logical(w.scale_factor());
        let pos = w.position();
        let g = super::dialogs::WindowGeometry {
            width: size.width as f64,
            height: size.height as f64,
            x: pos.x,
            y: pos.y,
            maximized: w.is_maximized(),
        };
        util::write_json(&self.m.data_dir().join("window.json"), &g);
    }
}

fn column_label_len(col: &str) -> usize {
    model::column_label(col).chars().count() + 2
}

/// The first letter of a playlist's name, upper case.
pub fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".into())
}

/// The font to draw the initial of `name` with: the bundled Vazirmatn for Persian and Arabic
/// letters, whose place on the line differs from font to font; "" for the rest.
pub fn initial_font(name: &str) -> &'static str {
    let arabic = name.trim().chars().next().is_some_and(|c| {
        matches!(c as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
    });
    if arabic { "Vazirmatn" } else { "" }
}

/// The lyrics as the window's lines.
pub fn lyric_lines(l: &Lyrics) -> Vec<LyricLine> {
    l.lines
        .iter()
        .map(|ln| LyricLine {
            text: ln.text.as_str().into(),
            at: ln.at.map(|d| d.as_secs_f32()).unwrap_or(-1.0),
            words: ModelRc::new(VecModel::from(
                ln.words
                    .iter()
                    .map(|w| LyricWord {
                        text: w.text.as_str().into(),
                        at: w.at.as_secs_f32(),
                    })
                    .collect::<Vec<_>>(),
            )),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials() {
        assert_eq!(initial("  mix"), "M");
        assert_eq!(initial("élan"), "É");
        assert_eq!(initial(""), "?");
        assert_eq!(initial_font("پروژه"), "Vazirmatn");
        assert_eq!(initial_font("Mix"), "");
        assert_eq!(initial_font(""), "");
    }
}

/// A playlist's name cut to what a menu can hold: a long one would make the menu wider than
/// the room beside the menu it opens from, and it would be put over it.
fn menu_name(name: &str) -> String {
    const MAX: usize = 28;
    if name.chars().count() <= MAX {
        return name.to_string();
    }
    let cut: String = name.chars().take(MAX - 1).collect();
    format!("{}…", cut.trim_end())
}
