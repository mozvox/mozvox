//! What the window asks for: every callback of `Logic`, wired to the shell.

use std::any::Any;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, DataTransfer, language::DragAction};

use super::model::{
    self, PL_PREFIX, PRESET_PREFIX, VIEW_FAVORITES, VIEW_HOME, VIEW_LIBRARY, VIEW_QUEUE, VIEW_STATS,
};
use super::platform;
use super::shell::{Confirm, Payload, Shell};
use crate::settings;
use crate::ui::*;
use crate::util;

fn payload(data: &DataTransfer) -> Option<Payload> {
    data.user_data()
        .and_then(|d| (*d).downcast_ref::<Payload>().cloned())
}

fn transfer(p: Payload) -> DataTransfer {
    let mut d = DataTransfer::default();
    let any: Rc<dyn Any> = Rc::new(p);
    d.set_user_data(any);
    d
}

impl Shell {
    pub fn wire(self: &Rc<Self>, ui: &MainWindow) {
        let l = ui.global::<Logic>();
        macro_rules! on {
            ($m:ident, |$sh:ident $(, $a:ident)*| $body:expr) => {{
                let $sh = self.clone();
                l.$m(move |$($a),*| $body);
            }};
        }

        self.wire_commands(ui);

        // Navigation.
        on!(on_pick_view, |sh, v| sh.pick_view(v.as_str()));
        on!(on_back_to_home, |sh| sh.set_view(VIEW_HOME));
        on!(on_query_changed, |sh, q| {
            {
                // A new search starts from no selection.
                let mut st = sh.st.borrow_mut();
                st.query = q.to_string();
                st.anchor = None;
            }
            sh.apply_view_state();
            sh.refresh_list();
            if sh.st.borrow().view == VIEW_HOME {
                sh.refresh_home_ui();
            }
        });
        on!(on_sort_by, |sh, key| sh.sort_by(key.as_str()));
        on!(on_toggle_sidebar, |sh| sh.toggle_sidebar());
        on!(on_sidebar_width_changed, |sh, rem| sh
            .set_sidebar_width(rem as f64));
        on!(on_lyrics_width_changed, |sh, rem| sh
            .set_lyrics_width(rem as f64));
        on!(on_lyrics_layout, |sh, compact| {
            if let Some(ui) = sh.ui() {
                ui.global::<App>().set_lyrics_full(compact);
            }
        });

        // Track lists.
        on!(on_row_pressed, |sh, i, ctrl, shift| sh
            .press_row(i as usize, ctrl, shift));
        on!(on_row_clicked, |sh, i| sh.row_clicked(i as usize));
        on!(on_row_activated, |sh, i| sh.activate_row(i as usize));
        on!(on_row_cover_needed, |sh, i| sh.cover_needed(i as usize));
        on!(on_row_menu, |sh, i, action, arg| sh.row_menu(
            i as usize,
            action.as_str(),
            arg
        ));
        on!(on_toggle_fav, |sh, i| {
            let paths = sh.paths_of(&sh.rows_for(i as usize));
            sh.toggle_fav(&paths);
        });
        on!(on_remove_selected, |sh| sh.remove_selected());
        on!(on_activate_selection, |sh| {
            let i = {
                let st = sh.st.borrow();
                st.rows.iter().position(|r| st.selected.contains(&r.key))
            };
            if let Some(i) = i {
                sh.activate_row(i);
            }
        });
        on!(on_select_move, |sh, dir, extend| sh
            .select_move(dir, extend));
        {
            let sh = self.clone();
            l.on_can_drop_rows(move |data| sh.can_drop_rows(&data));
        }
        on!(on_dropped_rows, |sh, data, at| sh.dropped_rows(&data, at));
        {
            let sh = self.clone();
            l.on_drag_data(move |i| {
                let view = sh.st.borrow().view.clone();
                transfer(Payload::Rows {
                    view,
                    index: i as usize,
                })
            });
        }
        on!(on_add_folder, |sh| sh.choose_folder());
        on!(on_rescan, |sh| sh.rescan());
        on!(on_play_all, |sh| {
            let rows = sh.st.borrow().rows.clone();
            sh.play_rows(&rows, 0);
        });
        on!(on_queue_all, |sh| {
            let paths: Vec<String> = sh.st.borrow().rows.iter().map(|r| r.path.clone()).collect();
            sh.enqueue(paths, false);
        });
        on!(on_save_queue, |sh| {
            sh.st.borrow_mut().pending_tracks = sh.m.eng.queue();
            sh.open_name_dialog(0, "");
        });
        on!(on_clear_queue, |sh| {
            sh.m.eng.set_queue(vec![], None, false);
            sh.m.bump();
        });
        on!(on_rename_view, |sh| {
            // Take the id first: the borrow must end before the call.
            let id = sh
                .st
                .borrow()
                .view
                .strip_prefix(PL_PREFIX)
                .map(String::from);
            if let Some(id) = id {
                sh.rename_playlist(&id);
            }
        });
        on!(on_delete_view, |sh| {
            // Take the id first: the borrow must end before the call.
            let id = sh
                .st
                .borrow()
                .view
                .strip_prefix(PL_PREFIX)
                .map(String::from);
            if let Some(id) = id {
                sh.delete_playlist(&id);
            }
        });
        on!(on_select_jump, |sh, kind, extend| sh
            .select_jump(kind, extend));
        on!(on_reveal_playing, |sh| sh.reveal_soon());

        // The sidebar's playlists.
        on!(on_play_view, |sh, v| sh.play_from_start(v.as_str()));
        on!(on_playlist_menu, |sh, i, action| sh
            .playlist_menu(i as usize, action.as_str()));
        on!(on_library_menu, |sh, action| match action.as_str() {
            "play" => sh.play_from_start("library"),
            "enqueue" => {
                let m = sh.m.clone();
                let probed = Self::probed_hook();
                crate::crash::spawn("library rows", move || {
                    let paths: Vec<String> = m
                        .rows("library", &probed)
                        .into_iter()
                        .map(|r| r.path)
                        .collect();
                    super::shell::post(move |sh| sh.enqueue(paths, false));
                });
            }
            "add-folder" => sh.choose_folder(),
            "rescan" => sh.rescan(),
            "manage" => {
                sh.open_settings();
                if let Some(ui) = sh.ui() {
                    ui.global::<SettingsDlg>().set_tab(1);
                }
            }
            _ => {}
        });
        on!(on_new_playlist, |sh| {
            sh.st.borrow_mut().pending_tracks.clear();
            sh.open_name_dialog(0, "");
        });
        on!(on_cancel_scan, |sh| sh.m.cancel_scan());
        on!(on_cancel_convert, |sh| sh.m.cancel_export());
        {
            let sh = self.clone();
            l.on_playlist_drag_data(move |i| {
                transfer(Payload::Playlist {
                    id: sh.playlist_id_at(i as usize),
                })
            });
        }
        l.on_can_drop_sidebar(move |data, zone, smart| {
            if let Some(p) = payload(&data) {
                return match p {
                    Payload::Rows { .. } if !smart && zone == 1 => DragAction::Copy,
                    Payload::Playlist { .. } if zone != 1 => DragAction::Move,
                    _ => DragAction::None,
                };
            }
            if data.has_file_paths() && !(smart && zone == 1) {
                DragAction::Copy
            } else {
                DragAction::None
            }
        });
        on!(on_dropped_sidebar, |sh, data, index, zone, action| sh
            .dropped_sidebar(&data, index as usize, zone, action));
        l.on_can_drop_window(|data| {
            if data.has_file_paths() {
                DragAction::Copy
            } else {
                DragAction::None
            }
        });
        on!(on_dropped_window, |sh, data| {
            if let Ok(files) = data.file_paths() {
                let files: Vec<String> = files.map(|p| p.to_string_lossy().into_owned()).collect();
                // In the library, a dropped folder joins the library; the rest
                // is added to the queue as anywhere else.
                if sh.st.borrow().view != VIEW_LIBRARY {
                    sh.open_inputs(files, true);
                    return;
                }
                let (dirs, rest): (Vec<String>, Vec<String>) = files
                    .into_iter()
                    .partition(|f| std::path::Path::new(f).is_dir());
                sh.add_library_folders(&dirs);
                if !rest.is_empty() {
                    sh.open_inputs(rest, true);
                }
            }
        });

        // The player.
        on!(on_toggle_play, |sh| sh.m.eng.toggle());
        on!(on_previous, |sh| sh.m.eng.previous());
        on!(on_next, |sh| sh.m.eng.next());
        on!(on_seek_fraction, |sh, f| {
            let d = sh.m.eng.duration().as_secs_f64();
            if d > 0.0 {
                sh.seek_to(f as f64 * d);
            }
        });
        on!(on_seek_by, |sh, d| sh.seek_by(d as f64));
        on!(on_set_volume, |sh, v| sh.set_volume(v as f64));
        on!(on_volume_wheel, |sh, dir| {
            let cur = sh
                .ui()
                .map(|u| u.global::<App>().get_volume() as f64)
                .unwrap_or(1.0);
            sh.set_volume(cur + 0.05 * dir as f64);
        });
        on!(on_toggle_mute, |sh| sh.toggle_mute());
        on!(on_cycle_repeat, |sh| sh.cycle_repeat());
        on!(on_toggle_shuffle, |sh| sh.toggle_shuffle());
        on!(on_toggle_now_fav, |sh| sh.toggle_now_fav());
        on!(on_show_playing, |sh| sh.show_playing());
        on!(on_now_details, |sh| {
            let p = sh.st.borrow().now.as_ref().map(|n| n.path.clone());
            if let Some(p) = p {
                sh.show_info(&p);
            }
        });
        on!(on_copy_now_path, |sh| {
            let p = sh.st.borrow().now.as_ref().map(|n| n.path.clone());
            if let Some(p) = p {
                sh.copy_text(&p, "Path copied");
            }
        });
        on!(on_open_cover, |sh| {
            if let Some(ui) = sh.ui() {
                ui.global::<CoverDlg>().set_open(true);
            }
        });

        // Lyrics.
        on!(on_toggle_lyrics, |sh| {
            if let Some(ui) = sh.ui() {
                let a = ui.global::<App>();
                a.set_lyrics_open(!a.get_lyrics_open());
            }
        });
        on!(on_seek_to_seconds, |sh, s| {
            if s >= 0.0 {
                // A hair after the line's time, so that rounding never lands before it.
                sh.seek_to(s as f64 + 0.002);
            }
        });
        on!(on_copy_lyrics, |sh| sh.copy_lyrics());
        on!(on_save_lyrics, |sh| sh.save_lyrics());

        // Home and statistics.
        on!(on_open_stats, |sh| sh.set_view(VIEW_STATS));
        on!(on_refresh_home, |sh| sh.start_home_refresh(true));
        on!(on_play_card, |sh, id| sh.play_card(id.as_str()));
        on!(on_open_card, |sh, id| sh
            .set_view(&format!("{PRESET_PREFIX}{id}")));
        on!(on_open_path, |sh, p| sh
            .open_inputs(vec![p.to_string()], false));
        on!(on_stats_period_changed, |sh, _i| sh.refresh_stats());

        // The window.
        on!(on_open_settings, |sh| sh.open_settings());
        on!(on_open_sound, |sh| sh.open_sound());
        on!(on_open_about, |sh| sh.open_about());
        on!(on_quit, |sh| sh.quit());
        on!(on_focus_search_requested, |_sh| {});
        on!(on_paste_files, |sh| {
            let files = platform::clipboard_files();
            if !files.is_empty() {
                sh.open_inputs(files, true);
            }
        });
        on!(on_dismiss_toast, |sh| {
            if let Some(ui) = sh.ui() {
                ui.global::<App>().set_toast_visible(false);
            }
        });
        self.wire_dialogs(ui);
    }

    pub fn pick_view(self: &Rc<Self>, view: &str) {
        self.focus_keys();
        if let Some(ui) = self.ui() {
            let a = ui.global::<App>();
            a.set_drawer_open(false);
            if a.get_lyrics_full() {
                // the lyrics over the page leave when another page is picked
            }
            a.set_lyrics_open(a.get_lyrics_open() && !a.get_lyrics_full());
        }
        self.set_view(view);
    }

    fn sort_by(self: &Rc<Self>, key: &str) {
        {
            let mut st = self.st.borrow_mut();
            if st.sort_key != key {
                st.sort_key = key.into();
                st.sort_desc = false;
            } else if !st.sort_desc {
                st.sort_desc = true;
            } else {
                st.sort_key.clear();
            }
            let k = st.sort_key.clone();
            drop(st);
            self.m.set.update(|s| s.ui.library_sort = k);
        }
        self.apply_view_state();
        self.refresh_list();
    }

    fn toggle_sidebar(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        if a.get_narrow() {
            a.set_drawer_open(!a.get_drawer_open());
            return;
        }
        let on = !a.get_sidebar_collapsed();
        a.set_sidebar_collapsed(on);
        self.m.set.update(|s| s.ui.sidebar_collapsed = on);
    }

    /// The divider was dragged to `rem` (where the sidebar's edge is now). Dragging into the
    /// window's edge collapses the sidebar to its rail, and dragging the rail wider expands it,
    /// with a gap between the two thresholds so that it does not flicker.
    fn set_sidebar_width(&self, rem: f64) {
        const COLLAPSE_BELOW: f64 = 7.0;
        const EXPAND_ABOVE: f64 = 8.25;
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        let collapsed = a.get_sidebar_collapsed();
        if collapsed {
            if rem < EXPAND_ABOVE {
                return;
            }
            a.set_sidebar_collapsed(false);
            self.m.set.update(|s| s.ui.sidebar_collapsed = false);
        } else if rem < COLLAPSE_BELOW {
            a.set_sidebar_collapsed(true);
            self.m.set.update(|s| s.ui.sidebar_collapsed = true);
            return;
        }
        let w = rem.clamp(10.0, 26.25);
        a.set_sidebar_rem(w as f32);
        self.m.set.update(|s| s.ui.sidebar_width = w * 16.0);
    }

    fn set_lyrics_width(&self, rem: f64) {
        let Some(ui) = self.ui() else { return };
        let w = rem.clamp(15.0, 40.0);
        ui.global::<App>().set_lyrics_rem(w as f32);
        self.m.set.update(|s| s.ui.lyrics_width = w * 16.0);
    }

    fn cover_needed(self: &Rc<Self>, i: usize) {
        let path = {
            let mut st = self.st.borrow_mut();
            let Some(r) = st.rows.get(i) else { return };
            let p = r.path.clone();
            if st.cover_cache.contains_key(&p) || !st.cover_asked.insert(p.clone()) {
                return;
            }
            p
        };
        self.loader().push(super::covers::Job::Row(path));
    }

    fn remove_selected(self: &Rc<Self>) {
        let (view, idx) = {
            let st = self.st.borrow();
            let idx: Vec<usize> = st
                .rows
                .iter()
                .filter(|r| st.selected.contains(&r.key) && r.idx >= 0)
                .map(|r| r.idx as usize)
                .collect();
            (st.view.clone(), idx)
        };
        if idx.is_empty() || !(view == VIEW_QUEUE || view.starts_with(PL_PREFIX)) {
            return;
        }
        self.st.borrow_mut().selected.clear();
        self.m.remove_from_list(&view, &idx);
        if view != VIEW_QUEUE {
            self.reload_playlists();
        }
    }

    /// What the list does with a drag: its own rows are moved, files and
    /// folders go into a playlist; anything else is not taken.
    fn can_drop_rows(&self, data: &DataTransfer) -> DragAction {
        if let Some(p) = payload(data) {
            return match p {
                Payload::Rows { view, .. } if view == self.st.borrow().view => DragAction::Move,
                _ => DragAction::None,
            };
        }
        let accepts = self
            .ui()
            .is_some_and(|ui| ui.global::<App>().get_accepts_files());
        if accepts && data.has_file_paths() {
            DragAction::Copy
        } else {
            DragAction::None
        }
    }

    /// A drop on the list, before row `at` (-1: at the end).
    fn dropped_rows(self: &Rc<Self>, data: &DataTransfer, at: i32) {
        if let Some(p) = payload(data) {
            if let Payload::Rows { view, .. } = p {
                if view == self.st.borrow().view {
                    let to = usize::try_from(at).unwrap_or(self.st.borrow().rows.len());
                    self.rows_moved_to(to);
                }
            }
            return;
        }
        let Ok(files) = data.file_paths() else { return };
        let files: Vec<String> = files.map(|p| p.to_string_lossy().into_owned()).collect();
        // Rows only stand for places while the list is in the playlist's order.
        let reorderable = self
            .ui()
            .is_some_and(|ui| ui.global::<App>().get_reorderable());
        let at = usize::try_from(at).ok().filter(|_| reorderable);
        let Some(id) = self
            .st
            .borrow()
            .view
            .strip_prefix(PL_PREFIX)
            .map(String::from)
        else {
            return;
        };
        let m = self.m.clone();
        crate::crash::spawn("drop files", move || {
            let (paths, _) = m.expand(&files);
            super::shell::post(move |sh| {
                if paths.is_empty() {
                    sh.toast("Nothing playable there");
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

    /// Moves the dragged rows to a place in the queue or playlist shown.
    fn rows_moved_to(self: &Rc<Self>, to: usize) {
        let (view, order) = {
            let st = self.st.borrow();
            let n = st.rows.len();
            let moving: Vec<usize> = st
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| st.selected.contains(&r.key))
                .map(|(i, _)| i)
                .collect();
            if moving.is_empty() || to > n {
                return;
            }
            (st.view.clone(), move_items(n, &moving, to))
        };
        if let Some(o) = order {
            self.m.move_in_list(&view, &o);
            if view != VIEW_QUEUE {
                self.reload_playlists();
            }
        }
    }

    fn row_menu(self: &Rc<Self>, i: usize, action: &str, arg: i32) {
        let idx = self.rows_for(i);
        let rows: Vec<model::RowData> = {
            let st = self.st.borrow();
            idx.iter()
                .filter_map(|i| st.rows.get(*i).cloned())
                .collect()
        };
        if rows.is_empty() {
            return;
        }
        let paths: Vec<String> = rows.iter().map(|r| r.path.clone()).collect();
        let view = self.st.borrow().view.clone();
        match action {
            "play" => {
                if view == VIEW_QUEUE && rows.len() == 1 {
                    self.m.set_play_view(VIEW_QUEUE);
                    self.m.eng.play_index(rows[0].idx.max(0) as usize);
                } else {
                    self.play_rows(&rows, 0);
                }
            }
            "play-next" => self.enqueue(paths, true),
            "enqueue" => self.enqueue(paths, false),
            "like" => self.toggle_fav(&paths),
            "add-to-playlist" => {
                let id = self.playlist_id_at(arg as usize);
                if id.is_empty() {
                    return;
                }
                match self.m.add_to_playlist(&id, &paths) {
                    Ok(name) => self.toast(&format!("Added {} to “{}”", paths.len(), name)),
                    Err(e) => self.toast(&e),
                }
                self.reload_playlists();
            }
            "new-playlist" => {
                self.st.borrow_mut().pending_tracks = paths;
                self.open_name_dialog(0, "");
            }
            "move-to-playlist" => {
                let id = self.playlist_id_at(arg as usize);
                if id.is_empty() {
                    return;
                }
                let rm: Vec<usize> = rows
                    .iter()
                    .filter(|r| r.idx >= 0)
                    .map(|r| r.idx as usize)
                    .collect();
                self.st.borrow_mut().selected.clear();
                match self.m.add_to_playlist(&id, &paths) {
                    Ok(name) => self.toast(&format!("Added {} to “{}”", paths.len(), name)),
                    Err(e) => self.toast(&e),
                }
                self.m.remove_from_list(&view, &rm);
                self.reload_playlists();
            }
            "remove" => self.remove_selected_rows(&view, &rows),
            "convert" => self.open_export(paths),
            "copy-path" => self.copy_text(&rows[0].path, "Path copied"),
            "details" => self.show_info(&rows[0].path),
            _ => {}
        }
    }

    pub fn remove_selected_rows(self: &Rc<Self>, view: &str, rows: &[model::RowData]) {
        let idx: Vec<usize> = rows
            .iter()
            .filter(|r| r.idx >= 0)
            .map(|r| r.idx as usize)
            .collect();
        self.st.borrow_mut().selected.clear();
        self.m.remove_from_list(view, &idx);
        if view != VIEW_QUEUE {
            self.reload_playlists();
        }
    }

    fn playlist_menu(self: &Rc<Self>, i: usize, action: &str) {
        let id = self.playlist_id_at(i);
        if id.is_empty() {
            return;
        }
        let view = format!("{PL_PREFIX}{id}");
        match action {
            "play" => self.play_from_start(&view),
            "enqueue" => {
                let m = self.m.clone();
                let probed = Self::probed_hook();
                crate::crash::spawn("playlist rows", move || {
                    let paths: Vec<String> =
                        m.rows(&view, &probed).into_iter().map(|r| r.path).collect();
                    super::shell::post(move |sh| sh.enqueue(paths, false));
                });
            }
            "rename" => self.rename_playlist(&id),
            "export" => self.export_playlist(&id),
            "convert" => {
                let m = self.m.clone();
                let probed = Self::probed_hook();
                crate::crash::spawn("playlist rows", move || {
                    let paths: Vec<String> =
                        m.rows(&view, &probed).into_iter().map(|r| r.path).collect();
                    super::shell::post(move |sh| sh.open_export(paths));
                });
            }
            "edit-rules" => self.open_smart(&id),
            "delete" => self.delete_playlist(&id),
            _ => {}
        }
    }

    pub fn probed_hook() -> std::sync::Arc<dyn Fn() + Send + Sync> {
        std::sync::Arc::new(|| super::shell::post(|sh| sh.m.bump()))
    }

    pub fn rename_playlist(self: &Rc<Self>, id: &str) {
        let name = self.m.lists.get(id).map(|p| p.name).unwrap_or_default();
        self.st.borrow_mut().rename_id = id.into();
        self.open_name_dialog(1, &name);
    }

    /// Deletes a playlist, after asking unless it is empty.
    pub fn delete_playlist(self: &Rc<Self>, id: &str) {
        match self.m.lists.get(id) {
            Ok(pl) if !pl.tracks.is_empty() || pl.smart.is_some() => {
                let what = if pl.smart.is_some() {
                    "Its rules are removed; your files are not touched.".to_string()
                } else {
                    format!(
                        "Its {} tracks stay on your disk; only the playlist is removed.",
                        pl.tracks.len()
                    )
                };
                self.st.borrow_mut().confirm = Some(Confirm::DeletePlaylist(id.into()));
                if let Some(ui) = self.ui() {
                    let c = ui.global::<ConfirmDlg>();
                    c.set_title(format!("Delete “{}”?", pl.name).into());
                    c.set_message(what.as_str().into());
                    c.set_ok_text("Delete".into());
                    c.set_open(true);
                }
            }
            _ => self.remove_playlist(id),
        }
    }

    pub fn remove_playlist(self: &Rc<Self>, id: &str) {
        self.m.delete_playlist(id);
        if self.st.borrow().view == format!("{PL_PREFIX}{id}") {
            self.set_view(VIEW_LIBRARY);
        }
        self.reload_playlists();
    }

    /// Something dropped on the sidebar: tracks, a playlist being moved, or files.
    fn dropped_sidebar(
        self: &Rc<Self>,
        data: &DataTransfer,
        index: usize,
        zone: i32,
        action: DragAction,
    ) {
        let n = self.st.borrow().playlists.len();
        let target = if index < n {
            self.playlist_id_at(index)
        } else {
            String::new()
        };
        if let Some(p) = payload(data) {
            match p {
                Payload::Playlist { id } => {
                    // Before the playlist aimed at, or after it (before the next one).
                    let before = if zone == 2 {
                        self.playlist_id_at(index + 1)
                    } else {
                        target
                    };
                    self.m.place_before(&id, &before);
                    self.reload_playlists();
                }
                Payload::Rows { view, index: row } => {
                    if target.is_empty() {
                        return;
                    }
                    let idx = self.rows_for_view(&view, row);
                    let paths = self.paths_of(&idx);
                    let rows_idx: Vec<usize> = {
                        let st = self.st.borrow();
                        idx.iter()
                            .filter_map(|i| st.rows.get(*i))
                            .filter(|r| r.idx >= 0)
                            .map(|r| r.idx as usize)
                            .collect()
                    };
                    let from = view.strip_prefix(PL_PREFIX).map(String::from);
                    if from.as_deref() == Some(target.as_str()) {
                        return;
                    }
                    match self.m.add_to_playlist(&target, &paths) {
                        Ok(name) => self.toast(&format!("Added {} to “{}”", paths.len(), name)),
                        Err(e) => self.toast(&e),
                    }
                    // From another playlist the tracks leave it (Ctrl copies instead).
                    if let Some(f) = from {
                        if action != DragAction::Copy && !self.m.playlist_is_smart(&f) {
                            self.st.borrow_mut().selected.clear();
                            self.m.remove_from_list(&view, &rows_idx);
                        }
                    }
                    self.reload_playlists();
                }
            }
            return;
        }
        if let Ok(files) = data.file_paths() {
            let files: Vec<String> = files.map(|p| p.to_string_lossy().into_owned()).collect();
            self.drop_files_on_sidebar(files, index, zone, target);
        }
    }

    fn rows_for_view(&self, _view: &str, row: usize) -> Vec<usize> {
        self.rows_for(row)
    }

    /// Files dropped on the sidebar: into the playlist aimed at, or as new
    /// playlists (one per folder) at the place aimed at.
    fn drop_files_on_sidebar(
        self: &Rc<Self>,
        files: Vec<String>,
        index: usize,
        zone: i32,
        target: String,
    ) {
        let m = self.m.clone();
        let into = zone == 1 && !target.is_empty();
        let before = if zone == 2 {
            self.playlist_id_at(index + 1)
        } else {
            target.clone()
        };
        crate::crash::spawn("sidebar drop", move || {
            if into {
                let (paths, _) = m.expand(&files);
                if !paths.is_empty() {
                    super::shell::post(move |sh| {
                        match sh.m.add_to_playlist(&target, &paths) {
                            Ok(name) => sh.toast(&format!("Added {} to “{}”", paths.len(), name)),
                            Err(e) => sh.toast(&e),
                        }
                        sh.reload_playlists();
                    });
                }
                return;
            }
            // One playlist per folder; loose files together.
            let mut groups: Vec<(String, Vec<String>)> = Vec::new();
            let mut loose: Vec<String> = Vec::new();
            // A dropped playlist file is a playlist of its own, named after the file.
            let mut imported: Vec<(String, Vec<String>)> = Vec::new();
            for f in &files {
                if super::model::is_playlist_file(f) {
                    let (paths, _) = m.expand(std::slice::from_ref(f));
                    if !paths.is_empty() {
                        let name = std::path::Path::new(f)
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        imported.push((name, paths));
                    }
                    continue;
                }
                if std::fs::metadata(f).map(|md| md.is_dir()).unwrap_or(false) {
                    let (paths, _) = m.expand(std::slice::from_ref(f));
                    if !paths.is_empty() {
                        groups.push((f.clone(), paths));
                    }
                } else {
                    let (paths, _) = m.expand(std::slice::from_ref(f));
                    loose.extend(paths);
                }
            }
            if !loose.is_empty() {
                groups.push((util::dir_name(&loose[0]), loose));
            }
            super::shell::post(move |sh| {
                let mut last = None;
                for (name, paths) in &imported {
                    if let Some(pl) = sh.m.create_playlist(name, paths) {
                        sh.m.place_before(&pl.id, &before);
                        last = Some(pl.id);
                    }
                }
                for (folder, paths) in &groups {
                    if let Some(id) = sh.m.folder_playlist(folder, paths) {
                        sh.m.place_before(&id, &before);
                        last = Some(id);
                    }
                }
                sh.reload_playlists();
                if let (Some(id), 1) = (last, groups.len() + imported.len()) {
                    sh.set_view(&format!("{PL_PREFIX}{id}"));
                }
            });
        });
    }

    pub fn quit(self: &Rc<Self>) {
        self.quitting.set(true);
        if let Some(ui) = self.ui() {
            self.save_window_geometry(&ui);
        }
        self.m.close();
        let _ = slint::quit_event_loop();
    }

    // ---- converting ----

    pub fn open_export(self: &Rc<Self>, paths: Vec<String>) {
        if paths.is_empty() {
            self.toast("Nothing to convert");
            return;
        }
        if !crate::core::has_mp3() {
            self.toast("Converting to MP3 needs the mozvox-core library next to mozvox");
            return;
        }
        let s = self.m.set.get();
        let dir = if s.export.dir.is_empty() {
            crate::dirs::home()
                .map(|h| {
                    h.join("Music")
                        .join("mozvox")
                        .to_string_lossy()
                        .into_owned()
                })
                .unwrap_or_default()
        } else {
            s.export.dir.clone()
        };
        let n = paths.len();
        self.st.borrow_mut().export_paths = paths;
        let Some(ui) = self.ui() else { return };
        let d = ui.global::<ExportDlg>();
        d.set_heading(format!("Convert {n} {} to MP3", util::plural(n, "track", "tracks")).into());
        d.set_folder(dir.into());
        d.set_quality(match crate::export::Quality::parse(&s.export.quality) {
            crate::export::Quality::Best => 0,
            crate::export::Quality::High => 1,
            crate::export::Quality::Small => 2,
            crate::export::Quality::Cbr320 => 3,
        });
        d.set_replace(s.export.replace);
        d.set_open(true);
    }

    pub fn run_export(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let d = ui.global::<ExportDlg>();
        let q = match d.get_quality() {
            0 => crate::export::Quality::Best,
            2 => crate::export::Quality::Small,
            3 => crate::export::Quality::Cbr320,
            _ => crate::export::Quality::High,
        };
        let opts = crate::export::Options::new(
            std::path::PathBuf::from(d.get_folder().as_str()),
            d.get_replace(),
            q,
        );
        d.set_open(false);
        let paths = self.st.borrow().export_paths.clone();
        let total = paths.len();
        ui.global::<App>()
            .set_convert_text(format!("Converting 0 of {total}").into());
        self.m.run_export(
            paths,
            opts,
            std::sync::Arc::new(|ev| {
                super::shell::post(move |sh| {
                    let Some(ui) = sh.ui() else { return };
                    let a = ui.global::<App>();
                    match ev {
                        model::ExportEvent::Progress(d, t) => {
                            a.set_convert_text(format!("Converting {d} of {t}").into())
                        }
                        model::ExportEvent::Done(summary, cancelled) => {
                            a.set_convert_text("".into());
                            sh.toast(if cancelled {
                                "Conversion cancelled"
                            } else {
                                &summary
                            });
                        }
                    }
                });
            }),
        );
    }

    // ---- playlist files ----

    pub fn export_playlist(self: &Rc<Self>, id: &str) {
        let Ok(mut pl) = self.m.lists.get(id) else {
            return;
        };
        if pl.smart.is_some() {
            pl.tracks = self
                .m
                .smart_tracks(&pl)
                .into_iter()
                .map(|t| t.path)
                .collect();
        }
        let home = crate::dirs::home().unwrap_or_default();
        let name = pl.name.clone();
        let sh = self.clone();
        // A dialog blocks until it is answered: it runs off the interface thread.
        crate::crash::spawn("save dialog", move || {
            let dst = platform::save_file(
                "Export playlist",
                &home.join(format!("{name}.m3u8")),
                &[platform::Filter {
                    name: "M3U playlist",
                    exts: &["m3u8", "m3u"],
                }],
            );
            let Some(dst) = dst else { return };
            super::shell::post(move |sh| {
                let m = sh.m.clone();
                let info = move |p: &str| -> Option<(String, i64)> {
                    let t = m.lib.get(p)?;
                    let title = if t.artist.is_empty() {
                        t.name()
                    } else {
                        format!("{} - {}", t.artist, t.name())
                    };
                    Some((title, t.duration().as_secs() as i64))
                };
                match crate::playlist::write_m3u(std::path::Path::new(&dst), &pl, true, Some(&info))
                {
                    Ok(()) => sh.toast(&format!("Exported {}", util::base_name(&dst))),
                    Err(e) => sh.toast(&e.to_string()),
                }
            });
        });
        let _ = sh;
    }

    pub fn import_playlist(self: &Rc<Self>) {
        crate::crash::spawn("open dialog", move || {
            let Some(f) = platform::pick_file(
                "Import a playlist",
                Some(&platform::Filter {
                    name: "Playlists",
                    exts: &["m3u", "m3u8", "pls", "xspf", "wpl", "asx", "cue"],
                }),
            ) else {
                return;
            };
            super::shell::post(move |sh| {
                match crate::player::read_playlist(std::path::Path::new(&f)) {
                    Err(e) => sh.toast(&e),
                    Ok(es) => {
                        let paths: Vec<String> = es
                            .into_iter()
                            .map(|e| e.path)
                            .filter(|p| crate::library::supported(p))
                            .collect();
                        if paths.is_empty() {
                            sh.toast("No tracks in that playlist");
                            return;
                        }
                        let name = std::path::Path::new(&f)
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        sh.create_playlist(&name, &paths);
                    }
                }
            });
        });
    }

    pub fn create_playlist(self: &Rc<Self>, name: &str, paths: &[String]) {
        if let Some(pl) = self.m.create_playlist(name, paths) {
            self.reload_playlists();
            self.set_view(&format!("{PL_PREFIX}{}", pl.id));
        }
    }

    // ---- the library ----

    pub fn choose_folder(self: &Rc<Self>) {
        crate::crash::spawn("folder dialog", move || {
            if let Some(f) = platform::pick_folder("Add a music folder", None) {
                super::shell::post(move |sh| sh.add_folder(&f));
            }
        });
    }

    pub fn add_folder(self: &Rc<Self>, dir: &str) {
        self.m.add_folder(dir, Self::scan_progress());
        self.refresh_settings_dialog();
    }

    /// Adds dropped folders to the library, leaving out those it already has
    /// (the same folder, or one inside another).
    pub fn add_library_folders(self: &Rc<Self>, dirs: &[String]) {
        if dirs.is_empty() {
            return;
        }
        let mut have = self.m.set.get().library.folders;
        let mut added = 0;
        for d in dirs {
            let d = crate::playlist::clean(std::path::Path::new(d))
                .to_string_lossy()
                .into_owned();
            if !crate::library::under(&d, &have) {
                have.push(d.clone());
                self.m.add_folder(&d, Self::scan_progress());
                added += 1;
            }
        }
        self.refresh_settings_dialog();
        if added == 0 {
            self.toast("Already in the library");
        }
    }

    pub fn remove_folder(self: &Rc<Self>, dir: &str) {
        self.m.remove_folder(dir, Self::scan_progress());
        self.refresh_settings_dialog();
    }

    pub fn rescan(self: &Rc<Self>) {
        self.m.rescan(Self::scan_progress());
    }

    pub fn scan_progress() -> model::ScanProgress {
        std::sync::Arc::new(|ev| {
            super::shell::post(move |sh| {
                let Some(ui) = sh.ui() else { return };
                let a = ui.global::<App>();
                match ev {
                    model::ScanEvent::Started => a.set_scan_text("Scanning…".into()),
                    model::ScanEvent::Reading(d, t) => {
                        a.set_scan_text(format!("Reading {d} of {t}").into())
                    }
                    model::ScanEvent::Finished(res, cancelled) => {
                        a.set_scan_text("".into());
                        match res {
                            Err(e) if !cancelled => sh.toast(&format!("Scan failed: {e}")),
                            Ok(st) if st.added > 0 || st.removed > 0 => sh.toast(&format!(
                                "Library: {} added, {} removed",
                                st.added, st.removed
                            )),
                            _ => {}
                        }
                        sh.on_data_changed();
                    }
                }
            });
        })
    }

    // ---- the clipboard ----

    pub fn copy_text(self: &Rc<Self>, text: &str, done: &str) {
        if platform::copy_text(text) {
            self.toast(done);
        } else {
            self.toast("No clipboard tool found (install xclip, xsel or wl-clipboard)");
        }
    }
}

/// The order of `n` items after the `moving` ones are moved so that they sit
/// before position `to` (where the dropped line was), keeping their order.
/// None when nothing would change.
pub fn move_items(n: usize, moving: &[usize], to: usize) -> Option<Vec<usize>> {
    let mset: HashSet<usize> = moving.iter().copied().collect();
    let before: Vec<usize> = (0..to.min(n)).filter(|i| !mset.contains(i)).collect();
    let after: Vec<usize> = (to.min(n)..n).filter(|i| !mset.contains(i)).collect();
    let mut order: Vec<usize> = before;
    order.extend(moving.iter().copied());
    order.extend(after);
    if order.iter().copied().eq(0..n) {
        None
    } else {
        Some(order)
    }
}

#[allow(dead_code)]
fn unused(_: Duration, _: settings::Settings, _: &str) {
    let _ = (VIEW_FAVORITES, VIEW_HOME);
}

#[cfg(test)]
mod tests {
    use super::move_items;

    #[test]
    fn moves_rows_to_a_place() {
        assert_eq!(move_items(5, &[0], 3), Some(vec![1, 2, 0, 3, 4]));
        assert_eq!(move_items(5, &[3, 4], 0), Some(vec![3, 4, 0, 1, 2]));
        assert_eq!(move_items(5, &[1, 3], 5), Some(vec![0, 2, 4, 1, 3]));
        assert_eq!(move_items(4, &[1], 1), None);
        assert_eq!(move_items(4, &[1], 2), None);
        assert_eq!(move_items(3, &[0, 1, 2], 3), None);
    }
}
