//! Custom themes: `<name>.json` files in `~/.config/mozvox/themes` (the
//! chiphub format; the bundled ones are installed there).
//!
//! ```json
//! {
//!   "name": "Nord",        // shown in Settings (default: the file name)
//!   "base": "dark",        // built-in theme for colours left out ("light" or "dark")
//!   "sidebar_width": 232,  // the expanded sidebar, 180 to 400 dp (optional)
//!   "font_size": 14,       // base text size (8 to 28)
//!   "colors": {"background": "#2e3440", "accent": "#88c0d0", …}
//! }
//! ```

use std::collections::HashMap;
use std::path::PathBuf;

use serde::Deserialize;

use crate::dirs;

/// The themes shipped with the app, installed into the themes folder.
pub const BUNDLED: &[(&str, &str)] = &[
    (
        "catppuccin-latte.json",
        include_str!("../themes/catppuccin-latte.json"),
    ),
    (
        "catppuccin-mocha.json",
        include_str!("../themes/catppuccin-mocha.json"),
    ),
    ("dracula.json", include_str!("../themes/dracula.json")),
    (
        "gruvbox-dark.json",
        include_str!("../themes/gruvbox-dark.json"),
    ),
    (
        "gruvbox-light.json",
        include_str!("../themes/gruvbox-light.json"),
    ),
    ("monokai.json", include_str!("../themes/monokai.json")),
    ("nord.json", include_str!("../themes/nord.json")),
    ("one-dark.json", include_str!("../themes/one-dark.json")),
    ("redmond.json", include_str!("../themes/redmond.json")),
    (
        "solarized-dark.json",
        include_str!("../themes/solarized-dark.json"),
    ),
    (
        "solarized-light.json",
        include_str!("../themes/solarized-light.json"),
    ),
    (
        "tokyo-night.json",
        include_str!("../themes/tokyo-night.json"),
    ),
    (
        "winamp-classic.json",
        include_str!("../themes/winamp-classic.json"),
    ),
];

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct ThemeFile {
    pub name: String,
    pub base: String,
    pub sidebar_width: f64,
    pub font_size: f64,
    pub colors: HashMap<String, String>,
}

/// The colours a theme file may set.
pub const KEYS: &[&str] = &[
    "background",
    "surface",
    "sidebar",
    "text",
    "muted",
    "accent",
    "accent_text",
    "selection",
    "hover",
    "border",
    "scrim",
    "danger",
    "chart",
    "lyrics_line",
    "lyrics_word",
    "lyrics_text",
];

/// An RGBA colour.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// A theme file read and checked.
#[derive(Debug)]
pub struct Custom {
    pub dark: bool,
    pub sidebar_width: Option<f64>,
    pub font_size: Option<f64>,
    pub colors: HashMap<String, Rgb>,
    /// Opacity (0..255) of colours written `#rrggbbaa`.
    pub alphas: HashMap<String, u8>,
}

pub fn dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("themes"))
}

/// Writes the bundled themes into the themes folder, except those already
/// there. Existing files are never changed.
pub fn install_bundled() -> std::io::Result<()> {
    let Some(d) = dir() else { return Ok(()) };
    std::fs::create_dir_all(&d)?;
    for (name, data) in BUNDLED {
        let dst = d.join(name);
        if !dst.exists() {
            std::fs::write(dst, data)?;
        }
    }
    Ok(())
}

/// A theme file found in the themes folder.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
}

/// The themes in the folder, by name.
pub fn list() -> Vec<Entry> {
    let Some(d) = dir() else { return vec![] };
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "json") {
                if let Some(id) = p.file_stem().and_then(|s| s.to_str()) {
                    let name = read(id)
                        .ok()
                        .map(|t| t.name)
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| id.to_string());
                    out.push(Entry {
                        id: id.into(),
                        name,
                    });
                }
            }
        }
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

fn read(id: &str) -> Result<ThemeFile, String> {
    let d = dir().ok_or("no config folder")?;
    let data = std::fs::read(d.join(format!("{id}.json"))).map_err(|e| e.to_string())?;
    serde_json::from_slice(&data).map_err(|e| format!("theme {id}: {e}"))
}

/// Parses `#rrggbb` (or `#rgb`).
pub fn parse_color(s: &str) -> Option<Rgb> {
    let h = s.strip_prefix('#')?;
    let v = |a: usize, b: usize| u8::from_str_radix(h.get(a..b)?, 16).ok();
    match h.len() {
        6 | 8 => Some(Rgb(v(0, 2)?, v(2, 4)?, v(4, 6)?)),
        3 => Some(Rgb(v(0, 1)? * 17, v(1, 2)? * 17, v(2, 3)? * 17)),
        _ => None,
    }
}

/// Loads and checks a custom theme.
pub fn load(id: &str) -> Result<Custom, String> {
    check(id, read(id)?)
}

fn check(id: &str, tf: ThemeFile) -> Result<Custom, String> {
    let mut colors = HashMap::new();
    let mut alphas = HashMap::new();
    for (k, v) in &tf.colors {
        if !KEYS.contains(&k.as_str()) {
            return Err(format!("theme {id}: unknown colour {k:?}"));
        }
        let c = parse_color(v)
            .ok_or_else(|| format!("theme {id}: {k}: {v:?} is not a #rrggbb colour"))?;
        if v.len() == 9 {
            alphas.insert(k.clone(), u8::from_str_radix(&v[7..9], 16).unwrap_or(255));
        }
        colors.insert(k.clone(), c);
    }
    Ok(Custom {
        dark: tf.base == "dark",
        sidebar_width: (tf.sidebar_width != 0.0).then(|| tf.sidebar_width.clamp(180.0, 400.0)),
        font_size: (8.0..=28.0).contains(&tf.font_size).then_some(tf.font_size),
        colors,
        alphas,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_theme_loads() {
        for (name, data) in BUNDLED {
            let tf: ThemeFile =
                serde_json::from_str(data).unwrap_or_else(|e| panic!("{name}: {e}"));
            let c = check(name, tf).unwrap_or_else(|e| panic!("{e}"));
            for k in ["background", "text", "accent"] {
                assert!(c.colors.contains_key(k), "{name} lacks {k}");
            }
        }
    }

    #[test]
    fn colors_parse() {
        assert_eq!(parse_color("#2e3440"), Some(Rgb(0x2e, 0x34, 0x40)));
        assert_eq!(parse_color("#fff"), Some(Rgb(255, 255, 255)));
        assert_eq!(parse_color("2e3440"), None);
        assert_eq!(parse_color("#12345"), None);
    }

    #[test]
    fn unknown_keys_and_bad_colors_are_errors() {
        let tf = |k: &str, v: &str| ThemeFile {
            colors: HashMap::from([(k.to_string(), v.to_string())]),
            ..Default::default()
        };
        assert!(
            check("x", tf("nope", "#000000"))
                .unwrap_err()
                .contains("unknown colour")
        );
        assert!(
            check("x", tf("text", "red"))
                .unwrap_err()
                .contains("not a #rrggbb")
        );
    }

    #[test]
    fn sidebar_width_and_font_size_are_limited() {
        let c = check(
            "x",
            ThemeFile {
                sidebar_width: 900.0,
                font_size: 40.0,
                base: "dark".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            (c.sidebar_width, c.font_size, c.dark),
            (Some(400.0), None, true)
        );
    }
}

/// Every colour the window uses, resolved from a theme file over its base.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub dark: bool,
    pub background: Rgb,
    pub surface: Rgb,
    pub hover: Rgb,
    pub selection: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub accent_text: Rgb,
    pub danger: Rgb,
    pub sidebar: Rgb,
    pub chart: Rgb,
    pub lyric_line: Rgb,
    pub lyric_word: Rgb,
    pub lyric_text: Rgb,
    /// Black with some opacity by default.
    pub scrim: Option<(Rgb, u8)>,
    pub sidebar_width: Option<f64>,
}

const fn c(r: u8, g: u8, b: u8) -> Rgb {
    Rgb(r, g, b)
}

/// chiphub's light and dark palettes.
pub fn base(dark: bool) -> Resolved {
    if dark {
        Resolved {
            dark,
            background: c(0x16, 0x18, 0x1d),
            surface: c(0x1f, 0x22, 0x29),
            hover: c(0x26, 0x2a, 0x34),
            selection: c(0x2f, 0x36, 0x50),
            border: c(0x31, 0x35, 0x3f),
            text: c(0xe6, 0xe8, 0xee),
            muted: c(0x9a, 0xa0, 0xad),
            accent: c(0x8c, 0x9e, 0xff),
            accent_text: c(0x10, 0x13, 0x1a),
            danger: c(0xef, 0x53, 0x50),
            sidebar: c(0x1b, 0x1e, 0x24),
            chart: c(0x8c, 0x9e, 0xff),
            lyric_line: c(0xe6, 0xe8, 0xee),
            lyric_word: c(0x8c, 0x9e, 0xff),
            lyric_text: c(0x9a, 0xa0, 0xad),
            scrim: None,
            sidebar_width: None,
        }
    } else {
        Resolved {
            dark,
            background: c(0xff, 0xff, 0xff),
            surface: c(0xf4, 0xf5, 0xf7),
            hover: c(0xee, 0xf0, 0xf8),
            selection: c(0xdf, 0xe3, 0xf5),
            border: c(0xd9, 0xdc, 0xe3),
            text: c(0x1d, 0x1f, 0x24),
            muted: c(0x65, 0x6a, 0x75),
            accent: c(0x3f, 0x51, 0xb5),
            accent_text: c(0xff, 0xff, 0xff),
            danger: c(0xc6, 0x28, 0x28),
            sidebar: c(0xec, 0xee, 0xf2),
            chart: c(0x3f, 0x51, 0xb5),
            lyric_line: c(0x1d, 0x1f, 0x24),
            lyric_word: c(0x3f, 0x51, 0xb5),
            lyric_text: c(0x65, 0x6a, 0x75),
            scrim: None,
            sidebar_width: None,
        }
    }
}

impl Custom {
    /// The theme over its base palette. The look of the parts the palette has
    /// no slot for (chart, lyrics) follows the accent and the text unless the
    /// theme sets them.
    pub fn resolve(&self) -> Resolved {
        let mut r = base(self.dark);
        let get = |k: &str| self.colors.get(k).copied();
        macro_rules! set {
            ($f:ident, $k:expr) => {
                if let Some(c) = get($k) {
                    r.$f = c;
                }
            };
        }
        set!(background, "background");
        set!(surface, "surface");
        set!(hover, "hover");
        set!(selection, "selection");
        set!(border, "border");
        set!(text, "text");
        set!(muted, "muted");
        set!(accent, "accent");
        set!(accent_text, "accent_text");
        set!(danger, "danger");
        // The parts that follow the palette unless the theme sets them.
        r.sidebar = get("sidebar").unwrap_or(if self.dark {
            c(0x1b, 0x1e, 0x24)
        } else {
            c(0xec, 0xee, 0xf2)
        });
        r.chart = get("chart").unwrap_or(r.accent);
        r.lyric_line = get("lyrics_line").unwrap_or(r.text);
        r.lyric_word = get("lyrics_word").unwrap_or(r.accent);
        r.lyric_text = get("lyrics_text").unwrap_or(r.muted);
        r.scrim = get("scrim").map(|c| (c, self.alphas.get("scrim").copied().unwrap_or(0x66)));
        r.sidebar_width = self.sidebar_width;
        r
    }
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    #[test]
    fn a_theme_overrides_its_base_and_the_rest_follows() {
        let tf = ThemeFile {
            base: "dark".into(),
            colors: HashMap::from([
                ("accent".into(), "#112233".into()),
                ("text".into(), "#ffffff".into()),
            ]),
            ..Default::default()
        };
        let r = check("x", tf).unwrap().resolve();
        assert_eq!(r.accent, Rgb(0x11, 0x22, 0x33));
        assert_eq!(r.chart, r.accent);
        assert_eq!(r.lyric_word, r.accent);
        assert_eq!(r.lyric_line, Rgb(255, 255, 255));
        assert_eq!(r.background, base(true).background);
        assert!(r.dark);
    }

    #[test]
    fn bases_differ() {
        assert_ne!(base(true).background, base(false).background);
    }
}
