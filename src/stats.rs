//! Aggregates the listening history (see `history`) into per-track statistics
//! and period reports.
//!
//! A play counts when the track finished, or was heard for at least
//! `COUNT_AFTER` or half its length. A skip is a play the user skipped before
//! it counted.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::Duration;

use crate::history::{self, Play};

/// How long a track must be heard for the play to count.
pub const COUNT_AFTER: Duration = Duration::from_secs(30);

/// Whether a play counts as a play of the track.
pub fn counted(p: &Play) -> bool {
    let l = p.listened_ms;
    p.reason == history::FINISHED
        || l >= COUNT_AFTER.as_millis() as i64
        || (p.length_ms > 0 && l >= p.length_ms / 2)
}

/// Whether a play was skipped before it counted.
pub fn skipped(p: &Play) -> bool {
    p.reason == history::SKIPPED && !counted(p)
}

/// One track's statistics.
#[derive(Clone, Debug, Default)]
pub struct Track {
    /// The file's checksum.
    pub id: String,
    /// Latest known path.
    pub path: String,
    pub title: String,
    /// Format, as a file extension.
    pub ext: String,
    /// Counted plays.
    pub plays: u32,
    /// All plays, counted or not (errors excluded).
    pub starts: u32,
    pub skips: u32,
    pub listened: Duration,
    /// Unix seconds; 0 if never.
    pub first_played: i64,
    /// Of a counted play; 0 if never.
    pub last_played: i64,
    completion_sum: f64,
    completion_n: u32,
}

impl Track {
    /// Statistics of a track never played.
    pub fn new(path: &str) -> Track {
        Track {
            path: path.into(),
            ..Default::default()
        }
    }

    /// Skips per start, 0..1.
    pub fn skip_rate(&self) -> f64 {
        if self.starts == 0 {
            0.0
        } else {
            self.skips as f64 / self.starts as f64
        }
    }

    /// The average share of the track heard, 0..1; 0 when no play knew the
    /// track's length.
    pub fn completion(&self) -> f64 {
        if self.completion_n == 0 {
            0.0
        } else {
            self.completion_sum / self.completion_n as f64
        }
    }

    fn add(&mut self, p: &Play) {
        if p.reason == history::ERROR {
            return;
        }
        if !p.title.is_empty() {
            self.title = p.title.clone();
        }
        if !p.ext.is_empty() {
            self.ext = p.ext.clone();
        }
        self.starts += 1;
        self.listened += Duration::from_millis(p.listened_ms.max(0) as u64);
        if self.first_played == 0 || p.start < self.first_played {
            self.first_played = p.start;
        }
        if counted(p) {
            self.plays += 1;
            if p.start > self.last_played {
                self.last_played = p.start;
            }
        }
        if skipped(p) {
            self.skips += 1;
        }
        if p.length_ms > 0 {
            self.completion_sum += (p.listened_ms as f64 / p.length_ms as f64).min(1.0);
            self.completion_n += 1;
        }
    }
}

#[derive(Default)]
struct Inner {
    /// In the order recorded.
    plays: Vec<Play>,
    tracks: HashMap<String, Track>,
    /// Track IDs by latest path.
    by_path: HashMap<String, String>,
    rev: u64,
}

/// Every play and the per-track totals. Safe for concurrent use.
#[derive(Default)]
pub struct Stats {
    inner: RwLock<Inner>,
}

/// Listening time in one day or month.
#[derive(Clone, Debug)]
pub struct Bucket {
    /// Unix seconds, local midnight.
    pub start: i64,
    pub listened: Duration,
}

/// A track or format with its totals in a period.
#[derive(Clone, Debug, Default)]
pub struct Ranked {
    /// Track ID, or format extension.
    pub key: String,
    /// Tracks: the latest known path.
    pub path: String,
    pub title: String,
    pub plays: u32,
    pub skips: u32,
    pub listened: Duration,
}

/// The plays that started in [from, to).
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub from: i64,
    pub to: i64,
    pub listened: Duration,
    /// Counted plays.
    pub plays: u32,
    pub starts: u32,
    pub skips: u32,
    /// Distinct tracks played.
    pub tracks: u32,
    /// Days, or months when `monthly`; oldest first, including empty ones.
    pub buckets: Vec<Bucket>,
    pub monthly: bool,
    /// Listening time by hour of the day, local time.
    pub hours: [Duration; 24],
    pub top_tracks: Vec<Ranked>,
    pub most_skipped: Vec<Ranked>,
    pub top_formats: Vec<Ranked>,
}

impl Report {
    /// Skips per start in the period.
    pub fn skip_rate(&self) -> f64 {
        if self.starts == 0 {
            0.0
        } else {
            self.skips as f64 / self.starts as f64
        }
    }
}

impl Stats {
    pub fn new() -> Stats {
        Stats::default()
    }

    /// Reads a history. The count is of damaged lines that were skipped.
    pub fn load(h: &history::Store) -> std::io::Result<(Stats, usize)> {
        let s = Stats::new();
        let bad = h.read(|p| {
            s.add(p);
            true
        })?;
        Ok((s, bad))
    }

    fn w(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    fn r(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Records a new play.
    pub fn add(&self, p: Play) {
        let mut g = self.w();
        let t = g.tracks.entry(p.id.clone()).or_insert_with(|| Track {
            id: p.id.clone(),
            ..Default::default()
        });
        // A moved file keeps its statistics under the new path.
        let mut moved: Option<(String, String)> = None;
        if !p.path.is_empty() && p.path != t.path {
            moved = Some((t.path.clone(), p.path.clone()));
            t.path = p.path.clone();
        }
        t.add(&p);
        if let Some((old, new)) = moved {
            if g.by_path.get(&old) == Some(&p.id) {
                g.by_path.remove(&old);
            }
            g.by_path.insert(new, p.id.clone());
        }
        g.plays.push(p);
        g.rev += 1;
    }

    /// Changes with every added play.
    pub fn revision(&self) -> u64 {
        self.r().rev
    }

    /// Whether nothing has been played yet.
    pub fn is_empty(&self) -> bool {
        self.r().plays.is_empty()
    }

    /// Counts the counted plays that `keep` accepts, by track path (the latest known).
    pub fn count_plays(&self, keep: impl Fn(&Play) -> bool) -> HashMap<String, u32> {
        let g = self.r();
        let mut out = HashMap::new();
        for p in &g.plays {
            if !counted(p) || !keep(p) {
                continue;
            }
            if let Some(t) = g.tracks.get(&p.id) {
                if !t.path.is_empty() {
                    *out.entry(t.path.clone()).or_insert(0) += 1;
                }
            }
        }
        out
    }

    /// The statistics of the track at `path` (zero values if never played).
    pub fn track(&self, path: &str) -> Track {
        let g = self.r();
        match g.by_path.get(path).and_then(|id| g.tracks.get(id)) {
            Some(t) => t.clone(),
            None => Track::new(path),
        }
    }

    /// Builds a report for [from, to); a zero `from` means since the first
    /// play. Periods longer than about two months are bucketed by month. `top`
    /// limits the ranked lists.
    pub fn report(&self, from: i64, to: i64, top: usize) -> Report {
        let g = self.r();
        let mut from = from;
        if from == 0 {
            from = g.plays.iter().map(|p| p.start).min().unwrap_or(to).min(to);
        }
        let mut r = Report {
            from,
            to,
            monthly: to - from > 62 * 86400,
            ..Default::default()
        };
        let bucket_start = |t: i64, monthly: bool| -> i64 {
            let (y, m, d, ..) = crate::util::local_civil(t);
            local_midnight(y, m, if monthly { 1 } else { d })
        };
        let next = |t: i64, monthly: bool| -> i64 {
            let (y, m, d, ..) = crate::util::local_civil(t);
            if monthly {
                let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
                local_midnight(ny, nm, 1)
            } else {
                local_midnight(y, m, d) + 86400 + 3600 // safely into the next day, then snap
            }
        };
        let mut index: HashMap<i64, usize> = HashMap::new();
        let mut b = bucket_start(from, r.monthly);
        while b < to {
            index.insert(b, r.buckets.len());
            r.buckets.push(Bucket {
                start: b,
                listened: Duration::ZERO,
            });
            let n = next(b, r.monthly);
            b = if r.monthly { n } else { bucket_start(n, false) };
            if r.buckets.len() > 5000 {
                break;
            }
        }
        let mut tracks: HashMap<String, Ranked> = HashMap::new();
        let mut formats: HashMap<String, Ranked> = HashMap::new();
        for p in &g.plays {
            if p.start < from || p.start >= to || p.reason == history::ERROR {
                continue;
            }
            let (c, s) = (counted(p), skipped(p));
            let l = Duration::from_millis(p.listened_ms.max(0) as u64);
            r.listened += l;
            r.starts += 1;
            if c {
                r.plays += 1;
            }
            if s {
                r.skips += 1;
            }
            let (_, _, _, hour, ..) = crate::util::local_civil(p.start);
            r.hours[hour as usize] += l;
            if let Some(i) = index.get(&bucket_start(p.start, r.monthly)) {
                r.buckets[*i].listened += l;
            }
            let path = g
                .tracks
                .get(&p.id)
                .map(|t| t.path.clone())
                .unwrap_or_default();
            let t = tracks.entry(p.id.clone()).or_insert_with(|| Ranked {
                key: p.id.clone(),
                path,
                ..Default::default()
            });
            if !p.title.is_empty() {
                t.title = p.title.clone();
            }
            t.listened += l;
            if c {
                t.plays += 1;
            }
            if s {
                t.skips += 1;
            }
            if !p.ext.is_empty() {
                let fm = formats.entry(p.ext.clone()).or_insert_with(|| Ranked {
                    key: p.ext.clone(),
                    title: p.ext.to_uppercase(),
                    ..Default::default()
                });
                fm.listened += l;
                if c {
                    fm.plays += 1;
                }
            }
        }
        r.tracks = tracks.len() as u32;
        let mut all: Vec<Ranked> = tracks.into_values().collect();
        all.sort_by(|a, b| {
            b.plays
                .cmp(&a.plays)
                .then(b.listened.cmp(&a.listened))
                .then_with(|| a.key.cmp(&b.key))
        });
        let mut skipped: Vec<Ranked> = all.iter().filter(|t| t.skips > 0).cloned().collect();
        skipped.sort_by(|a, b| b.skips.cmp(&a.skips)); // stable
        let mut played: Vec<Ranked> = all.into_iter().filter(|t| t.plays > 0).collect();
        let limit = |v: &mut Vec<Ranked>| {
            if top > 0 && v.len() > top {
                v.truncate(top);
            }
        };
        limit(&mut played);
        limit(&mut skipped);
        let mut fmts: Vec<Ranked> = formats.into_values().collect();
        fmts.sort_by(|a, b| b.listened.cmp(&a.listened).then_with(|| a.key.cmp(&b.key)));
        limit(&mut fmts);
        r.top_tracks = played;
        r.most_skipped = skipped;
        r.top_formats = fmts;
        r
    }
}

/// Unix time of local midnight on a date.
pub fn local_midnight(y: i64, m: u32, d: u32) -> i64 {
    // Days from civil, as UTC midnight, then shift by the local offset.
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy.rem_euclid(400);
    let mp = if m > 2 { m as i64 - 3 } else { m as i64 + 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let utc = days * 86400;
    utc - crate::util::local_offset(utc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(id: &str, start: i64, listened_s: i64, reason: &str) -> Play {
        Play {
            start,
            id: id.into(),
            path: format!("/m/{id}.xm"),
            title: id.into(),
            ext: "xm".into(),
            length_ms: 100_000,
            listened_ms: listened_s * 1000,
            reason: reason.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_play_counts_when_finished_or_heard_enough() {
        assert!(counted(&play("a", 0, 100, history::FINISHED)));
        assert!(counted(&play("a", 0, 30, history::SKIPPED)));
        assert!(counted(&play("a", 0, 50, history::SKIPPED))); // half the length
        assert!(!counted(&play("a", 0, 10, history::SKIPPED)));
        assert!(skipped(&play("a", 0, 10, history::SKIPPED)));
        assert!(!skipped(&play("a", 0, 10, history::STOPPED)));
    }

    #[test]
    fn per_track_totals() {
        let s = Stats::new();
        s.add(play("a", 1000, 100, history::FINISHED));
        s.add(play("a", 2000, 5, history::SKIPPED));
        s.add(play("a", 3000, 0, history::ERROR));
        let t = s.track("/m/a.xm");
        assert_eq!((t.plays, t.starts, t.skips), (1, 2, 1));
        assert_eq!((t.first_played, t.last_played), (1000, 1000));
        assert!((t.skip_rate() - 0.5).abs() < 1e-9);
        assert!((t.completion() - 0.525).abs() < 1e-9);
        assert_eq!(s.track("/nope").plays, 0);
        assert!(!s.is_empty());
    }

    #[test]
    fn a_moved_file_keeps_its_statistics() {
        let s = Stats::new();
        s.add(play("a", 1000, 100, history::FINISHED));
        let mut p = play("a", 2000, 100, history::FINISHED);
        p.path = "/new/a.xm".into();
        s.add(p);
        assert_eq!(s.track("/new/a.xm").plays, 2);
        assert_eq!(s.track("/m/a.xm").plays, 0);
    }

    #[test]
    fn report_ranks_and_buckets() {
        let s = Stats::new();
        let day = crate::util::local_day_start(1_700_000_000);
        for i in 0..3 {
            s.add(play("a", day + 3600 * 10 + i, 100, history::FINISHED));
        }
        s.add(play("b", day + 86400 + 3600 * 14, 100, history::FINISHED));
        s.add(play("c", day + 86400 + 3600 * 15, 5, history::SKIPPED));
        let r = s.report(day, day + 2 * 86400, 10);
        assert_eq!((r.plays, r.starts, r.skips, r.tracks), (4, 5, 1, 3));
        assert_eq!(r.top_tracks[0].key, "a");
        assert_eq!(r.top_tracks.len(), 2);
        assert_eq!(r.most_skipped[0].key, "c");
        assert_eq!(r.top_formats[0].title, "XM");
        assert_eq!(r.buckets.len(), 2);
        assert!(!r.monthly);
        assert_eq!(r.buckets[0].listened, Duration::from_secs(300));
        assert_eq!(r.hours[10], Duration::from_secs(300));
        assert!(s.report(day + 3 * 86400, day + 4 * 86400, 5).plays == 0);
    }

    #[test]
    fn long_periods_are_monthly() {
        let s = Stats::new();
        let r = s.report(1_600_000_000, 1_700_000_000, 5);
        assert!(r.monthly && r.buckets.len() >= 36);
    }

    #[test]
    fn count_plays_by_path() {
        let s = Stats::new();
        s.add(play("a", 1000, 100, history::FINISHED));
        s.add(play("a", 5000, 100, history::FINISHED));
        let c = s.count_plays(|p| p.start > 2000);
        assert_eq!(c.get("/m/a.xm"), Some(&1));
    }
}
