//! The dialogs: what each shows when it opens, and what its controls do.

use std::rc::Rc;

use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Model as _, ModelRc, SharedString, VecModel};

use super::model::{self, COLUMNS};
use super::platform;
use super::shell::{Confirm, Shell};
use crate::dsp;
use crate::playlist::Playlist;
use crate::settings::{self, Effects};
use crate::smart;
use crate::theme;
use crate::ui::*;
use crate::{core, util};

/// Where the window was.
#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub struct WindowGeometry {
    pub width: f64,
    pub height: f64,
    pub x: i32,
    pub y: i32,
    pub maximized: bool,
}

/// The smart playlist being edited.
pub struct SmartEdit {
    /// "new", or the playlist's ID.
    pub id: String,
    pub existing: Option<Playlist>,
    pub rules: Rc<VecModel<SmartRule>>,
}

fn list(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        v.into_iter().map(SharedString::from).collect::<Vec<_>>(),
    ))
}

fn theme_values() -> (Vec<String>, Vec<String>) {
    let mut labels = vec!["System".to_string(), "Light".into(), "Dark".into()];
    let mut values = vec!["system".to_string(), "light".into(), "dark".into()];
    for t in theme::list() {
        labels.push(t.name);
        values.push(format!("custom:{}", t.id));
    }
    (labels, values)
}

fn color(c: theme::Rgb) -> slint::Color {
    slint::Color::from_rgb_u8(c.0, c.1, c.2)
}

impl Shell {
    // ---- theme ----

    /// Sets the window's theme: "system" follows the desktop, and "custom:<id>"
    /// is a theme file. A theme that fails to load falls back to the desktop's,
    /// with the reason returned.
    pub fn apply_theme(&self, name: &str) -> Result<(), String> {
        let Some(ui) = self.ui() else { return Ok(()) };
        let t = ui.global::<Theme>();
        let pal = ui.global::<Palette>();
        let mut err = None;
        let mut mode = match name {
            "light" => 1,
            "dark" => 2,
            _ => 0,
        };
        let mut resolved = None;
        if let Some(id) = name.strip_prefix("custom:") {
            match theme::load(id) {
                Ok(c) => {
                    mode = 3;
                    resolved = Some(c.resolve());
                }
                Err(e) => err = Some(e),
            }
        }
        if let Some(r) = &resolved {
            t.set_custom_dark(r.dark);
            t.set_c_background(color(r.background));
            t.set_c_surface(color(r.surface));
            t.set_c_hover(color(r.hover));
            t.set_c_border(color(r.border));
            t.set_c_text(color(r.text));
            t.set_c_muted(color(r.muted));
            t.set_c_accent(color(r.accent));
            t.set_c_accent_text(color(r.accent_text));
            t.set_c_danger(color(r.danger));
            t.set_c_selection(color(r.selection));
            t.set_c_sidebar(color(r.sidebar));
            t.set_c_chart(color(r.chart));
            t.set_c_lyric_line(color(r.lyric_line));
            t.set_c_lyric_word(color(r.lyric_word));
            t.set_c_lyric_text(color(r.lyric_text));
            t.set_c_scrim(
                r.scrim
                    .map(|(c, a)| slint::Color::from_argb_u8(a, c.0, c.1, c.2))
                    .unwrap_or(slint::Color::from_argb_u8(0x66, 0, 0, 0)),
            );
            ui.global::<App>().set_sidebar_rem(
                r.sidebar_width
                    .map(|w| (w / 16.0) as f32)
                    .unwrap_or_else(|| self.saved_sidebar_rem()),
            );
        } else {
            ui.global::<App>().set_sidebar_rem(self.saved_sidebar_rem());
        }
        t.set_mode(mode);
        // The standard widgets (scroll bars) follow the scheme too.
        pal.set_color_scheme(match (mode, resolved.as_ref()) {
            (1, _) => slint::language::ColorScheme::Light,
            (2, _) => slint::language::ColorScheme::Dark,
            (3, Some(r)) => {
                if r.dark {
                    slint::language::ColorScheme::Dark
                } else {
                    slint::language::ColorScheme::Light
                }
            }
            _ => slint::language::ColorScheme::Unknown,
        });
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    pub fn saved_sidebar_rem(&self) -> f32 {
        let w = self.m.set.get().ui.sidebar_width;
        if (160.0..=420.0).contains(&w) {
            (w / 16.0) as f32
        } else {
            14.5
        }
    }

    // ---- the dialogs open ----

    pub fn open_name_dialog(self: &Rc<Self>, mode: i32, text: &str) {
        let Some(ui) = self.ui() else { return };
        let d = ui.global::<NameDlg>();
        d.set_mode(mode);
        d.set_text(text.into());
        d.set_open(true);
    }

    pub fn open_about(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let built_in = crate::builtin::EXTENSIONS.len();
        let info = if core::load().is_ok() {
            format!(
                "Built-in decoders ({built_in} file types) and mozvox-core {} ({} formats, {})",
                core::version(),
                core::formats().len(),
                core::path()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_default()
            )
        } else {
            format!(
                "Built-in decoders only ({built_in} file types). Put the mozvox-core library next to mozvox for more formats."
            )
        };
        let d = ui.global::<AboutDlg>();
        d.set_version(env!("MOZVOX_VERSION").into());
        d.set_core_info(info.into());
        d.set_open(true);
    }

    /// Asks before wiping everything; `last` is the second, final question.
    pub fn ask_clear_data(self: &Rc<Self>, last: bool) {
        let Some(ui) = self.ui() else { return };
        let c = ui.global::<ConfirmDlg>();
        if last {
            self.st.borrow_mut().confirm = Some(Confirm::ClearDataLast);
            c.set_title("Really clear all mozvox data?".into());
            c.set_message(
                "Last chance: the library, playlists, favorites, history, statistics, queue and settings are deleted for good, and mozvox closes. Your music files are not touched."
                    .into(),
            );
            c.set_ok_text("Delete everything".into());
        } else {
            self.st.borrow_mut().confirm = Some(Confirm::ClearData);
            c.set_title("Clear all mozvox data?".into());
            c.set_message(
                "This removes the library index, playlists, favorites, history, statistics, queue and settings. Your music files stay on your disk."
                    .into(),
            );
            c.set_ok_text("Continue…".into());
        }
        c.set_open(true);
    }

    /// Deletes the app's data and leaves at once, so that nothing is saved back.
    fn clear_data(self: &Rc<Self>) {
        self.m.db.close(); // Windows does not delete open files
        match crate::dirs::wipe() {
            Ok(()) => {
                #[cfg(unix)]
                unsafe {
                    libc::_exit(0)
                }
                #[cfg(not(unix))]
                std::process::exit(0)
            }
            Err(e) => self.toast(&format!("Could not clear the data: {e}")),
        }
    }

    pub fn open_settings(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        ui.global::<SoundDlg>().set_open(false);
        self.refresh_settings_dialog();
        ui.global::<SettingsDlg>().set_open(true);
    }

    pub fn refresh_settings_dialog(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let s = self.m.set.get();
        let d = ui.global::<SettingsDlg>();
        let (labels, values) = theme_values();
        d.set_theme_index(values.iter().position(|v| *v == s.ui.theme).unwrap_or(0) as i32);
        d.set_theme_names(list(labels));
        d.set_scale_pct((s.ui.scale * 100.0) as f32);
        d.set_show_header(!s.ui.hide_header);
        d.set_column_names(list(COLUMNS.iter().map(|c| c.1.to_string()).collect()));
        d.set_column_index(COLUMNS.iter().position(|c| c.0 == s.ui.column).unwrap_or(0) as i32);
        d.set_folders(list(s.library.folders.clone()));
        d.set_restore_state(s.restore_state);
        d.set_gapless(s.gapless);
        d.set_previous_index(if s.previous == "restart" { 1 } else { 0 });
        d.set_notifications(s.ui.notifications);
        d.set_tray(s.ui.tray);
        d.set_desktop_entry(s.ui.desktop_entry);
        d.set_remember_searches(s.ui.remember_searches);
        d.set_soundfont(s.core.soundfont.into());
        d.set_psf_bios(s.core.psf_bios.into());
        d.set_rhythm_rom(s.core.rhythm_rom.into());
    }

    pub fn open_sound(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        ui.global::<SettingsDlg>().set_open(false);
        let s = self.m.set.get();
        let fx = &s.effects;
        let d = ui.global::<SoundDlg>();
        let mut names: Vec<String> = dsp::PRESETS.iter().map(|p| p.name.to_string()).collect();
        names.push("Custom".into());
        d.set_presets(list(names.clone()));
        d.set_preset(if fx.eq_preset == settings::CUSTOM_EQ {
            (names.len() - 1) as i32
        } else {
            names.iter().position(|n| *n == fx.eq_preset).unwrap_or(0) as i32
        });
        d.set_enabled(fx.enabled);
        d.set_mono(fx.mono);
        d.set_normalize(
            ["off", "track", "album", "loudness"]
                .iter()
                .position(|n| *n == fx.normalize)
                .unwrap_or(0) as i32,
        );
        d.set_boost(s.volume_boost);
        d.set_bass(fx.bass as f32);
        d.set_bass_freq(fx.bass_freq as f32);
        d.set_treble(fx.treble as f32);
        d.set_treble_mode(if fx.treble_mode == "ozone" { 1 } else { 0 });
        d.set_eq(fx.eq);
        let g = fx.eq_gains();
        d.set_bands(ModelRc::new(VecModel::from(
            g.iter().map(|v| *v as f32).collect::<Vec<_>>(),
        )));
        d.set_tab(0);
        d.set_open(true);
    }

    /// Allows the volume bar to go up to 200% (or not).
    fn set_boost(self: &Rc<Self>, ui: &MainWindow, on: bool) {
        ui.global::<SoundDlg>().set_boost(on);
        self.m.set.update(|s| s.volume_boost = on);
        let a = ui.global::<App>();
        a.set_volume_max(if on { 2.0 } else { 1.0 });
        if !on && a.get_volume() > 1.0 {
            self.set_volume(1.0);
        }
    }

    /// Reads the sound dialog's controls into effects, applies and saves them.
    fn apply_sound(&self, ui: &MainWindow) {
        let d = ui.global::<SoundDlg>();
        let n_presets = dsp::PRESETS.len();
        let preset = d.get_preset() as usize;
        let mut custom = [0.0; 10];
        for (i, v) in d.get_bands().iter().take(10).enumerate() {
            custom[i] = (v as f64 * 2.0).round() / 2.0;
        }
        let fx = Effects {
            enabled: d.get_enabled(),
            mono: d.get_mono(),
            normalize: ["off", "track", "album", "loudness"][(d.get_normalize() as usize).min(3)]
                .into(),
            bass: d.get_bass() as f64,
            bass_freq: d.get_bass_freq().round() as i64,
            treble: d.get_treble() as f64,
            treble_mode: if d.get_treble_mode() == 1 {
                "ozone".into()
            } else {
                "natural".into()
            },
            eq: d.get_eq(),
            eq_preset: if preset < n_presets {
                dsp::PRESETS[preset].name.into()
            } else {
                settings::CUSTOM_EQ.into()
            },
            eq_custom: custom,
        };
        self.m.set_effects(fx.clone());
        ui.global::<App>().set_fx_on(fx.any_on());
    }

    pub fn show_info(self: &Rc<Self>, path: &str) {
        let path = path.to_string();
        crate::crash::spawn("details", move || {
            let mut rows: Vec<(String, String)> = vec![("File".into(), path.clone())];
            if let Ok(md) = std::fs::metadata(&path) {
                rows.push(("Size".into(), format!("{:.2} MB", md.len() as f64 / 1e6)));
            }
            let mut lyrics = String::new();
            match crate::player::Player::open(std::path::Path::new(&path)) {
                Ok(p) => {
                    let meta = p.metadata();
                    let mut keys: Vec<&String> = meta.keys().collect();
                    keys.sort();
                    for k in keys {
                        rows.push((k.clone(), meta[k].clone()));
                    }
                    let d = p.duration_ms();
                    if d > 0 {
                        rows.push((
                            "duration".into(),
                            util::clock(std::time::Duration::from_millis(d as u64)),
                        ));
                    }
                    let n = p.subsong_count();
                    if n > 1 {
                        rows.push(("subsongs".into(), n.to_string()));
                    }
                    for c in p.chapters() {
                        rows.push((
                            "chapter".into(),
                            format!(
                                "{}  {}",
                                util::clock(std::time::Duration::from_millis(
                                    c.start_ms.max(0) as u64
                                )),
                                c.title
                            ),
                        ));
                    }
                    lyrics = p.lyrics();
                }
                Err(e) => rows.push(("error".into(), e)),
            }
            super::shell::post(move |sh| {
                let Some(ui) = sh.ui() else { return };
                let d = ui.global::<InfoDlg>();
                d.set_rows(ModelRc::new(VecModel::from(
                    rows.into_iter()
                        .map(|(k, v)| KeyValue {
                            key: k.into(),
                            value: v.into(),
                        })
                        .collect::<Vec<_>>(),
                )));
                d.set_lyrics(lyrics.into());
                sh.st.borrow_mut().rename_id = path;
                d.set_open(true);
            });
        });
    }

    // ---- smart playlists ----

    /// Opens the smart playlist editor on "new", or on a playlist's ID.
    pub fn open_smart(self: &Rc<Self>, id: &str) {
        let Some(ui) = self.ui() else { return };
        let mut existing = None;
        let mut q = (smart::PRESETS[0].query)();
        let mut name = String::new();
        if id != "new" {
            if let Ok(pl) = self.m.lists.get(id) {
                if let Some(sq) = pl.smart.clone() {
                    q = sq;
                    name = pl.name.clone();
                    existing = Some(pl);
                }
            }
        }
        let rules = Rc::new(VecModel::<SmartRule>::default());
        let d = ui.global::<SmartDlg>();
        d.set_name(name.into());
        let mut presets = vec!["Start from…".to_string()];
        presets.extend(smart::PRESETS.iter().map(|p| p.name.to_string()));
        d.set_presets(list(presets));
        d.set_preset(0);
        d.set_field_labels(list(
            smart::FIELDS.iter().map(|f| f.label.to_string()).collect(),
        ));
        d.set_rules(ModelRc::from(rules.clone()));
        self.st.borrow_mut().edit_smart = Some(SmartEdit {
            id: id.into(),
            existing,
            rules,
        });
        self.load_smart_query(&q);
        d.set_open(true);
    }

    fn load_smart_query(&self, q: &smart::Query) {
        let Some(ui) = self.ui() else { return };
        let d = ui.global::<SmartDlg>();
        if let Some(e) = &self.st.borrow().edit_smart {
            let rows: Vec<SmartRule> = q
                .rules
                .iter()
                .map(|r| {
                    let fi = smart::info(r.field);
                    let f = smart::FIELDS
                        .iter()
                        .position(|x| x.field == r.field)
                        .unwrap_or(0);
                    let o = smart::ops(fi.kind)
                        .iter()
                        .position(|x| x.op == r.op)
                        .unwrap_or(0);
                    SmartRule {
                        field: f as i32,
                        op: o as i32,
                        value: r.value.as_str().into(),
                    }
                })
                .collect();
            e.rules.set_vec(rows);
        }
        d.set_match_any(q.match_any);
        d.set_desc(q.desc);
        d.set_limit(q.limit.to_string().into());
        d.set_sort_field(
            q.sort
                .and_then(|s| smart::FIELDS.iter().position(|x| x.field == s))
                .unwrap_or(0) as i32,
        );
        self.update_smart_summary();
    }

    /// The query the editor describes.
    fn smart_query(&self, ui: &MainWindow) -> smart::Query {
        let d = ui.global::<SmartDlg>();
        let mut q = smart::Query {
            match_any: d.get_match_any(),
            desc: d.get_desc(),
            sort: smart::FIELDS
                .get(d.get_sort_field() as usize)
                .map(|f| f.field),
            limit: d.get_limit().trim().parse().unwrap_or(0),
            rules: vec![],
        };
        if let Some(e) = &self.st.borrow().edit_smart {
            for r in e.rules.iter() {
                let Some(fi) = smart::FIELDS.get(r.field as usize) else {
                    continue;
                };
                let ops = smart::ops(fi.kind);
                let op = ops.get(r.op as usize).unwrap_or(&ops[0]).op;
                q.rules.push(smart::Rule {
                    field: fi.field,
                    op,
                    value: r.value.trim().to_string(),
                });
            }
        }
        q
    }

    pub fn update_smart_summary(&self) {
        let Some(ui) = self.ui() else { return };
        let q = self.smart_query(&ui);
        let text = match q.validate() {
            Err(e) => e,
            Ok(()) => format!(
                "{} tracks match",
                smart::evaluate(
                    &q,
                    &self.m.lib.tracks(),
                    &|p| self.m.stats.track(p),
                    util::unix_now()
                )
                .len()
            ),
        };
        ui.global::<SmartDlg>().set_summary(text.into());
    }

    fn save_smart(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let q = self.smart_query(&ui);
        if let Err(e) = q.validate() {
            self.toast(&e);
            return;
        }
        let title = ui.global::<SmartDlg>().get_name().trim().to_string();
        if title.is_empty() {
            self.toast("Give the playlist a name");
            return;
        }
        let Some(edit) = self.st.borrow_mut().edit_smart.take() else {
            return;
        };
        let before = edit.existing.clone();
        let mut pl = match edit.existing {
            Some(p) => p,
            None => match self.m.create_playlist(&title, &[]) {
                Some(p) => p,
                None => {
                    self.toast("Could not make the playlist");
                    return;
                }
            },
        };
        pl.name = title;
        pl.smart = Some(q);
        if let Err(e) = self.m.save_playlist_edit(before.as_ref(), &mut pl) {
            self.toast(&e);
            return;
        }
        ui.global::<SmartDlg>().set_open(false);
        self.reload_playlists();
        self.m.bump();
        self.set_view(&format!("{}{}", model::PL_PREFIX, pl.id));
    }

    // ---- lyrics ----

    pub fn copy_lyrics(self: &Rc<Self>) {
        let text = self.st.borrow().lyrics.as_ref().map(|l| l.text());
        if let Some(t) = text {
            self.copy_text(&t, "Lyrics copied");
        }
    }

    pub fn save_lyrics(self: &Rc<Self>) {
        let (lyrics, name) = {
            let st = self.st.borrow();
            let Some(l) = st.lyrics.clone() else { return };
            let name = st
                .now
                .as_ref()
                .map(|n| {
                    if n.title.is_empty() {
                        util::base_name(&n.path)
                    } else {
                        n.title.clone()
                    }
                })
                .unwrap_or_default();
            (l, name)
        };
        crate::crash::spawn("save lyrics", move || {
            // The formats the lyrics can be saved in, the best for them first: timings can only go to the formats that have them.
            let mut formats: Vec<(&str, &str)> = vec![];
            if lyrics.synced {
                formats.push(("LRC", "lrc"));
                if lyrics.has_words() {
                    formats.push(("Enhanced LRC (words)", "elrc"));
                }
                formats.push(("SubRip subtitles", "srt"));
            }
            formats.push(("Plain text", "txt"));
            let home = crate::dirs::home().unwrap_or_default();
            let filters: Vec<platform::Filter> = formats
                .iter()
                .map(|(n, e)| platform::Filter {
                    name: n,
                    exts: std::slice::from_ref(e),
                })
                .collect();
            let Some(dst) = platform::save_file(
                "Save the lyrics",
                &home.join(format!("{name}.{}", formats[0].1)),
                &filters,
            ) else {
                return;
            };
            let ext = util::ext_of(&dst);
            let (dst, ext) = if formats.iter().any(|f| f.1 == ext) {
                (dst, ext)
            } else {
                (format!("{dst}.{}", formats[0].1), formats[0].1.to_string())
            };
            let text = match ext.as_str() {
                "lrc" => lyrics.lrc(),
                "elrc" => lyrics.elrc(),
                "srt" => lyrics.srt(),
                _ => lyrics.text(),
            };
            let res = std::fs::write(&dst, text);
            super::shell::post(move |sh| match res {
                Ok(()) => sh.toast(&format!("Saved {}", util::base_name(&dst))),
                Err(e) => sh.toast(&e.to_string()),
            });
        });
    }

    // ---- the cover ----

    fn save_cover(self: &Rc<Self>) {
        let Some(raw) = self
            .st
            .borrow()
            .now
            .as_ref()
            .and_then(|n| n.cover_raw.clone())
        else {
            return;
        };
        crate::crash::spawn("save cover", move || {
            let ext = if raw.len() > 4 && &raw[1..4] == b"PNG" {
                "png"
            } else {
                "jpg"
            };
            let home = crate::dirs::home().unwrap_or_default();
            let Some(dst) =
                platform::save_file("Save the cover", &home.join(format!("cover.{ext}")), &[])
            else {
                return;
            };
            if let Err(e) = std::fs::write(&dst, &*raw) {
                super::shell::post(move |sh| sh.toast(&e.to_string()));
            }
        });
    }

    fn copy_cover(self: &Rc<Self>) {
        let Some(raw) = self
            .st
            .borrow()
            .now
            .as_ref()
            .and_then(|n| n.cover_raw.clone())
        else {
            return;
        };
        let Some(img) = super::covers::decode(&raw) else {
            self.toast("Cannot read the picture");
            return;
        };
        let mut buf = Vec::new();
        if img
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .is_err()
        {
            self.toast("Cannot read the picture");
            return;
        }
        if platform::copy_png(&buf) {
            self.toast("Cover copied");
        } else {
            self.toast("No clipboard tool found (install xclip or wl-clipboard)");
        }
    }

    // ---- the callbacks ----

    pub fn wire_dialogs(self: &Rc<Self>, ui: &MainWindow) {
        let l = ui.global::<Logic>();
        let sh = self.clone();
        l.on_dlg_action(move |a| sh.dlg_action(a.as_str()));
        let sh = self.clone();
        l.on_dlg_bool(move |k, v| sh.dlg_bool(k.as_str(), v));
        let sh = self.clone();
        l.on_dlg_int(move |k, v| sh.dlg_int(k.as_str(), v));
        let sh = self.clone();
        l.on_dlg_float(move |k, v| sh.dlg_float(k.as_str(), v as f64));
        let sh = self.clone();
        l.on_dlg_text(move |k, v| sh.dlg_text(k.as_str(), v.as_str()));
        let sh = self.clone();
        l.on_dlg_band(move |i, v| sh.dlg_band(i as usize, v as f64));
        let sh = self.clone();
        l.on_dlg_rule(move |i, what, n, text| {
            sh.dlg_rule(i as usize, what.as_str(), n, text.as_str())
        });
        ui.global::<Dlg>().on_smart_op_labels(|f| {
            let kind = smart::FIELDS
                .get(f as usize)
                .map(|x| x.kind)
                .unwrap_or(smart::Kind::Text);
            list(
                smart::ops(kind)
                    .iter()
                    .map(|o| o.label.to_string())
                    .collect(),
            )
        });
    }

    fn dlg_action(self: &Rc<Self>, action: &str) {
        let Some(ui) = self.ui() else { return };
        match action {
            "name-cancel" => {
                ui.global::<NameDlg>().set_open(false);
                self.st.borrow_mut().pending_tracks.clear();
            }
            "name-ok" => {
                let d = ui.global::<NameDlg>();
                let name = d.get_text().trim().to_string();
                if name.is_empty() {
                    return;
                }
                d.set_open(false);
                if d.get_mode() == 0 {
                    let tracks = std::mem::take(&mut self.st.borrow_mut().pending_tracks);
                    self.create_playlist(&name, &tracks);
                } else {
                    let id = self.st.borrow().rename_id.clone();
                    if self.m.rename_playlist(&id, &name).is_ok() {
                        self.reload_playlists();
                    }
                }
            }
            "name-import" => {
                ui.global::<NameDlg>().set_open(false);
                self.import_playlist();
            }
            "name-smart" => {
                ui.global::<NameDlg>().set_open(false);
                self.open_smart("new");
            }
            "confirm-cancel" => {
                ui.global::<ConfirmDlg>().set_open(false);
                self.st.borrow_mut().confirm = None;
            }
            "confirm-ok" => {
                ui.global::<ConfirmDlg>().set_open(false);
                // Take it first: the borrow must end before the handlers borrow again.
                let confirm = self.st.borrow_mut().confirm.take();
                match confirm {
                    Some(Confirm::DeletePlaylist(id)) => self.remove_playlist(&id),
                    Some(Confirm::RemoveFolder(f)) => self.remove_folder(&f),
                    Some(Confirm::ClearData) => self.ask_clear_data(true),
                    Some(Confirm::ClearDataLast) => self.clear_data(),
                    Some(Confirm::ClearSearches) => self.clear_searches(),
                    None => {}
                }
            }
            "cover-save" => self.save_cover(),
            "cover-copy" => self.copy_cover(),
            "info-copy-path" => {
                let p = self.st.borrow().rename_id.clone();
                self.copy_text(&p, "Path copied");
            }
            "open-about" => {
                ui.global::<SettingsDlg>().set_open(false);
                self.open_about();
            }
            "open-sound" => self.open_sound(),
            "add-folder" => self.choose_folder(),
            "open-help" => self.open_help(),
            "picker-accept" => self.picker_pick(None),
            "clear-data" => self.ask_clear_data(false),
            "clear-searches" => self.ask_clear_searches(),
            "export-choose" => {
                crate::crash::spawn("folder dialog", move || {
                    if let Some(f) = platform::pick_folder("Convert to", None) {
                        super::shell::post(move |sh| {
                            if let Some(ui) = sh.ui() {
                                ui.global::<ExportDlg>().set_folder(f.into());
                            }
                        });
                    }
                });
            }
            "export-run" => self.run_export(),
            "smart-cancel" => {
                ui.global::<SmartDlg>().set_open(false);
                self.st.borrow_mut().edit_smart = None;
            }
            "smart-save" => self.save_smart(),
            "smart-add-rule" => {
                if let Some(e) = &self.st.borrow().edit_smart {
                    e.rules.push(SmartRule {
                        field: 0,
                        op: 0,
                        value: "".into(),
                    });
                }
                self.update_smart_summary();
            }
            "fx-reset" => {
                let d = ui.global::<SoundDlg>();
                d.set_enabled(false);
                d.set_mono(false);
                d.set_normalize(0);
                d.set_bass(0.0);
                d.set_bass_freq(76.0);
                d.set_treble(0.0);
                d.set_treble_mode(0);
                d.set_eq(false);
                d.set_preset(0);
                d.set_bands(ModelRc::new(VecModel::from(vec![0f32; 10])));
                self.set_boost(&ui, false);
                self.apply_sound(&ui);
            }
            a if a.starts_with("browse:") => {
                let key = a["browse:".len()..].to_string();
                let (title, exts): (&str, &[&str]) = match key.as_str() {
                    "soundfont" => ("MIDI SoundFont", &["sf2", "sf3", "dls", "gig", "sfz"]),
                    "psf-bios" => ("PlayStation BIOS", &["*"]),
                    _ => ("PC-98 drum ROM", &["bin", "rom"]),
                };
                crate::crash::spawn("file dialog", move || {
                    if let Some(f) = platform::pick_file(
                        title,
                        Some(&platform::Filter {
                            name: "Files",
                            exts,
                        }),
                    ) {
                        super::shell::post(move |sh| {
                            if let Some(ui) = sh.ui() {
                                let d = ui.global::<SettingsDlg>();
                                match key.as_str() {
                                    "soundfont" => d.set_soundfont(f.as_str().into()),
                                    "psf-bios" => d.set_psf_bios(f.as_str().into()),
                                    _ => d.set_rhythm_rom(f.as_str().into()),
                                }
                            }
                            sh.dlg_text(&key, &f);
                        });
                    }
                });
            }
            _ => {}
        }
    }

    fn dlg_bool(self: &Rc<Self>, key: &str, on: bool) {
        let Some(ui) = self.ui() else { return };
        let d = ui.global::<SoundDlg>();
        match key {
            "show-header" => {
                ui.global::<App>().set_hide_header(!on);
                self.m.set.update(|s| s.ui.hide_header = !on);
            }
            "restore-state" => self.m.set.update(|s| s.restore_state = on),
            "gapless" => {
                self.m.eng.set_gapless(on);
                self.m.set.update(|s| s.gapless = on);
            }
            "lyrics-follow" => {
                ui.global::<App>().set_lyrics_follow(on);
                self.m.set.update(|s| s.ui.lyrics_follow = on);
            }
            "notifications" => self.m.set.update(|s| s.ui.notifications = on),
            "remember-searches" => {
                self.m.set.update(|s| s.ui.remember_searches = on);
                // Not keeping them means not having kept them.
                if !on {
                    self.forget_picker_history();
                }
            }
            "tray" => {
                self.m.set.update(|s| s.ui.tray = on);
                self.set_tray_shown(on);
            }
            "desktop-entry" => {
                self.m.set.update(|s| s.ui.desktop_entry = on);
                if on {
                    self.install_desktop();
                } else {
                    let _ = crate::desktop::uninstall();
                }
            }
            "fx-enabled" => {
                d.set_enabled(on);
                self.apply_sound(&ui);
            }
            "fx-mono" => {
                d.set_mono(on);
                self.apply_sound(&ui);
            }
            "fx-eq" => {
                d.set_eq(on);
                self.apply_sound(&ui);
            }
            "boost" => self.set_boost(&ui, on),
            "smart-match-any" => {
                ui.global::<SmartDlg>().set_match_any(on);
                self.update_smart_summary();
            }
            "smart-desc" => {
                ui.global::<SmartDlg>().set_desc(on);
                self.update_smart_summary();
            }
            _ => {}
        }
    }

    fn dlg_int(self: &Rc<Self>, key: &str, i: i32) {
        let Some(ui) = self.ui() else { return };
        let d = ui.global::<SoundDlg>();
        match key {
            "picker-move" => self.picker_move(i),
            "picker-pick" => self.picker_pick(usize::try_from(i).ok()),
            "theme" => {
                let (_, values) = theme_values();
                if let Some(v) = values.get(i as usize) {
                    if let Err(e) = self.apply_theme(v) {
                        self.toast(&e);
                    }
                    self.m.set.update(|s| s.ui.theme = v.clone());
                }
            }
            "column" => {
                if let Some(c) = COLUMNS.get(i as usize) {
                    self.st.borrow_mut().column = c.0.into();
                    self.m.set.update(|s| s.ui.column = c.0.into());
                    self.apply_view_state();
                    self.refresh_rows_text();
                }
            }
            "remove-folder" => {
                let folders = self.m.set.get().library.folders;
                if let Some(f) = folders.get(i as usize) {
                    self.st.borrow_mut().confirm = Some(Confirm::RemoveFolder(f.clone()));
                    let c = ui.global::<ConfirmDlg>();
                    c.set_title("Remove this folder from the library?".into());
                    c.set_message(format!("{f}\n\nIts songs leave the library. The files stay on your disk, and your playlists and favorites keep them.").into());
                    c.set_ok_text("Remove".into());
                    c.set_open(true);
                }
            }
            "fx-normalize" => {
                d.set_normalize(i);
                self.apply_sound(&ui);
            }
            "fx-treble-mode" => {
                d.set_treble_mode(i);
                self.apply_sound(&ui);
            }
            "fx-preset" => {
                d.set_preset(i);
                if let Some(p) = dsp::PRESETS.get(i as usize) {
                    d.set_bands(ModelRc::new(VecModel::from(
                        p.gains.iter().map(|v| *v as f32).collect::<Vec<_>>(),
                    )));
                    // Choosing a curve means to hear it.
                    if p.gains.iter().any(|g| *g != 0.0) {
                        d.set_enabled(true);
                        d.set_eq(true);
                    }
                }
                self.apply_sound(&ui);
            }
            "smart-preset" => {
                if i > 0 {
                    if let Some(p) = smart::PRESETS.get(i as usize - 1) {
                        self.load_smart_query(&(p.query)());
                        // An empty name, or one a preset gave, follows the preset.
                        let sd = ui.global::<SmartDlg>();
                        let cur = sd.get_name();
                        if cur.is_empty() || smart::preset(cur.as_str()).is_some() {
                            sd.set_name(p.name.into());
                        }
                    }
                }
                ui.global::<SmartDlg>().set_preset(i);
            }
            "previous" => {
                let restart = i == 1;
                self.m.eng.set_previous_restarts(restart);
                self.m
                    .set
                    .update(|s| s.previous = if restart { "restart" } else { "previous" }.into());
            }
            "smart-sort" => {
                ui.global::<SmartDlg>().set_sort_field(i);
                self.update_smart_summary();
            }
            _ => {}
        }
    }

    fn dlg_float(self: &Rc<Self>, key: &str, v: f64) {
        let Some(ui) = self.ui() else { return };
        let d = ui.global::<SoundDlg>();
        match key {
            "scale" => {
                ui.global::<SettingsDlg>().set_scale_pct(v as f32);
                ui.global::<App>().set_zoom((v / 100.0) as f32);
                self.m.set.update(|s| s.ui.scale = v / 100.0);
            }
            "fx-bass" => {
                d.set_bass(((v * 100.0).round() / 100.0) as f32);
                // Tone controls turn the effects on as they are moved from zero.
                if v > 0.0 && !d.get_enabled() {
                    d.set_enabled(true);
                }
                self.apply_sound(&ui);
            }
            "fx-bass-freq" => {
                d.set_bass_freq(v.round() as f32);
                self.apply_sound(&ui);
            }
            "fx-treble" => {
                d.set_treble(((v * 100.0).round() / 100.0) as f32);
                if v > 0.0 && !d.get_enabled() {
                    d.set_enabled(true);
                }
                self.apply_sound(&ui);
            }
            _ => {}
        }
    }

    fn dlg_text(self: &Rc<Self>, key: &str, text: &str) {
        let Some(ui) = self.ui() else { return };
        match key {
            "picker-query" => self.picker_query(text),
            "soundfont" | "psf-bios" | "rhythm-rom" => {
                let res = match key {
                    "soundfont" => core::set_soundfont(text),
                    "psf-bios" => core::set_psf_bios(text),
                    _ => core::set_rhythm_rom(text),
                };
                if let Err(e) = res {
                    self.toast(&e);
                    return;
                }
                let t = text.to_string();
                self.m.set.update(|s| match key {
                    "soundfont" => s.core.soundfont = t,
                    "psf-bios" => s.core.psf_bios = t,
                    _ => s.core.rhythm_rom = t,
                });
            }
            "smart-limit" => {
                ui.global::<SmartDlg>().set_limit(text.into());
                self.update_smart_summary();
            }
            _ => {}
        }
    }

    fn dlg_band(self: &Rc<Self>, i: usize, v: f64) {
        let Some(ui) = self.ui() else { return };
        let d = ui.global::<SoundDlg>();
        let mut bands: Vec<f32> = d.get_bands().iter().collect();
        if i >= bands.len() {
            return;
        }
        bands[i] = ((v * 2.0).round() / 2.0) as f32;
        let g: Vec<f64> = bands.iter().map(|b| *b as f64).collect();
        d.set_bands(ModelRc::new(VecModel::from(bands)));
        // Moving a fader makes the curve custom, and means to hear it.
        let preset = d.get_preset() as usize;
        if preset < dsp::PRESETS.len()
            && dsp::PRESETS[preset]
                .gains
                .iter()
                .zip(&g)
                .any(|(a, b)| a != b)
        {
            d.set_preset(dsp::PRESETS.len() as i32);
        }
        if g.iter().any(|x| *x != 0.0) {
            d.set_enabled(true);
            d.set_eq(true);
        }
        self.apply_sound(&ui);
    }

    fn dlg_rule(self: &Rc<Self>, i: usize, what: &str, n: i32, text: &str) {
        {
            let st = self.st.borrow();
            let Some(e) = &st.edit_smart else { return };
            let Some(mut r) = e.rules.row_data(i) else {
                return;
            };
            match what {
                "field" => {
                    r.field = n;
                    // The operators depend on the field: a kind that does not have this one starts over.
                    r.op = 0;
                    e.rules.set_row_data(i, r);
                }
                "op" => {
                    r.op = n;
                    e.rules.set_row_data(i, r);
                }
                "value" => {
                    // Not pushed back: the field keeps what the user typed.
                    r.value = text.into();
                    e.rules.set_row_data(i, r);
                }
                "remove" => {
                    e.rules.remove(i);
                }
                _ => {}
            }
        }
        self.update_smart_summary();
    }

    /// The extra column changed: its text is written again in every row.
    pub fn refresh_rows_text(self: &Rc<Self>) {
        let rows = self.st.borrow().rows.clone();
        for i in 0..rows.len() {
            self.refresh_row(i);
        }
        self.refresh_list();
    }
}
