//! Evaluates smart playlists: rules over library fields and listening
//! statistics, with a sort order and a limit.

use serde::{Deserialize, Serialize};

use crate::library::Track;
use crate::stats;

/// What a rule looks at.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Title,
    File,
    Format,
    Length,
    Plays,
    Skips,
    SkipRate,
    Completion,
    Listened,
    LastPlayed,
    FirstPlayed,
}

/// Decides a field's operators and how its value is written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// "contains", "is"...
    Text,
    /// A whole number.
    Count,
    /// 0..100
    Percent,
    /// "90s", "2m", or seconds.
    Duration,
    /// Days: "in the last N days" / "not in the last N days".
    Age,
}

/// Describes a field for rule editors.
pub struct FieldInfo {
    pub field: Field,
    pub label: &'static str,
    pub kind: Kind,
}

/// The fields in menu order.
pub const FIELDS: &[FieldInfo] = &[
    FieldInfo {
        field: Field::Title,
        label: "Title",
        kind: Kind::Text,
    },
    FieldInfo {
        field: Field::File,
        label: "File name",
        kind: Kind::Text,
    },
    FieldInfo {
        field: Field::Format,
        label: "Format",
        kind: Kind::Text,
    },
    FieldInfo {
        field: Field::Length,
        label: "Length",
        kind: Kind::Duration,
    },
    FieldInfo {
        field: Field::Plays,
        label: "Plays",
        kind: Kind::Count,
    },
    FieldInfo {
        field: Field::Skips,
        label: "Skips",
        kind: Kind::Count,
    },
    FieldInfo {
        field: Field::SkipRate,
        label: "Skip rate (%)",
        kind: Kind::Percent,
    },
    FieldInfo {
        field: Field::Completion,
        label: "Heard on average (%)",
        kind: Kind::Percent,
    },
    FieldInfo {
        field: Field::Listened,
        label: "Time listened",
        kind: Kind::Duration,
    },
    FieldInfo {
        field: Field::LastPlayed,
        label: "Last played",
        kind: Kind::Age,
    },
    FieldInfo {
        field: Field::FirstPlayed,
        label: "First played",
        kind: Kind::Age,
    },
];

pub fn info(f: Field) -> &'static FieldInfo {
    FIELDS.iter().find(|i| i.field == f).unwrap_or(&FIELDS[0])
}

/// Compares a field with a rule's value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Op {
    #[serde(rename = "contains")]
    Contains,
    #[serde(rename = "not_contains")]
    NotContains,
    #[serde(rename = "is")]
    Is,
    #[serde(rename = "is_not")]
    IsNot,
    #[serde(rename = "lt")]
    Less,
    #[serde(rename = "le")]
    AtMost,
    #[serde(rename = "gt")]
    More,
    #[serde(rename = "ge")]
    AtLeast,
    #[serde(rename = "eq")]
    Equal,
    /// Played in the last N days.
    #[serde(rename = "within")]
    Within,
    /// Not played in the last N days (or never).
    #[serde(rename = "before")]
    Before,
}

/// Describes an operator for rule editors.
pub struct OpInfo {
    pub op: Op,
    pub label: &'static str,
}

/// The operators for a kind of field.
pub fn ops(k: Kind) -> &'static [OpInfo] {
    match k {
        Kind::Text => &[
            OpInfo {
                op: Op::Contains,
                label: "contains",
            },
            OpInfo {
                op: Op::NotContains,
                label: "does not contain",
            },
            OpInfo {
                op: Op::Is,
                label: "is",
            },
            OpInfo {
                op: Op::IsNot,
                label: "is not",
            },
        ],
        Kind::Age => &[
            OpInfo {
                op: Op::Within,
                label: "in the last (days)",
            },
            OpInfo {
                op: Op::Before,
                label: "not in the last (days)",
            },
        ],
        _ => &[
            OpInfo {
                op: Op::AtLeast,
                label: "at least",
            },
            OpInfo {
                op: Op::AtMost,
                label: "at most",
            },
            OpInfo {
                op: Op::More,
                label: "more than",
            },
            OpInfo {
                op: Op::Less,
                label: "less than",
            },
            OpInfo {
                op: Op::Equal,
                label: "exactly",
            },
        ],
    }
}

/// One condition.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Rule {
    pub field: Field,
    pub op: Op,
    pub value: String,
}

/// A smart playlist definition.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Default)]
pub struct Query {
    /// A track matches when any rule does (otherwise all must).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub match_any: bool,
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// Default: title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<Field>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub desc: bool,
    /// 0: no limit.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub limit: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A rule with its value parsed.
struct Compiled {
    field: Field,
    op: Op,
    kind: Kind,
    text: String,
    /// Counts, percents (0..100), seconds, days.
    num: f64,
}

/// Parses "90s", "2m", "1h30m" or plain seconds.
pub fn parse_duration(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(n) = s.parse::<f64>() {
        return Some(n);
    }
    let mut total = 0.0;
    let mut num = String::new();
    let mut any = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        let mut unit = c.to_string();
        // "ms" is the only two-letter unit.
        if c == 'm' && chars.peek() == Some(&'s') {
            chars.next();
            unit = "ms".into();
        }
        let n: f64 = num.parse().ok()?;
        num.clear();
        total += n * match unit.as_str() {
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            _ => return None,
        };
        any = true;
    }
    if !num.is_empty() || !any {
        None
    } else {
        Some(total)
    }
}

fn compile(r: &Rule) -> Result<Compiled, String> {
    let fi = info(r.field);
    if !ops(fi.kind).iter().any(|o| o.op == r.op) {
        return Err(format!("{}: operator {:?} does not apply", fi.label, r.op));
    }
    let v = r.value.trim();
    let mut c = Compiled {
        field: r.field,
        op: r.op,
        kind: fi.kind,
        text: String::new(),
        num: 0.0,
    };
    match fi.kind {
        Kind::Text => c.text = v.to_lowercase(),
        Kind::Duration => {
            c.num = parse_duration(v).ok_or_else(|| {
                format!("{}: {:?} is not a duration such as 90s or 2m", fi.label, v)
            })?
        }
        _ => {
            c.num = v
                .parse::<f64>()
                .ok()
                .filter(|n| *n >= 0.0)
                .ok_or_else(|| format!("{}: {:?} is not a number", fi.label, v))?
        }
    }
    Ok(c)
}

impl Query {
    /// Checks every rule.
    pub fn validate(&self) -> Result<(), String> {
        let errs: Vec<String> = self.rules.iter().filter_map(|r| compile(r).err()).collect();
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs.join("; "))
        }
    }
}

/// A track with its statistics.
struct Subject<'a> {
    t: &'a Track,
    s: stats::Track,
}

impl Subject<'_> {
    fn text(&self, f: Field) -> String {
        match f {
            Field::Title => self.t.name(),
            Field::File => crate::util::base_name(&self.t.path),
            Field::Format => self.t.format.clone(),
            _ => String::new(),
        }
    }

    fn number(&self, f: Field, now: i64) -> f64 {
        match f {
            Field::Length => self.t.duration().as_secs_f64(),
            Field::Plays => self.s.plays as f64,
            Field::Skips => self.s.skips as f64,
            Field::SkipRate => self.s.skip_rate() * 100.0,
            Field::Completion => self.s.completion() * 100.0,
            Field::Listened => self.s.listened.as_secs_f64(),
            Field::LastPlayed => age_days(self.s.last_played, now),
            Field::FirstPlayed => age_days(self.s.first_played, now),
            _ => 0.0,
        }
    }
}

/// Days since `t`; -1 for never.
fn age_days(t: i64, now: i64) -> f64 {
    if t == 0 {
        -1.0
    } else {
        (now - t) as f64 / 86400.0
    }
}

impl Compiled {
    fn matches(&self, x: &Subject, now: i64) -> bool {
        if self.kind == Kind::Text {
            let v = x.text(self.field).to_lowercase();
            return match self.op {
                Op::Contains => v.contains(&self.text),
                Op::NotContains => !v.contains(&self.text),
                Op::Is => v == self.text,
                Op::IsNot => v != self.text,
                _ => false,
            };
        }
        let v = x.number(self.field, now);
        match self.op {
            Op::Within => v >= 0.0 && v <= self.num,
            Op::Before => v < 0.0 || v > self.num,
            Op::Less => v < self.num,
            Op::AtMost => v <= self.num,
            Op::More => v > self.num,
            Op::AtLeast => v >= self.num,
            Op::Equal => v == self.num,
            _ => false,
        }
    }
}

/// The library tracks the query selects, sorted and limited. Unreadable
/// tracks are left out. Invalid rules match nothing.
pub fn evaluate(
    q: &Query,
    tracks: &[Track],
    st: &dyn Fn(&str) -> stats::Track,
    now: i64,
) -> Vec<Track> {
    let mut rules = Vec::new();
    for r in &q.rules {
        match compile(r) {
            Ok(c) => rules.push(c),
            Err(_) => return vec![],
        }
    }
    let mut out: Vec<Subject> = Vec::new();
    for t in tracks {
        if !t.error.is_empty() {
            continue;
        }
        let x = Subject { t, s: st(&t.path) };
        let mut ok = !q.match_any || rules.is_empty();
        for r in &rules {
            let m = r.matches(&x, now);
            if q.match_any && m {
                ok = true;
                break;
            }
            if !q.match_any && !m {
                ok = false;
                break;
            }
        }
        if ok {
            out.push(x);
        }
    }
    let key = q.sort.unwrap_or(Field::Title);
    let fi = info(key);
    out.sort_by(|a, b| {
        let ord = if fi.kind == Kind::Text {
            a.text(key).to_lowercase().cmp(&b.text(key).to_lowercase())
        } else {
            let (mut va, mut vb) = (a.number(key, now), b.number(key, now));
            if fi.kind == Kind::Age {
                // Never played sorts as the oldest.
                if va < 0.0 {
                    va = 1e12;
                }
                if vb < 0.0 {
                    vb = 1e12;
                }
                // Larger age = earlier date.
                va = -va;
                vb = -vb;
            }
            va.partial_cmp(&vb).unwrap_or(std::cmp::Ordering::Equal)
        };
        if ord == std::cmp::Ordering::Equal {
            return a.t.name().to_lowercase().cmp(&b.t.name().to_lowercase());
        }
        if q.desc { ord.reverse() } else { ord }
    });
    if q.limit > 0 && out.len() > q.limit {
        out.truncate(q.limit);
    }
    out.into_iter().map(|x| x.t.clone()).collect()
}

/// A ready-made smart playlist.
pub struct Preset {
    pub name: &'static str,
    /// How the playlist is made.
    pub desc: &'static str,
    pub query: fn() -> Query,
}

fn rule(field: Field, op: Op, value: &str) -> Rule {
    Rule {
        field,
        op,
        value: value.into(),
    }
}

fn q(rules: Vec<Rule>, sort: Field, desc: bool, limit: usize) -> Query {
    Query {
        match_any: false,
        rules,
        sort: Some(sort),
        desc,
        limit,
    }
}

/// Starting points for new smart playlists.
pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Most played",
        desc: "Your most played songs, from the top.",
        query: || {
            q(
                vec![rule(Field::Plays, Op::AtLeast, "1")],
                Field::Plays,
                true,
                50,
            )
        },
    },
    Preset {
        name: "Recently played",
        desc: "Songs you played in the last 7 days, newest first.",
        query: || {
            q(
                vec![rule(Field::LastPlayed, Op::Within, "7")],
                Field::LastPlayed,
                true,
                0,
            )
        },
    },
    Preset {
        name: "Never played",
        desc: "Songs in your library you have not played yet.",
        query: || Query {
            rules: vec![rule(Field::Plays, Op::Equal, "0")],
            ..Default::default()
        },
    },
    Preset {
        name: "Forgotten favorites",
        desc: "Songs you played at least 3 times but not in the last 60 days.",
        query: || {
            q(
                vec![
                    rule(Field::Plays, Op::AtLeast, "3"),
                    rule(Field::LastPlayed, Op::Before, "60"),
                ],
                Field::Plays,
                true,
                0,
            )
        },
    },
    Preset {
        name: "Often skipped",
        desc: "Songs you skip at least half of the times they start.",
        query: || {
            q(
                vec![
                    rule(Field::Skips, Op::AtLeast, "2"),
                    rule(Field::SkipRate, Op::AtLeast, "50"),
                ],
                Field::SkipRate,
                true,
                0,
            )
        },
    },
    Preset {
        name: "Played today",
        desc: "Songs you played today, newest first.",
        query: || {
            q(
                vec![rule(Field::LastPlayed, Op::Within, "1")],
                Field::LastPlayed,
                true,
                0,
            )
        },
    },
    Preset {
        name: "Played this month",
        desc: "Songs you played in the last 30 days, most played first.",
        query: || {
            q(
                vec![rule(Field::LastPlayed, Op::Within, "30")],
                Field::Plays,
                true,
                0,
            )
        },
    },
    Preset {
        name: "New discoveries",
        desc: "Songs you heard for the first time in the last 14 days.",
        query: || {
            q(
                vec![rule(Field::FirstPlayed, Op::Within, "14")],
                Field::FirstPlayed,
                true,
                0,
            )
        },
    },
    Preset {
        name: "Heavy rotation",
        desc: "Songs played at least 5 times, and in the last 30 days.",
        query: || {
            q(
                vec![
                    rule(Field::Plays, Op::AtLeast, "5"),
                    rule(Field::LastPlayed, Op::Within, "30"),
                ],
                Field::Plays,
                true,
                100,
            )
        },
    },
    Preset {
        name: "Fully listened",
        desc: "Songs you usually listen to until the end.",
        query: || {
            q(
                vec![
                    rule(Field::Plays, Op::AtLeast, "1"),
                    rule(Field::Completion, Op::AtLeast, "90"),
                ],
                Field::Completion,
                true,
                0,
            )
        },
    },
    Preset {
        name: "Rarely finished",
        desc: "Songs you play but usually stop before the end.",
        query: || {
            q(
                vec![
                    rule(Field::Plays, Op::AtLeast, "2"),
                    rule(Field::Completion, Op::Less, "40"),
                ],
                Field::Completion,
                false,
                0,
            )
        },
    },
    Preset {
        name: "Long tracks",
        desc: "Songs longer than 10 minutes, longest first.",
        query: || {
            q(
                vec![rule(Field::Length, Op::More, "10m")],
                Field::Length,
                true,
                0,
            )
        },
    },
    Preset {
        name: "Most listened time",
        desc: "The songs you spent the most time listening to.",
        query: || {
            q(
                vec![rule(Field::Listened, Op::More, "0")],
                Field::Listened,
                true,
                50,
            )
        },
    },
    Preset {
        name: "Short tunes",
        desc: "Songs shorter than 2 minutes, shortest first.",
        query: || {
            q(
                vec![
                    rule(Field::Length, Op::Less, "2m"),
                    rule(Field::Length, Op::More, "0"),
                ],
                Field::Length,
                false,
                0,
            )
        },
    },
];

pub fn preset(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Play;

    fn track(path: &str, title: &str, secs: i64) -> Track {
        Track {
            path: path.into(),
            title: title.into(),
            format: "XM".into(),
            duration_ms: secs * 1000,
            ..Default::default()
        }
    }

    fn no_stats(p: &str) -> stats::Track {
        stats::Track::new(p)
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90s"), Some(90.0));
        assert_eq!(parse_duration("2m"), Some(120.0));
        assert_eq!(parse_duration("1h30m"), Some(5400.0));
        assert_eq!(parse_duration("45"), Some(45.0));
        assert_eq!(parse_duration("500ms"), Some(0.5));
        assert_eq!(parse_duration("x"), None);
        assert_eq!(parse_duration("5q"), None);
        assert_eq!(parse_duration(""), None);
    }

    #[test]
    fn text_and_number_rules() {
        let ts = vec![
            track("/m/a.xm", "Alpha", 60),
            track("/m/b.xm", "Beta", 400),
            track("/m/c.xm", "alpine", 30),
        ];
        let q1 = Query {
            rules: vec![rule(Field::Title, Op::Contains, "alp")],
            ..Default::default()
        };
        let r = evaluate(&q1, &ts, &no_stats, 0);
        assert_eq!(
            r.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            vec!["Alpha", "alpine"]
        );
        let q2 = Query {
            rules: vec![rule(Field::Length, Op::More, "5m")],
            ..Default::default()
        };
        assert_eq!(evaluate(&q2, &ts, &no_stats, 0).len(), 1);
        let q3 = Query {
            match_any: true,
            rules: vec![
                rule(Field::Title, Op::Is, "beta"),
                rule(Field::Length, Op::Less, "45"),
            ],
            ..Default::default()
        };
        assert_eq!(evaluate(&q3, &ts, &no_stats, 0).len(), 2);
    }

    #[test]
    fn invalid_rules_match_nothing_and_do_not_validate() {
        let ts = vec![track("/m/a.xm", "A", 1)];
        let bad = Query {
            rules: vec![rule(Field::Plays, Op::AtLeast, "many")],
            ..Default::default()
        };
        assert!(bad.validate().is_err());
        assert!(evaluate(&bad, &ts, &no_stats, 0).is_empty());
        let wrong_op = Query {
            rules: vec![rule(Field::Title, Op::More, "1")],
            ..Default::default()
        };
        assert!(wrong_op.validate().is_err());
    }

    #[test]
    fn sorting_limits_and_age() {
        let s = stats::Stats::new();
        let now = 1_000_000_000;
        let mk = |id: &str, ago_days: i64, plays: i64| {
            for i in 0..plays {
                s.add(Play {
                    start: now - ago_days * 86400 + i,
                    id: id.into(),
                    path: format!("/m/{id}.xm"),
                    title: id.into(),
                    length_ms: 1000,
                    listened_ms: 1000,
                    reason: "finished".into(),
                    ..Default::default()
                });
            }
        };
        mk("a", 1, 5);
        mk("b", 10, 3);
        mk("c", 100, 9);
        let ts = vec![
            track("/m/a.xm", "a", 1),
            track("/m/b.xm", "b", 1),
            track("/m/c.xm", "c", 1),
            track("/m/d.xm", "d", 1),
        ];
        let st = |p: &str| s.track(p);
        let recent = Query {
            rules: vec![rule(Field::LastPlayed, Op::Within, "30")],
            sort: Some(Field::LastPlayed),
            desc: true,
            ..Default::default()
        };
        let r = evaluate(&recent, &ts, &st, now);
        assert_eq!(
            r.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        let never = Query {
            rules: vec![rule(Field::Plays, Op::Equal, "0")],
            ..Default::default()
        };
        assert_eq!(evaluate(&never, &ts, &st, now)[0].title, "d");
        let old = Query {
            rules: vec![rule(Field::LastPlayed, Op::Before, "60")],
            ..Default::default()
        };
        assert_eq!(evaluate(&old, &ts, &st, now).len(), 2); // c and never-played d
        let top = Query {
            rules: vec![rule(Field::Plays, Op::AtLeast, "1")],
            sort: Some(Field::Plays),
            desc: true,
            limit: 2,
            ..Default::default()
        };
        assert_eq!(
            evaluate(&top, &ts, &st, now)
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            vec!["c", "a"]
        );
    }

    #[test]
    fn broken_tracks_are_left_out_and_presets_validate() {
        let mut t = track("/m/a.xm", "A", 1);
        t.error = "bad".into();
        let q = Query::default();
        assert!(evaluate(&q, &[t], &no_stats, 0).is_empty());
        for p in PRESETS {
            assert!((p.query)().validate().is_ok(), "{}", p.name);
        }
    }

    #[test]
    fn json_matches_the_go_format() {
        let q = (preset("Forgotten favorites").unwrap().query)();
        let j = serde_json::to_string(&q).unwrap();
        assert!(
            j.contains(r#""field":"last_played","op":"before","value":"60""#),
            "{j}"
        );
        let back: Query = serde_json::from_str(&j).unwrap();
        assert_eq!(back, q);
    }
}
