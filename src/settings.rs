//! The user's preferences (a JSON file in the config folder). The file is
//! `~/.config/mozvox/settings.json`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::dsp;

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Export {
    pub dir: String,
    pub replace: bool,
    /// best, high, small or cbr320
    pub quality: String,
}

impl Default for Export {
    fn default() -> Self {
        Export {
            dir: String::new(),
            replace: false,
            quality: "high".into(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct Library {
    pub folders: Vec<String>,
}

/// The files some formats need (see mozvox-core's API).
#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct CoreFiles {
    /// MIDI
    pub soundfont: String,
    /// PlayStation
    pub psf_bios: String,
    /// PC-98
    pub rhythm_rom: String,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Ui {
    /// system, light, dark, or custom:<id>
    pub theme: String,
    /// The lists' extra column.
    pub column: String,
    pub sidebar_collapsed: bool,
    pub lyrics_follow: bool,
    pub notifications: bool,
    pub library_sort: String,
    /// Interface size, 0.5 to 3.
    pub scale: f64,
    pub desktop_entry: bool,
    /// The expanded sidebar, dragged by the user (0: the default).
    pub sidebar_width: f64,
    /// The lyrics sidebar, dragged by the user (0: the default).
    pub lyrics_width: f64,
    pub tray: bool,
    /// No column header above the track lists.
    pub hide_header: bool,
    /// Keep what was searched for, to offer it again.
    pub remember_searches: bool,
}

impl Default for Ui {
    fn default() -> Self {
        Ui {
            theme: "system".into(),
            column: "format".into(),
            sidebar_collapsed: false,
            lyrics_follow: true,
            notifications: true,
            library_sort: String::new(),
            scale: 1.0,
            desktop_entry: true,
            sidebar_width: 0.0,
            lyrics_width: 0.0,
            tray: true,
            hide_header: true,
            remember_searches: true,
        }
    }
}

/// Normalization modes (`Effects::normalize`).
pub const NORMALIZE_OFF: &str = "off";
pub const NORMALIZE_TRACK: &str = "track";
pub const NORMALIZE_ALBUM: &str = "album";
pub const NORMALIZE_LOUDNESS: &str = "loudness";

/// The loudness normalization aims at: ReplayGain's reference level.
pub const NORMALIZE_TARGET: f64 = -18.0;

/// `eq_preset` for the user's own curve.
pub const CUSTOM_EQ: &str = "custom";

/// The sound effects (see the `dsp` module).
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(default)]
pub struct Effects {
    pub enabled: bool,
    /// Mix the channels; applies whether or not `enabled` is set.
    pub mono: bool,
    /// Evens out loudness between tracks, whether or not `enabled` is set:
    /// "off", "track" or "album" (ReplayGain tags, else the measured loudness),
    /// or "loudness" (always measured).
    pub normalize: String,
    /// The bass boost amount, 0..1, below `bass_freq` Hz.
    pub bass: f64,
    pub bass_freq: i64,
    /// The clarity amount, 0..1; `treble_mode` "natural" or "ozone".
    pub treble: f64,
    pub treble_mode: String,
    /// The equalizer is on with `eq_preset` (a preset name) or, for "custom",
    /// the `eq_custom` gains in dB.
    pub eq: bool,
    pub eq_preset: String,
    pub eq_custom: [f64; 10],
}

impl Default for Effects {
    fn default() -> Self {
        Effects {
            enabled: false,
            mono: false,
            normalize: NORMALIZE_OFF.into(),
            bass: 0.0,
            bass_freq: 76,
            treble: 0.0,
            treble_mode: "natural".into(),
            eq: false,
            eq_preset: "Flat".into(),
            eq_custom: [0.0; 10],
        }
    }
}

impl Effects {
    /// Puts out-of-range values right.
    pub fn validate(&mut self) {
        self.bass = (self.bass.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        self.treble = (self.treble.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        if !(30..=300).contains(&self.bass_freq) {
            self.bass_freq = 76;
        }
        if ![NORMALIZE_TRACK, NORMALIZE_ALBUM, NORMALIZE_LOUDNESS]
            .contains(&self.normalize.as_str())
        {
            self.normalize = NORMALIZE_OFF.into();
        }
        if self.treble_mode != "ozone" {
            self.treble_mode = "natural".into();
        }
        if dsp::preset_gains(&self.eq_preset).is_none() && self.eq_preset != CUSTOM_EQ {
            self.eq_preset = "Flat".into();
        }
        for g in &mut self.eq_custom {
            *g = g.clamp(-12.0, 12.0);
        }
    }

    /// The equalizer curve in use.
    pub fn eq_gains(&self) -> [f64; 10] {
        if self.eq_preset == CUSTOM_EQ {
            self.eq_custom
        } else {
            dsp::preset_gains(&self.eq_preset).unwrap_or([0.0; 10])
        }
    }

    /// The effects' parameters; only mono when disabled.
    pub fn params(&self) -> dsp::Params {
        if !self.enabled {
            return dsp::Params {
                mono: self.mono,
                ..Default::default()
            };
        }
        dsp::Params {
            bass: self.bass,
            bass_freq: self.bass_freq as f64,
            treble: self.treble,
            treble_mode: if self.treble_mode == "ozone" {
                dsp::TrebleMode::OZone
            } else {
                dsp::TrebleMode::Natural
            },
            eq: if self.eq { self.eq_gains() } else { [0.0; 10] },
            mono: self.mono,
        }
    }

    /// Whether effects, normalization or mono are on.
    pub fn any_on(&self) -> bool {
        self.enabled || self.normalize != NORMALIZE_OFF || self.mono
    }
}

/// The preferences file.
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Settings {
    pub volume: f64,
    /// off, all, one
    pub repeat: String,
    pub shuffle: bool,
    /// Allow up to 200%.
    pub volume_boost: bool,
    /// Prepare the next track.
    pub gapless: bool,
    /// What Previous does: "previous" goes to the previous track; "restart" first restarts
    /// the track when it has played for more than 3 seconds.
    pub previous: String,
    /// Reopen the last queue, list, track and position at start.
    pub restore_state: bool,
    pub export: Export,
    pub library: Library,
    pub core: CoreFiles,
    pub effects: Effects,
    pub ui: Ui,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            volume: 1.0,
            repeat: "off".into(),
            shuffle: false,
            volume_boost: false,
            gapless: true,
            previous: "previous".into(),
            restore_state: true,
            export: Export::default(),
            library: Library::default(),
            core: CoreFiles::default(),
            effects: Effects::default(),
            ui: Ui::default(),
        }
    }
}

/// Loads and saves a `Settings`; safe for concurrent use.
pub struct Store {
    path: PathBuf,
    s: Mutex<Settings>,
}

impl Store {
    /// Reads the settings at the default path (defaults for a missing file).
    /// The error is for a damaged file: the store still works, with defaults.
    pub fn open() -> (Store, Option<String>) {
        let path = crate::dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("settings.json");
        Store::open_at(&path)
    }

    pub fn open_at(path: &Path) -> (Store, Option<String>) {
        let mut err = None;
        let s = match std::fs::read(path) {
            Ok(data) => match serde_json::from_slice::<Settings>(&data) {
                Ok(s) => s,
                Err(e) => {
                    err = Some(format!("settings.json: {e}"));
                    Settings::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                err = Some(e.to_string());
                Settings::default()
            }
        };
        (
            Store {
                path: path.to_path_buf(),
                s: Mutex::new(s),
            },
            err,
        )
    }

    /// A copy of the settings.
    pub fn get(&self) -> Settings {
        self.s.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Edits the settings and saves them.
    pub fn update(&self, f: impl FnOnce(&mut Settings)) {
        let mut g = self.s.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g);
        if let Ok(data) = serde_json::to_vec_pretty(&*g) {
            if let Err(e) = crate::util::write_atomic(&self.path, &data) {
                crate::logf!("saving settings: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults_and_update_saves() {
        let dir = std::env::temp_dir().join(format!("mozvox-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let (st, err) = Store::open_at(&path);
        assert!(err.is_none());
        assert_eq!(st.get().volume, 1.0);
        st.update(|s| s.volume = 0.25);
        let (st2, _) = Store::open_at(&path);
        assert_eq!(st2.get().volume, 0.25);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn reads_a_settings_file_with_missing_fields() {
        let json = r#"{"volume":0.5,"repeat":"all","ui":{"theme":"custom:nord","scale":1.25},"effects":{"enabled":true,"bass":0.4,"eq_preset":"Rock","eq":true}}"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.repeat, "all");
        assert_eq!(s.ui.theme, "custom:nord");
        assert!(s.gapless && s.restore_state);
        let p = s.effects.params();
        assert_eq!(p.bass, 0.4);
        assert_eq!(p.eq, dsp::preset_gains("Rock").unwrap());
    }

    #[test]
    fn validate_fixes_ranges() {
        let mut e = Effects {
            bass: 4.0,
            bass_freq: 5,
            normalize: "x".into(),
            eq_preset: "nope".into(),
            ..Default::default()
        };
        e.validate();
        assert_eq!(
            (
                e.bass,
                e.bass_freq,
                e.normalize.as_str(),
                e.eq_preset.as_str()
            ),
            (1.0, 76, "off", "Flat")
        );
    }

    #[test]
    fn disabled_effects_keep_only_mono() {
        let e = Effects {
            enabled: false,
            mono: true,
            bass: 1.0,
            ..Default::default()
        };
        let p = e.params();
        assert!(p.mono && p.bass == 0.0);
    }
}
