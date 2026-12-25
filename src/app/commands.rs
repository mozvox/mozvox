//! Working from the keyboard: the picker (a search box over a list, moved
//! with the arrows) that serves as the playlist switcher (Ctrl+P) and the
//! command palette (Ctrl+Shift+P), Ctrl+Tab between playlists, select all,
//! undo, the help, and Escape.

use std::collections::HashSet;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::model::{
    PL_PREFIX, PRESET_PREFIX, VIEW_FAVORITES, VIEW_HOME, VIEW_LIBRARY, VIEW_QUEUE, VIEW_STATS,
};
use super::shell::Shell;
use crate::search;
use crate::ui::*;

/// Where `meta` keeps the commands used lately.
const COMMANDS_KEY: &str = "picker_recent_commands";

/// The icon of a command or a page, by what it does.
fn icon_for(ic: &Ic, id: &str) -> slint::SharedString {
    match id {
        "now-like" | "sel-like" | "go-favorites" | "favorites" => ic.get_heart(),
        "now-show" | "toggle-lyrics-follow" => ic.get_follow(),
        "now-details" | "sel-details" | "select-all" | "switch" => ic.get_list(),
        "now-copy-path" | "sel-copy-path" | "now-cover-copy" => ic.get_copy(),
        "now-cover-open" => ic.get_expand(),
        "now-cover-save" => ic.get_download(),
        "sel-play" | "pl-play" | "play-all" | "toggle-play" => ic.get_play(),
        "sel-play-next" | "next" => ic.get_next(),
        "sel-enqueue" | "pl-enqueue" | "queue-all" | "go-queue" | "queue" => ic.get_queue(),
        "sel-new-playlist" | "save-queue" | "new-playlist" => ic.get_plus(),
        "sel-remove" | "pl-delete" => ic.get_trash(),
        "sel-convert" | "pl-export" | "pl-convert" => ic.get_export(),
        "pl-rename" => ic.get_edit(),
        "pl-rules" | "open-settings" => ic.get_settings(),
        "clear-queue" | "quit" => ic.get_close(),
        "refresh-home" | "rescan" => ic.get_refresh(),
        "previous" => ic.get_prev(),
        "toggle-shuffle" => ic.get_shuffle(),
        "cycle-repeat" => ic.get_repeat(),
        "toggle-mute" => ic.get_mute(),
        "volume-up" | "volume-down" => ic.get_volume(),
        "toggle-lyrics" => ic.get_lyrics(),
        "go-home" | "home" => ic.get_home(),
        "go-library" | "library" => ic.get_music(),
        "go-stats" => ic.get_chart(),
        "next-playlist" => ic.get_chevron_r(),
        "previous-playlist" => ic.get_chevron_l(),
        "add-folder" => ic.get_folder(),
        "search" => ic.get_search(),
        "undo" => ic.get_undo(),
        "redo" => ic.get_redo(),
        "open-sound" => ic.get_sound(),
        "open-help" => ic.get_help(),
        "open-about" => ic.get_info(),
        _ => ic.get_music(),
    }
}

/// One line of the picker.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// What picking it does: a view to go to, or a command.
    pub id: String,
    pub title: String,
    /// The shortcut, or what the line has more.
    pub hint: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Views,
    Commands,
}

pub struct Picker {
    pub mode: Mode,
    pub all: Vec<Entry>,
    /// Indexes into `all`: what matches the text typed.
    pub shown: Vec<usize>,
    pub selected: usize,
}

/// The entries that match `query`, best first, as an editor's palette orders them: a title that
/// starts with the text, then one where every word of it starts a word of the title, then one that
/// holds the words anywhere, last those that need a typo. Among equals the ones used lately come
/// first (`recent` lists ids, latest first), then the shorter, then the order given. The text
/// is folded as the library search folds it, so accents and scripts match alike.
pub fn matching(all: &[Entry], query: &str, recent: &[String]) -> Vec<usize> {
    let q = search::Query::new(query);
    let used = |e: &Entry| recent.iter().position(|r| *r == e.id).unwrap_or(usize::MAX);
    let mut hits: Vec<(u8, usize, usize, usize)> = Vec::new();
    if q.is_empty() {
        for (i, e) in all.iter().enumerate() {
            hits.push((0, used(e), 0, i));
        }
    } else {
        let words = search::words(&search::fold(query));
        let joined = words.join(" ");
        for (i, e) in all.iter().enumerate() {
            let folded = search::fold(&e.title);
            let title_words = search::words(&folded);
            let tier = if folded.starts_with(&joined) || title_words.join(" ").starts_with(&joined)
            {
                0
            } else if words
                .iter()
                .all(|w| title_words.iter().any(|t| t.starts_with(w.as_str())))
            {
                1
            } else {
                match q.matches(&search::Index::new(&e.title)) {
                    (false, _) => continue,
                    (true, true) => 2,
                    (true, false) => 3,
                }
            };
            hits.push((tier, used(e), e.title.chars().count(), i));
        }
    }
    hits.sort();
    hits.into_iter().map(|h| h.3).collect()
}

fn entry(id: &str, title: impl Into<String>, hint: &str) -> Entry {
    Entry {
        id: id.into(),
        title: title.into(),
        hint: hint.into(),
    }
}

/// The view after (`dir` 1) or before (-1) the current one among the
/// playlists, going round; None without playlists.
pub fn neighbour(ids: &[String], current: Option<&str>, dir: i32) -> Option<String> {
    if ids.is_empty() {
        return None;
    }
    let n = ids.len() as i32;
    let i = match current.and_then(|c| ids.iter().position(|p| p == c)) {
        Some(i) => (i as i32 + dir).rem_euclid(n),
        None if dir >= 0 => 0,
        None => n - 1,
    };
    Some(ids[i as usize].clone())
}

impl Shell {
    // ---- the picker ----

    fn open_picker(self: &Rc<Self>, mode: Mode, title: &str, all: Vec<Entry>) {
        let Some(ui) = self.ui() else { return };
        // The text last typed there comes back, selected, with its results.
        let query = self.saved_query(mode);
        let recent = self.st.borrow().recent_ids(mode);
        let shown = matching(&all, &query, &recent);
        self.st.borrow_mut().picker = Some(Picker {
            mode,
            all,
            shown,
            selected: 0,
        });
        let d = ui.global::<PickerDlg>();
        d.set_title(title.into());
        d.set_query(query.into());
        self.show_picker();
        d.set_open(true);
    }

    /// Puts the picker's lines and choice in the dialog.
    fn show_picker(&self) {
        let Some(ui) = self.ui() else { return };
        let st = self.st.borrow();
        let Some(p) = &st.picker else { return };
        let ic = ui.global::<Ic>();
        // A playlist is drawn as the sidebar draws it: its picture, or its first letter.
        let playlists: Vec<PlaylistItem> = self.playlists_model.iter().collect();
        let items: Vec<PickItem> = p
            .shown
            .iter()
            .map(|&i| {
                let e = &p.all[i];
                let pl =
                    e.id.strip_prefix(PL_PREFIX)
                        .and_then(|id| playlists.iter().find(|x| x.id == id));
                PickItem {
                    title: e.title.clone().into(),
                    hint: e.hint.clone().into(),
                    icon: icon_for(&ic, &e.id),
                    playlist: pl.is_some(),
                    has_thumb: pl.is_some_and(|x| x.has_thumb),
                    thumb: pl.map(|x| x.thumb.clone()).unwrap_or_default(),
                    initial: pl.map(|x| x.initial.clone()).unwrap_or_default(),
                    initial_font: pl.map(|x| x.initial_font.clone()).unwrap_or_default(),
                }
            })
            .collect();
        let d = ui.global::<PickerDlg>();
        d.set_items(ModelRc::new(VecModel::from(items)));
        d.set_selected(p.selected as i32);
    }

    pub fn picker_query(self: &Rc<Self>, text: &str) {
        let mode = self
            .st
            .borrow()
            .picker
            .as_ref()
            .map_or(Mode::Views, |p| p.mode);
        self.save_query(mode, text);
        let mut st = self.st.borrow_mut();
        let recent = st.recent_ids(mode);
        if let Some(p) = st.picker.as_mut() {
            p.shown = matching(&p.all, text, &recent);
            p.selected = 0;
        }
        drop(st);
        self.show_picker();
    }

    pub fn picker_move(self: &Rc<Self>, delta: i32) {
        if let Some(p) = self.st.borrow_mut().picker.as_mut() {
            if !p.shown.is_empty() {
                let last = p.shown.len() as i32 - 1;
                p.selected = (p.selected as i32 + delta).clamp(0, last) as usize;
            }
        }
        self.show_picker();
    }

    /// Takes line `i` of the shown ones (None: the chosen one) and closes the picker.
    pub fn picker_pick(self: &Rc<Self>, i: Option<usize>) {
        let picked = {
            let mut st = self.st.borrow_mut();
            let Some(p) = st.picker.take() else { return };
            let i = i.unwrap_or(p.selected);
            p.shown.get(i).map(|&k| (p.mode, p.all[k].id.clone()))
        };
        if let Some(ui) = self.ui() {
            ui.global::<PickerDlg>().set_open(false);
        }
        match picked {
            Some((Mode::Views, view)) => self.pick_view(&view),
            Some((Mode::Commands, id)) => {
                self.note_command(&id);
                self.run_command(&id)
            }
            None => {}
        }
    }

    // ---- what the pickers remember ----

    fn remembers(&self) -> bool {
        self.m.set.get().ui.remember_searches
    }

    fn query_key(mode: Mode) -> &'static str {
        match mode {
            Mode::Views => "picker_query_views",
            Mode::Commands => "picker_query_commands",
        }
    }

    /// The text last typed in the picker of `mode`.
    fn saved_query(&self, mode: Mode) -> String {
        if !self.remembers() {
            return String::new();
        }
        self.m.db.meta(Self::query_key(mode)).unwrap_or_default()
    }

    fn save_query(&self, mode: Mode, text: &str) {
        if self.remembers() {
            let _ = self.m.db.set_meta(Self::query_key(mode), text);
        }
    }

    /// The commands run lately, from the database.
    pub fn saved_commands(db: &crate::db::Db) -> Vec<String> {
        db.meta(COMMANDS_KEY)
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default()
    }

    /// A command was run: it comes first among equals from now on.
    fn note_command(&self, id: &str) {
        let list = {
            let mut st = self.st.borrow_mut();
            st.recent_commands.retain(|c| c != id);
            st.recent_commands.insert(0, id.to_string());
            st.recent_commands.truncate(30);
            st.recent_commands.clone()
        };
        if self.remembers() {
            if let Ok(j) = serde_json::to_string(&list) {
                let _ = self.m.db.set_meta(COMMANDS_KEY, &j);
            }
        }
    }

    /// Forgets what the pickers kept: the text typed in them and the commands used lately.
    pub fn forget_picker_history(&self) {
        for mode in [Mode::Views, Mode::Commands] {
            self.m.db.delete_meta(Self::query_key(mode));
        }
        self.m.db.delete_meta(COMMANDS_KEY);
        let mut st = self.st.borrow_mut();
        st.recent_commands.clear();
        st.recent.clear();
    }

    /// Asks before forgetting.
    pub fn ask_clear_searches(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        self.st.borrow_mut().confirm = Some(super::shell::Confirm::ClearSearches);
        let c = ui.global::<ConfirmDlg>();
        c.set_title("Clear the search history?".into());
        c.set_message(
            "mozvox forgets what you typed in Go to a playlist (Ctrl+P) and the command palette (Ctrl+Shift+P), and which commands you used lately. Your music and playlists are not touched."
                .into(),
        );
        c.set_ok_text("Clear".into());
        c.set_open(true);
    }

    pub fn clear_searches(self: &Rc<Self>) {
        self.forget_picker_history();
        self.toast("Search history cleared");
    }

    pub fn close_picker(self: &Rc<Self>) {
        self.st.borrow_mut().picker = None;
        if let Some(ui) = self.ui() {
            ui.global::<PickerDlg>().set_open(false);
        }
    }

    // ---- the switcher ----

    /// Ctrl+P: the pages and playlists, the ones last visited first.
    pub fn open_switcher(self: &Rc<Self>) {
        let (mut all, current, recent) = {
            let st = self.st.borrow();
            let mut all = vec![
                entry(VIEW_HOME, "Home", "Ctrl+1"),
                entry(VIEW_LIBRARY, "Library", "Ctrl+2"),
                entry(VIEW_QUEUE, "Queue", "Ctrl+3"),
                entry(VIEW_FAVORITES, "Favorites", "Ctrl+4"),
            ];
            for pl in &st.playlists {
                let hint = if pl.smart.is_some() {
                    "smart playlist".to_string()
                } else {
                    crate::util::plural(
                        pl.tracks.len(),
                        "1 song",
                        &format!("{} songs", pl.tracks.len()),
                    )
                };
                all.push(entry(
                    &format!("{PL_PREFIX}{}", pl.id),
                    pl.name.clone(),
                    &hint,
                ));
            }
            (all, st.view.clone(), st.recent.clone())
        };
        // The one being shown is not a place to go to.
        all.retain(|e| e.id != current);
        let rank = |id: &str| recent.iter().position(|v| v == id).unwrap_or(usize::MAX);
        all.sort_by_key(|e| rank(&e.id)); // stable: the rest keep their order
        self.open_picker(Mode::Views, "Go to a playlist or page…", all);
    }

    /// Ctrl+Tab: the next (or previous) playlist of the sidebar.
    pub fn cycle_playlist(self: &Rc<Self>, dir: i32) {
        let (ids, current) = {
            let st = self.st.borrow();
            let ids: Vec<String> = st
                .playlists
                .iter()
                .map(|p| format!("{PL_PREFIX}{}", p.id))
                .collect();
            (ids, st.view.clone())
        };
        match neighbour(&ids, Some(&current), dir) {
            Some(v) => self.pick_view(&v),
            None => self.toast("No playlists yet"),
        }
    }

    // ---- the command palette ----

    /// What can be done now: everywhere, with the playing song, with the
    /// selected songs and on the page shown.
    fn commands(&self) -> Vec<Entry> {
        let st = self.st.borrow();
        let mut c: Vec<Entry> = Vec::new();
        let view = st.view.as_str();
        let selected = st
            .rows
            .iter()
            .filter(|r| st.selected.contains(&r.key))
            .count();
        let on_playlist = view.starts_with(PL_PREFIX);
        let smart = view
            .strip_prefix(PL_PREFIX)
            .is_some_and(|id| st.playlists.iter().any(|p| p.id == id && p.smart.is_some()));
        let removable = view == VIEW_QUEUE || (on_playlist && !smart);
        let can_convert = self
            .ui()
            .is_some_and(|ui| ui.global::<App>().get_can_convert());

        if let Some(now) = &st.now {
            let name = if now.title.is_empty() {
                crate::util::base_name(&now.path)
            } else {
                now.title.clone()
            };
            let liked = self.m.is_fav(&now.path);
            c.push(entry(
                "now-like",
                format!(
                    "Playing: {} “{name}”",
                    if liked { "Unlike" } else { "Like" }
                ),
                "Ctrl+D",
            ));
            c.push(entry("now-show", "Playing: Show in its list", ""));
            c.push(entry("now-details", "Playing: Details", ""));
            c.push(entry("now-copy-path", "Playing: Copy the file's path", ""));
            if now.cover_raw.is_some() {
                c.push(entry(
                    "now-cover-open",
                    "Playing: Open the cover picture",
                    "",
                ));
                c.push(entry(
                    "now-cover-copy",
                    "Playing: Copy the cover picture",
                    "",
                ));
                c.push(entry(
                    "now-cover-save",
                    "Playing: Save the cover picture…",
                    "",
                ));
            }
        }
        if selected > 0 {
            let what = if selected == 1 {
                "the selected song".to_string()
            } else {
                format!("{selected} selected songs")
            };
            c.push(entry("sel-play", "Selection: Play", "Enter"));
            c.push(entry("sel-play-next", "Selection: Play next", ""));
            c.push(entry("sel-enqueue", "Selection: Add to the queue", ""));
            c.push(entry(
                "sel-like",
                format!("Selection: Like / unlike {what}"),
                "Ctrl+Shift+D",
            ));
            c.push(entry(
                "sel-new-playlist",
                "Selection: Make a playlist of it",
                "",
            ));
            if removable {
                c.push(entry(
                    "sel-remove",
                    format!("Selection: Remove {what}"),
                    "Delete",
                ));
            }
            if selected == 1 {
                c.push(entry("sel-details", "Selection: Details", ""));
                c.push(entry(
                    "sel-copy-path",
                    "Selection: Copy the file's path",
                    "",
                ));
            }
            if can_convert {
                c.push(entry("sel-convert", "Selection: Convert to MP3…", ""));
            }
        }
        if on_playlist {
            c.push(entry("pl-play", "Playlist: Play", ""));
            c.push(entry("pl-enqueue", "Playlist: Add to the queue", ""));
            c.push(entry("pl-rename", "Playlist: Rename…", ""));
            c.push(entry("pl-export", "Playlist: Export as M3U…", ""));
            if can_convert {
                c.push(entry("pl-convert", "Playlist: Convert to MP3…", ""));
            }
            if smart {
                c.push(entry("pl-rules", "Playlist: Edit the rules…", ""));
            }
            c.push(entry("pl-delete", "Playlist: Delete…", ""));
        }
        if view == VIEW_LIBRARY {
            c.push(entry("play-all", "Library: Play all", ""));
            c.push(entry("queue-all", "Library: Add all to the queue", ""));
        } else if view == VIEW_FAVORITES || view.starts_with(PRESET_PREFIX) {
            c.push(entry("play-all", "This list: Play all", ""));
            c.push(entry("queue-all", "This list: Add all to the queue", ""));
        }
        if view == VIEW_QUEUE {
            c.push(entry("save-queue", "Queue: Save as a playlist…", ""));
            c.push(entry("clear-queue", "Queue: Clear", ""));
        }
        if view == VIEW_HOME || view == VIEW_STATS {
            c.push(entry("refresh-home", "Home: Refresh the lists", ""));
        }

        let playing = self.m.eng.current().is_some();
        c.push(entry(
            "toggle-play",
            if playing {
                "Pause / play"
            } else {
                "Play / pause"
            },
            "Space",
        ));
        c.push(entry("previous", "Previous track", "Ctrl+←"));
        c.push(entry("next", "Next track", "Ctrl+→"));
        c.push(entry("toggle-shuffle", "Shuffle on / off", ""));
        c.push(entry("cycle-repeat", "Repeat: off, all, one", ""));
        c.push(entry("toggle-mute", "Mute / unmute", ""));
        c.push(entry("volume-up", "Volume up", "Ctrl+↑"));
        c.push(entry("volume-down", "Volume down", "Ctrl+↓"));
        c.push(entry("toggle-lyrics", "Lyrics: Show / hide", "Ctrl+L"));
        c.push(entry(
            "toggle-lyrics-follow",
            "Lyrics: Scroll with the song on / off",
            "Ctrl+Shift+L",
        ));
        c.push(entry("go-home", "Go to Home", "Ctrl+1"));
        c.push(entry("go-library", "Go to Library", "Ctrl+2"));
        c.push(entry("go-queue", "Go to Queue", "Ctrl+3"));
        c.push(entry("go-favorites", "Go to Favorites", "Ctrl+4"));
        c.push(entry("go-stats", "Go to Statistics", ""));
        c.push(entry("switch", "Go to a playlist…", "Ctrl+P"));
        c.push(entry(
            "next-playlist",
            "Go to the next playlist",
            "Ctrl+Tab",
        ));
        c.push(entry(
            "previous-playlist",
            "Go to the previous playlist",
            "Ctrl+Shift+Tab",
        ));
        c.push(entry("new-playlist", "New playlist…", ""));
        c.push(entry("add-folder", "Library: Add a folder…", ""));
        c.push(entry("rescan", "Library: Rescan", ""));
        c.push(entry("search", "Search the list", "Ctrl+F"));
        c.push(entry(
            "select-all",
            "Select all songs of the list",
            "Ctrl+A",
        ));
        c.push(entry("undo", "Undo", "Ctrl+Z"));
        c.push(entry("redo", "Redo", "Ctrl+Shift+Z"));
        c.push(entry("open-sound", "Sound effects…", ""));
        c.push(entry("open-settings", "Settings…", "Ctrl+,"));
        c.push(entry("open-help", "Help and shortcuts", "F1"));
        c.push(entry("open-about", "About mozvox", ""));
        c.push(entry("quit", "Quit", "Ctrl+Q"));
        c
    }

    /// Ctrl+Shift+P.
    pub fn open_palette(self: &Rc<Self>) {
        let all = self.commands();
        self.open_picker(Mode::Commands, "Type a command…", all);
    }

    pub fn run_command(self: &Rc<Self>, id: &str) {
        let Some(ui) = self.ui() else { return };
        let l = ui.global::<Logic>();
        let first_selected = {
            let st = self.st.borrow();
            st.rows.iter().position(|r| st.selected.contains(&r.key))
        };
        // An action of the selected rows, as the context menu would do it.
        let on_rows = |action: &str| {
            if let Some(i) = first_selected {
                l.invoke_row_menu(i as i32, action.into(), -1);
            }
        };
        let view = self.st.borrow().view.clone();
        let playlist = view.strip_prefix(PL_PREFIX).map(String::from);
        match id {
            "now-like" => l.invoke_toggle_now_fav(),
            "now-show" => l.invoke_show_playing(),
            "now-details" => l.invoke_now_details(),
            "now-copy-path" => l.invoke_copy_now_path(),
            "now-cover-open" => l.invoke_open_cover(),
            "now-cover-copy" => l.invoke_dlg_action("cover-copy".into()),
            "now-cover-save" => l.invoke_dlg_action("cover-save".into()),
            "sel-play" => on_rows("play"),
            "sel-play-next" => on_rows("play-next"),
            "sel-enqueue" => on_rows("enqueue"),
            "sel-like" => self.like_selected(),
            "sel-new-playlist" => on_rows("new-playlist"),
            "sel-remove" => l.invoke_remove_selected(),
            "sel-details" => on_rows("details"),
            "sel-copy-path" => on_rows("copy-path"),
            "sel-convert" => on_rows("convert"),
            "pl-play" => self.play_from_start(&view),
            "pl-enqueue" | "pl-rename" | "pl-export" | "pl-convert" | "pl-rules" | "pl-delete" => {
                if let Some(pid) = playlist {
                    let i = self.st.borrow().playlists.iter().position(|p| p.id == pid);
                    if let Some(i) = i {
                        let action = match id {
                            "pl-enqueue" => "enqueue",
                            "pl-rename" => "rename",
                            "pl-export" => "export",
                            "pl-convert" => "convert",
                            "pl-rules" => "edit-rules",
                            _ => "delete",
                        };
                        l.invoke_playlist_menu(i as i32, action.into());
                    }
                }
            }
            "play-all" => l.invoke_play_all(),
            "queue-all" => l.invoke_queue_all(),
            "save-queue" => l.invoke_save_queue(),
            "clear-queue" => l.invoke_clear_queue(),
            "refresh-home" => l.invoke_refresh_home(),
            "toggle-play" => l.invoke_toggle_play(),
            "previous" => l.invoke_previous(),
            "next" => l.invoke_next(),
            "toggle-shuffle" => l.invoke_toggle_shuffle(),
            "cycle-repeat" => l.invoke_cycle_repeat(),
            "toggle-mute" => l.invoke_toggle_mute(),
            "volume-up" => l.invoke_volume_wheel(1.0),
            "volume-down" => l.invoke_volume_wheel(-1.0),
            "toggle-lyrics" => l.invoke_toggle_lyrics(),
            "toggle-lyrics-follow" => self.toggle_lyrics_follow(),
            "go-home" => self.pick_view(VIEW_HOME),
            "go-library" => self.pick_view(VIEW_LIBRARY),
            "go-queue" => self.pick_view(VIEW_QUEUE),
            "go-favorites" => self.pick_view(VIEW_FAVORITES),
            "go-stats" => l.invoke_open_stats(),
            "switch" => self.open_switcher(),
            "next-playlist" => self.cycle_playlist(1),
            "previous-playlist" => self.cycle_playlist(-1),
            "new-playlist" => l.invoke_new_playlist(),
            "add-folder" => l.invoke_add_folder(),
            "rescan" => l.invoke_rescan(),
            "search" => {
                let a = ui.global::<App>();
                a.set_search_focus_tick(a.get_search_focus_tick() + 1);
            }
            "select-all" => self.select_all(),
            "undo" => self.undo(),
            "redo" => self.redo(),
            "open-sound" => l.invoke_open_sound(),
            "open-settings" => l.invoke_open_settings(),
            "open-help" => self.open_help(),
            "open-about" => l.invoke_open_about(),
            "quit" => l.invoke_quit(),
            _ => {}
        }
    }

    // ---- the list ----

    /// Ctrl+A: every song of the list.
    pub fn select_all(self: &Rc<Self>) {
        let all: HashSet<String> = self
            .st
            .borrow()
            .rows
            .iter()
            .map(|r| r.key.clone())
            .collect();
        if all.is_empty() {
            return;
        }
        let last = self.st.borrow().rows.len() - 1;
        self.set_selection_public(all, Some(last));
    }

    /// Likes (or unlikes) the selected songs.
    pub fn like_selected(self: &Rc<Self>) {
        let paths: Vec<String> = {
            let st = self.st.borrow();
            st.rows
                .iter()
                .filter(|r| st.selected.contains(&r.key) && !r.path.is_empty())
                .map(|r| r.path.clone())
                .collect()
        };
        if paths.is_empty() {
            self.toast("Select songs first");
            return;
        }
        self.toggle_fav(&paths);
    }

    /// Up or down in the search box: the keyboard goes to the songs, which select the first
    /// (or the next) one.
    pub fn search_arrow(self: &Rc<Self>, dir: i32) {
        self.focus_keys();
        self.select_move(dir, false);
    }

    /// The paths of the selected songs, in list order.
    fn selected_paths(&self) -> Vec<String> {
        let st = self.st.borrow();
        st.rows
            .iter()
            .filter(|r| st.selected.contains(&r.key) && !r.path.is_empty())
            .map(|r| r.path.clone())
            .collect()
    }

    /// Ctrl+C / Ctrl+X: the selected songs go on the clipboard as files (so a file manager can
    /// take them too); cutting also takes them out of a playlist or the queue.
    pub fn copy_rows(self: &Rc<Self>, cut: bool) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        // Where there is no system clipboard to put files on, the app keeps them itself.
        let system = super::platform::copy_files(&paths);
        self.st.borrow_mut().clip = if system { vec![] } else { paths.clone() };
        let n = paths.len();
        let what = crate::util::plural(n, "a song", &format!("{n} songs"));
        let (view, removable) = {
            let st = self.st.borrow();
            let smart = st
                .view
                .strip_prefix(PL_PREFIX)
                .is_some_and(|id| st.playlists.iter().any(|p| p.id == id && p.smart.is_some()));
            (
                st.view.clone(),
                st.view == VIEW_QUEUE || (st.view.starts_with(PL_PREFIX) && !smart),
            )
        };
        if cut && removable {
            let rows: Vec<_> = {
                let st = self.st.borrow();
                st.rows
                    .iter()
                    .filter(|r| st.selected.contains(&r.key))
                    .cloned()
                    .collect()
            };
            self.remove_selected_rows(&view, &rows);
            self.toast(&format!("Cut {what}"));
        } else {
            self.toast(&format!("Copied {what}"));
        }
    }

    /// Ctrl+V: the files on the clipboard (songs copied here, or files copied in a file manager)
    /// go into the playlist after the selected song, or at the end; on the queue and elsewhere
    /// they are added to the queue.
    pub fn paste_rows(self: &Rc<Self>) {
        let mut files = super::platform::clipboard_files();
        if files.is_empty() {
            files = self.st.borrow().clip.clone();
        }
        if files.is_empty() {
            return;
        }
        let (playlist, at) = {
            let st = self.st.borrow();
            let id = st.view.strip_prefix(PL_PREFIX).and_then(|id| {
                st.playlists
                    .iter()
                    .find(|p| p.id == id && p.smart.is_none())
                    .map(|p| p.id.clone())
            });
            let plain = st.query.is_empty() && st.sort_key.is_empty();
            let last = st
                .rows
                .iter()
                .rposition(|r| st.selected.contains(&r.key))
                .map(|i| i + 1);
            (id, if plain { last } else { None })
        };
        let Some(id) = playlist else {
            self.open_inputs(files, true);
            return;
        };
        let m = self.m.clone();
        crate::crash::spawn("paste files", move || {
            let (paths, _) = m.expand(&files);
            super::shell::post(move |sh| {
                if paths.is_empty() {
                    sh.toast("Nothing playable on the clipboard");
                    return;
                }
                match sh.m.insert_into_playlist(&id, at, &paths) {
                    Ok(name) => sh.toast(&format!("Added {} to “{}”", paths.len(), name)),
                    Err(e) => sh.toast(&e),
                }
                sh.reload_playlists();
            });
        });
    }

    pub fn toggle_lyrics_follow(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let follow = !ui.global::<App>().get_lyrics_follow();
        ui.global::<Logic>()
            .invoke_dlg_bool("lyrics-follow".into(), follow);
        self.toast(if follow {
            "Lyrics scroll with the song"
        } else {
            "Lyrics stay where you scroll them"
        });
    }

    // ---- undo ----

    pub fn undo(self: &Rc<Self>) {
        match self.m.undo() {
            Some(what) => self.after_undo(&format!("Undid: {what}")),
            None => self.toast("Nothing to undo"),
        }
    }

    pub fn redo(self: &Rc<Self>) {
        match self.m.redo() {
            Some(what) => self.after_undo(&format!("Did again: {what}")),
            None => self.toast("Nothing to redo"),
        }
    }

    fn after_undo(self: &Rc<Self>, msg: &str) {
        self.reload_playlists();
        // The playlist on show may be the one that went away.
        let gone = {
            let st = self.st.borrow();
            st.view
                .strip_prefix(PL_PREFIX)
                .is_some_and(|id| !st.playlists.iter().any(|p| p.id == id))
        };
        if gone {
            self.set_view(VIEW_LIBRARY);
        }
        if let (Some(ui), Some(now)) = (self.ui(), self.st.borrow().now.clone()) {
            ui.global::<App>().set_now_fav(self.m.is_fav(&now.path));
        }
        self.toast(msg);
    }

    // ---- help and Escape ----

    pub fn open_help(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        ui.global::<SettingsDlg>().set_open(false);
        ui.global::<AboutDlg>().set_open(false);
        let d = ui.global::<HelpDlg>();
        d.set_tab(0);
        d.set_open(true);
    }

    /// Escape with the focus outside any dialog: closes the dialog on top, or
    /// else lets go of the selection.
    pub fn escape(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let l = ui.global::<Logic>();
        // From the top one down, as the dialogs are stacked.
        if ui.global::<ConfirmDlg>().get_open() {
            l.invoke_dlg_action("confirm-cancel".into());
        } else if ui.global::<NameDlg>().get_open() {
            l.invoke_dlg_action("name-cancel".into());
        } else if ui.global::<PickerDlg>().get_open() {
            self.close_picker();
        } else if ui.global::<ExportDlg>().get_open() {
            ui.global::<ExportDlg>().set_open(false);
        } else if ui.global::<SmartDlg>().get_open() {
            l.invoke_dlg_action("smart-cancel".into());
        } else if ui.global::<SoundDlg>().get_open() {
            ui.global::<SoundDlg>().set_open(false);
        } else if ui.global::<SettingsDlg>().get_open() {
            ui.global::<SettingsDlg>().set_open(false);
        } else if ui.global::<HelpDlg>().get_open() {
            ui.global::<HelpDlg>().set_open(false);
        } else if ui.global::<AboutDlg>().get_open() {
            ui.global::<AboutDlg>().set_open(false);
        } else if ui.global::<InfoDlg>().get_open() {
            ui.global::<InfoDlg>().set_open(false);
        } else if ui.global::<CoverDlg>().get_open() {
            ui.global::<CoverDlg>().set_open(false);
        } else if !self.st.borrow().selected.is_empty() {
            self.set_selection_public(HashSet::new(), None);
        }
    }

    /// Connects the keyboard actions of the window.
    pub fn wire_commands(self: &Rc<Self>, ui: &MainWindow) {
        let l = ui.global::<Logic>();
        let sh = self.clone();
        l.on_select_all(move || sh.select_all());
        let sh = self.clone();
        l.on_like_selected(move || sh.like_selected());
        let sh = self.clone();
        l.on_undo(move || sh.undo());
        let sh = self.clone();
        l.on_search_arrow(move |d| sh.search_arrow(d));

        let sh = self.clone();
        l.on_copy_rows(move || sh.copy_rows(false));
        let sh = self.clone();
        l.on_cut_rows(move || sh.copy_rows(true));
        let sh = self.clone();
        l.on_paste_rows(move || sh.paste_rows());
        let sh = self.clone();
        l.on_redo(move || sh.redo());
        let sh = self.clone();
        l.on_toggle_lyrics_follow(move || sh.toggle_lyrics_follow());
        let sh = self.clone();
        l.on_open_help(move || sh.open_help());
        let sh = self.clone();
        l.on_open_switcher(move || sh.open_switcher());
        let sh = self.clone();
        l.on_open_palette(move || sh.open_palette());
        let sh = self.clone();
        l.on_cycle_playlist(move |d| sh.cycle_playlist(d));
        let sh = self.clone();
        l.on_escape(move || sh.escape());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Entry> {
        vec![
            entry("a", "Playlist: Rename…", ""),
            entry("b", "Library: Add a folder…", ""),
            entry("c", "Quit", "Ctrl+Q"),
        ]
    }

    #[test]
    fn an_empty_query_shows_everything_in_order_with_the_used_first() {
        assert_eq!(matching(&all(), "", &[]), vec![0, 1, 2]);
        assert_eq!(matching(&all(), "  ", &[]), vec![0, 1, 2]);
        assert_eq!(matching(&all(), "", &["c".to_string()]), vec![2, 0, 1]);
    }

    #[test]
    fn words_may_be_parts_in_any_order_and_typos_come_last() {
        assert_eq!(matching(&all(), "fold add", &[]), vec![1]);
        assert_eq!(matching(&all(), "RENAME", &[]), vec![0]);
        assert_eq!(matching(&all(), "nothing", &[]), Vec::<usize>::new());
        // "renmae" needs a typo to match: it is found.
        assert_eq!(matching(&all(), "renmae", &[]), vec![0]);
    }

    #[test]
    fn better_matches_come_first() {
        let all = vec![
            entry("a", "Go to Library", ""),
            entry("b", "Library: Rescan", ""),
            entry("c", "Playlist: Library export", ""),
            entry("d", "Quit", ""),
        ];
        // Starts with it, then a word starts with it; among those the shorter, then the order.
        assert_eq!(matching(&all, "lib", &[]), vec![1, 0, 2]);
        // A part inside a word comes after word starts.
        let all = vec![entry("a", "Subtitle", ""), entry("b", "Title: Edit", "")];
        assert_eq!(matching(&all, "tit", &[]), vec![1, 0]);
        // Used lately breaks ties.
        let all = vec![entry("a", "Rescan one", ""), entry("b", "Rescan two", "")];
        assert_eq!(matching(&all, "rescan", &["b".to_string()]), vec![1, 0]);
    }

    #[test]
    fn cycling_goes_round_and_starts_somewhere_off_a_playlist() {
        let ids: Vec<String> = ["pl:a", "pl:b", "pl:c"].map(String::from).to_vec();
        assert_eq!(neighbour(&ids, Some("pl:a"), 1).as_deref(), Some("pl:b"));
        assert_eq!(neighbour(&ids, Some("pl:c"), 1).as_deref(), Some("pl:a"));
        assert_eq!(neighbour(&ids, Some("pl:a"), -1).as_deref(), Some("pl:c"));
        assert_eq!(neighbour(&ids, Some("library"), 1).as_deref(), Some("pl:a"));
        assert_eq!(
            neighbour(&ids, Some("library"), -1).as_deref(),
            Some("pl:c")
        );
        assert_eq!(neighbour(&[], Some("library"), 1), None);
    }
}
