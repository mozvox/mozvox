//! The home page's playlists: made from the listening statistics, in groups.

use std::collections::HashMap;
use std::path::Path;

use rand::SeedableRng;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};

use crate::history::Play;
use crate::library::Track;
use crate::smart;
use crate::stats::{self, Stats};

/// A playlist of the home page. `id` names it in views (and in the cache): a
/// preset's name, or a kind and what it is about ("genre:Rock").
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Default)]
pub struct HomeList {
    pub id: String,
    pub name: String,
    pub group: String,
    /// How it is made.
    pub desc: String,
}

// The groups of the home page, in the order of how often people reach for
// them: what they just played and what they love, then new things, then ways
// of browsing, and last the lists that ask for housekeeping.
pub const GRP_JUMP: &str = "Jump back in";
pub const GRP_FAVS: &str = "Your favorites";
pub const GRP_DISCOVER: &str = "Discover";
pub const GRP_DAY: &str = "Time of day";
pub const GRP_ARTIST: &str = "Artist spotlight";
pub const GRP_GENRE: &str = "Top genres";
pub const GRP_ALBUM: &str = "Complete albums";
pub const GRP_DECADE: &str = "Songs from decades";
pub const GRP_LENGTH: &str = "Pick by length";
pub const GRP_TIDY: &str = "Tidy up";

pub const GROUPS: &[&str] = &[
    GRP_JUMP,
    GRP_FAVS,
    GRP_DISCOVER,
    GRP_DAY,
    GRP_ARTIST,
    GRP_GENRE,
    GRP_ALBUM,
    GRP_DECADE,
    GRP_LENGTH,
    GRP_TIDY,
];

pub fn group_index(g: &str) -> usize {
    GROUPS.iter().position(|x| *x == g).unwrap_or(GROUPS.len())
}

pub const ID_LYRICS: &str = "With lyrics";
pub const ID_REPEAT: &str = "On repeat";
pub const ID_SURPRISE: &str = "Surprise me";
pub const SURPRISE_N: usize = 50;
/// How many tracks make an album, or a decade worth a card.
pub const MIN_TRACKS: usize = 5;
/// How many artists, genres and albums get a card.
pub const SPOTLIGHT: usize = 6;

/// The times of day, as hours [from, to) (to < from wraps past midnight).
const DAY_PARTS: &[(&str, &str, &str, u32, u32)] = &[
    ("day:morning", "Morning mix", "5 am and noon", 5, 12),
    ("day:afternoon", "Afternoon mix", "noon and 5 pm", 12, 17),
    ("day:evening", "Evening mix", "5 pm and 10 pm", 17, 22),
    ("day:night", "Night mix", "10 pm and 5 am", 22, 5),
];

/// The playlists made to last a while, in minutes.
const LENGTHS: &[(&str, &str, u64)] = &[
    ("len:15", "15 minutes", 15),
    ("len:30", "30 minutes", 30),
    ("len:60", "1 hour", 60),
    ("len:120", "2 hours", 120),
];

/// The home playlists that always exist (and show when they have tracks).
pub fn static_lists() -> Vec<HomeList> {
    let preset = |group: &str, names: &[&str]| -> Vec<HomeList> {
        names
            .iter()
            .filter_map(|n| {
                smart::preset(n).map(|p| HomeList {
                    id: p.name.into(),
                    name: p.name.into(),
                    group: group.into(),
                    desc: p.desc.into(),
                })
            })
            .collect()
    };
    let mut out = Vec::new();
    out.extend(preset(GRP_JUMP, &["Played today", "Recently played"]));
    out.push(HomeList {
        id: ID_REPEAT.into(),
        name: ID_REPEAT.into(),
        group: GRP_JUMP.into(),
        desc: "Songs you played at least 3 times in the last 7 days.".into(),
    });
    out.extend(preset(
        GRP_FAVS,
        &[
            "Most played",
            "Heavy rotation",
            "Played this month",
            "Fully listened",
            "Most listened time",
            "Forgotten favorites",
        ],
    ));
    out.extend(preset(GRP_DISCOVER, &["New discoveries", "Never played"]));
    out.push(HomeList {
        id: ID_SURPRISE.into(),
        name: ID_SURPRISE.into(),
        group: GRP_DISCOVER.into(),
        desc: format!("{SURPRISE_N} random songs from your library, new ones at every refresh."),
    });
    out.push(HomeList {
        id: ID_LYRICS.into(),
        name: ID_LYRICS.into(),
        group: GRP_DISCOVER.into(),
        desc: "Songs that have lyrics in their tags, by title.".into(),
    });
    for (id, name, when, ..) in DAY_PARTS {
        out.push(HomeList {
            id: (*id).into(),
            name: (*name).into(),
            group: GRP_DAY.into(),
            desc: format!("Songs you play most between {when}."),
        });
    }
    for (id, name, _) in LENGTHS {
        out.push(HomeList {
            id: (*id).into(),
            name: (*name).into(),
            group: GRP_LENGTH.into(),
            desc: format!("A mix of songs you like that lasts about {name}."),
        });
    }
    out.extend(preset(GRP_LENGTH, &["Long tracks", "Short tunes"]));
    out.extend(preset(GRP_TIDY, &["Often skipped", "Rarely finished"]));
    out
}

/// Describes the list with the ID, whether made of fixed rules or of what it
/// is about (a genre, a decade, an artist, an album).
pub fn info(id: &str) -> Option<HomeList> {
    if let Some(l) = static_lists().into_iter().find(|l| l.id == id) {
        return Some(l);
    }
    let (kind, what) = id.split_once(':')?;
    match kind {
        "genre" => Some(HomeList {
            id: id.into(),
            name: what.into(),
            group: GRP_GENRE.into(),
            desc: format!("Songs tagged {what}, your most played first."),
        }),
        "artist" => Some(HomeList {
            id: id.into(),
            name: what.into(),
            group: GRP_ARTIST.into(),
            desc: format!("Everything by {what}, your most played first."),
        }),
        "decade" => {
            let y: i32 = what.parse().ok()?;
            Some(HomeList {
                id: id.into(),
                name: format!("{y}s"),
                group: GRP_DECADE.into(),
                desc: format!("Songs from {y} to {}, your most played first.", y + 9),
            })
        }
        "album" => {
            let name = what.split('\u{1f}').next().unwrap_or(what);
            Some(HomeList {
                id: id.into(),
                name: name.into(),
                group: GRP_ALBUM.into(),
                desc: "The whole album, in track order.".into(),
            })
        }
        _ => None,
    }
}

/// What the lists are made from.
pub struct Env<'a> {
    /// The library's tracks, sorted by path.
    pub tracks: &'a [Track],
    pub stats: &'a Stats,
    pub seed: i64,
    /// Unix seconds.
    pub now: i64,
}

fn name_lower(t: &Track) -> String {
    t.name().to_lowercase()
}

fn year_of(t: &Track) -> i32 {
    let y = t
        .year
        .get(..4)
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    if (1000..=2999).contains(&y) { y } else { 0 }
}

fn album_key(t: &Track) -> String {
    format!(
        "{}\u{1f}{}",
        t.album,
        Path::new(&t.path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    )
}

impl Env<'_> {
    fn st(&self, path: &str) -> stats::Track {
        self.stats.track(path)
    }

    /// Tracks by plays, most first, then by title.
    fn by_plays(&self, mut ts: Vec<Track>) -> Vec<Track> {
        let plays: HashMap<String, u32> = ts
            .iter()
            .map(|t| (t.path.clone(), self.st(&t.path).plays))
            .collect();
        ts.sort_by(|a, b| {
            plays[&b.path]
                .cmp(&plays[&a.path])
                .then_with(|| name_lower(a).cmp(&name_lower(b)))
        });
        ts
    }

    /// The library's songs that play. They are not limited to the library's
    /// folders: what was played from elsewhere counts, as in the other lists.
    fn mine(&self) -> Vec<Track> {
        self.tracks
            .iter()
            .filter(|t| t.error.is_empty())
            .cloned()
            .collect()
    }

    fn rng(&self, salt: &str) -> StdRng {
        let mut h = self.seed;
        for c in salt.chars() {
            h = h.wrapping_mul(31).wrapping_add(c as i64);
        }
        StdRng::seed_from_u64(h as u64)
    }

    /// The tracks counted in plays, most first.
    fn ranked(&self, counts: &HashMap<String, u32>, least: u32) -> Vec<Track> {
        let mut out: Vec<Track> = self
            .tracks
            .iter()
            .filter(|t| t.error.is_empty() && counts.get(&t.path).copied().unwrap_or(0) >= least)
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            let (ca, cb) = (
                counts.get(&a.path).copied().unwrap_or(0),
                counts.get(&b.path).copied().unwrap_or(0),
            );
            cb.cmp(&ca).then_with(|| name_lower(a).cmp(&name_lower(b)))
        });
        out
    }

    /// The tracks of the list with the ID now.
    pub fn eval(&self, id: &str) -> Vec<Track> {
        if let Some(p) = smart::preset(id) {
            return smart::evaluate(&(p.query)(), self.tracks, &|path| self.st(path), self.now);
        }
        match id {
            ID_LYRICS => {
                let mut out: Vec<Track> = self
                    .tracks
                    .iter()
                    .filter(|t| t.lyrics && t.error.is_empty())
                    .cloned()
                    .collect();
                out.sort_by_key(name_lower);
                return out;
            }
            ID_REPEAT => {
                let since = self.now - 7 * 86400;
                let counts = self.stats.count_plays(|p: &Play| p.start > since);
                return self.ranked(&counts, 3);
            }
            ID_SURPRISE => {
                let mut pool = self.mine();
                pool.shuffle(&mut self.rng(id));
                pool.truncate(SURPRISE_N);
                return pool;
            }
            _ => {}
        }
        for (did, _, _, from, to) in DAY_PARTS {
            if *did == id {
                let (from, to) = (*from, *to);
                let counts = self.stats.count_plays(|p: &Play| {
                    let (_, _, _, h, ..) = crate::util::local_civil(p.start);
                    if from < to {
                        h >= from && h < to
                    } else {
                        h >= from || h < to
                    }
                });
                return self.ranked(&counts, 2);
            }
        }
        for (lid, _, min) in LENGTHS {
            if *lid == id {
                return self.of_length(id, std::time::Duration::from_secs(min * 60));
            }
        }
        let Some((kind, what)) = id.split_once(':') else {
            return vec![];
        };
        match kind {
            "genre" => self.by_plays(
                self.mine()
                    .into_iter()
                    .filter(|t| {
                        t.genre.trim().eq_ignore_ascii_case(what)
                            || t.genre.trim().to_lowercase() == what.to_lowercase()
                    })
                    .collect(),
            ),
            "artist" => self.by_plays(
                self.mine()
                    .into_iter()
                    .filter(|t| t.artist.trim().to_lowercase() == what.to_lowercase())
                    .collect(),
            ),
            "decade" => {
                let y: i32 = what.parse().unwrap_or(0);
                self.by_plays(
                    self.mine()
                        .into_iter()
                        .filter(|t| (y..y + 10).contains(&year_of(t)))
                        .collect(),
                )
            }
            "album" => {
                let mut out: Vec<Track> = self
                    .mine()
                    .into_iter()
                    .filter(|t| album_key(t) == what)
                    .collect();
                out.sort_by(|a, b| {
                    a.track_no
                        .cmp(&b.track_no)
                        .then_with(|| a.path.cmp(&b.path))
                });
                out
            }
            _ => vec![],
        }
    }

    /// Picks songs, from those you play (all of them for someone who has
    /// played little), until they last about `d`.
    fn of_length(&self, salt: &str, d: std::time::Duration) -> Vec<Track> {
        let mut pool = self.mine();
        let played: Vec<Track> = pool
            .iter()
            .filter(|t| self.st(&t.path).plays > 0)
            .cloned()
            .collect();
        if played.len() >= 10 {
            pool = played;
        }
        pool.shuffle(&mut self.rng(salt));
        let (mut out, mut total) = (Vec::new(), std::time::Duration::ZERO);
        for t in pool {
            let l = t.duration();
            if l.is_zero() || total + l > d + d / 10 {
                continue;
            }
            total += l;
            out.push(t);
            if total >= d - d / 20 {
                break;
            }
        }
        out
    }

    /// The lists of a group now: the fixed ones, or those the library and the
    /// listening give (the top genres...).
    pub fn group_lists(&self, group: &str) -> Vec<HomeList> {
        let fixed: Vec<HomeList> = static_lists()
            .into_iter()
            .filter(|l| l.group == group)
            .collect();
        if !fixed.is_empty() {
            return fixed;
        }
        let mine = self.mine();
        // Sums the plays by a key and returns the keys with plays, most first.
        let top = |key: &dyn Fn(&Track) -> String, least: usize, n: usize| -> Vec<String> {
            let (mut sum, mut shown, mut count): (
                HashMap<String, u32>,
                HashMap<String, String>,
                HashMap<String, usize>,
            ) = Default::default();
            for t in &mine {
                let k = key(t);
                if k.is_empty() {
                    continue;
                }
                let lk = k.to_lowercase();
                *sum.entry(lk.clone()).or_default() += self.st(&t.path).plays;
                *count.entry(lk.clone()).or_default() += 1;
                shown.entry(lk).or_insert(k);
            }
            let mut keys: Vec<&String> = sum
                .keys()
                .filter(|k| sum[*k] > 0 && count[*k] >= least)
                .collect();
            keys.sort_by(|a, b| sum[*b].cmp(&sum[*a]).then_with(|| a.cmp(b)));
            keys.into_iter().take(n).map(|k| shown[k].clone()).collect()
        };
        let mut out = Vec::new();
        match group {
            GRP_GENRE => {
                for g in top(&|t| t.genre.trim().to_string(), 1, SPOTLIGHT) {
                    out.extend(info(&format!("genre:{g}")));
                }
            }
            GRP_ARTIST => {
                for a in top(&|t| t.artist.trim().to_string(), 1, SPOTLIGHT) {
                    out.extend(info(&format!("artist:{a}")));
                }
            }
            GRP_ALBUM => {
                let mut albums: HashMap<String, &Track> = HashMap::new();
                for t in &mine {
                    if !t.album.is_empty() {
                        albums.insert(album_key(t), t);
                    }
                }
                for k in top(
                    &|t| {
                        if t.album.is_empty() {
                            String::new()
                        } else {
                            album_key(t)
                        }
                    },
                    MIN_TRACKS,
                    SPOTLIGHT,
                ) {
                    // The key was lower-cased for grouping; find the real one.
                    let real = albums
                        .keys()
                        .find(|a| a.to_lowercase() == k.to_lowercase())
                        .cloned()
                        .unwrap_or(k);
                    if let Some(mut l) = info(&format!("album:{real}")) {
                        if let Some(t) = albums.get(&real).filter(|t| !t.artist.is_empty()) {
                            l.desc = format!("The whole album by {}, in track order.", t.artist);
                        }
                        out.push(l);
                    }
                }
            }
            GRP_DECADE => {
                let mut count: HashMap<i32, usize> = HashMap::new();
                for t in &mine {
                    let y = year_of(t);
                    if y > 0 {
                        *count.entry(y / 10 * 10).or_default() += 1;
                    }
                }
                let mut decades: Vec<i32> = count
                    .into_iter()
                    .filter(|(_, n)| *n >= MIN_TRACKS)
                    .map(|(d, _)| d)
                    .collect();
                decades.sort();
                for d in decades {
                    out.extend(info(&format!("decade:{d}")));
                }
            }
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(path: &str, genre: &str, artist: &str, year: &str, secs: i64) -> Track {
        Track {
            path: path.into(),
            title: path.into(),
            genre: genre.into(),
            artist: artist.into(),
            year: year.into(),
            duration_ms: secs * 1000,
            ..Default::default()
        }
    }

    #[test]
    fn static_lists_cover_every_fixed_group_and_resolve() {
        let l = static_lists();
        for g in [
            GRP_JUMP,
            GRP_FAVS,
            GRP_DISCOVER,
            GRP_DAY,
            GRP_LENGTH,
            GRP_TIDY,
        ] {
            assert!(l.iter().any(|x| x.group == g), "{g}");
        }
        for x in &l {
            assert_eq!(info(&x.id).as_ref(), Some(x));
        }
        assert!(info("nope").is_none());
    }

    #[test]
    fn dynamic_ids_describe_themselves() {
        assert_eq!(info("decade:1990").unwrap().name, "1990s");
        assert_eq!(info("genre:Rock").unwrap().group, GRP_GENRE);
        assert_eq!(info("album:Dub\u{1f}/m/a").unwrap().name, "Dub");
        assert!(info("decade:x").is_none());
    }

    #[test]
    fn groups_are_ordered() {
        assert!(group_index(GRP_JUMP) < group_index(GRP_TIDY));
        assert_eq!(group_index("zzz"), GROUPS.len());
    }

    #[test]
    fn genres_artists_and_decades() {
        let s = Stats::new();
        let tracks: Vec<Track> = (0..6)
            .map(|i| t(&format!("/m/{i}.xm"), "Chip", "Zed", "1993", 60))
            .chain([t("/m/x.xm", "Rock", "Y", "2001", 60)])
            .collect();
        for tr in &tracks[..3] {
            s.add(Play {
                start: 1_700_000_000,
                id: tr.path.clone(),
                path: tr.path.clone(),
                reason: "finished".into(),
                length_ms: 60000,
                listened_ms: 60000,
                ..Default::default()
            });
        }
        let env = Env {
            tracks: &tracks,
            stats: &s,
            seed: 7,
            now: 1_700_100_000,
        };
        assert_eq!(
            env.group_lists(GRP_GENRE)
                .iter()
                .map(|l| l.id.as_str())
                .collect::<Vec<_>>(),
            vec!["genre:Chip"]
        );
        assert_eq!(env.group_lists(GRP_ARTIST)[0].id, "artist:Zed");
        assert_eq!(
            env.group_lists(GRP_DECADE)
                .iter()
                .map(|l| l.id.as_str())
                .collect::<Vec<_>>(),
            vec!["decade:1990"]
        );
        assert_eq!(env.eval("genre:chip").len(), 6);
        assert_eq!(env.eval("genre:Chip")[0].path, "/m/0.xm"); // played ones first
        assert_eq!(env.eval("decade:1990").len(), 6);
        assert!(env.group_lists(GRP_ALBUM).is_empty());
    }

    #[test]
    fn length_lists_fill_close_to_the_target() {
        let tracks: Vec<Track> = (0..40)
            .map(|i| t(&format!("/m/{i}.xm"), "", "", "", 120))
            .collect();
        let s = Stats::new();
        let env = Env {
            tracks: &tracks,
            stats: &s,
            seed: 1,
            now: 0,
        };
        let l = env.eval("len:30");
        let total: i64 = l.iter().map(|t| t.duration_ms).sum();
        assert!((28 * 60_000..=33 * 60_000).contains(&total), "{total}");
        assert_eq!(
            env.eval("len:30")
                .iter()
                .map(|t| &t.path)
                .collect::<Vec<_>>(),
            l.iter().map(|t| &t.path).collect::<Vec<_>>()
        );
    }

    #[test]
    fn surprise_is_fifty_at_most_and_stable_for_a_seed() {
        let tracks: Vec<Track> = (0..80)
            .map(|i| t(&format!("/m/{i}.xm"), "", "", "", 10))
            .collect();
        let s = Stats::new();
        let env = Env {
            tracks: &tracks,
            stats: &s,
            seed: 3,
            now: 0,
        };
        let a = env.eval(ID_SURPRISE);
        assert_eq!(a.len(), 50);
        assert_eq!(a, env.eval(ID_SURPRISE));
    }
}
