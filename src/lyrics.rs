//! Reads song lyrics: from the file's tags (through mozvox-core) or from files
//! next to the song: LRC (with the Enhanced LRC word timings; .lrc, .elrc,
//! .lrc8), SRT, SNC and plain text. Synced lyrics carry a time per line, and
//! per word when the file has them.

use std::path::Path;
use std::time::Duration;

/// A timed part of a line (Enhanced LRC).
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub at: Duration,
    /// Including its trailing space, if any.
    pub text: String,
}

/// One line of lyrics; `at` is None for unsynced lyrics.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub at: Option<Duration>,
    pub text: String,
    /// Empty without word timings.
    pub words: Vec<Word>,
}

/// A song's lines, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub synced: bool,
    /// Where they came from, e.g. "tags" or "song.lrc".
    pub source: String,
}

impl Lyrics {
    /// The index of the line sung at `pos`, or None (before the first, or unsynced).
    pub fn current(&self, pos: Duration) -> Option<usize> {
        if !self.synced {
            return None;
        }
        let i = self
            .lines
            .partition_point(|l| l.at.is_some_and(|a| a <= pos));
        i.checked_sub(1)
    }

    /// The lyrics as plain text, one line per line, without timings.
    pub fn text(&self) -> String {
        let mut b = String::new();
        for l in &self.lines {
            b.push_str(&l.text);
            b.push('\n');
        }
        b
    }

    /// The lyrics as an LRC file: with line timings when synced, else the plain text.
    pub fn lrc(&self) -> String {
        if !self.synced {
            return self.text();
        }
        let mut b = String::new();
        for l in &self.lines {
            b.push_str(&stamp_text(l.at.unwrap_or_default(), '[', ']'));
            b.push_str(&l.text);
            b.push('\n');
        }
        b
    }

    /// Whether any line has word timings.
    pub fn has_words(&self) -> bool {
        self.lines.iter().any(|l| !l.words.is_empty())
    }

    /// The lyrics as an Enhanced LRC file: with the timings of words where
    /// there are some, else as LRC.
    pub fn elrc(&self) -> String {
        if !self.synced || !self.has_words() {
            return self.lrc();
        }
        let mut b = String::new();
        for l in &self.lines {
            b.push_str(&stamp_text(l.at.unwrap_or_default(), '[', ']'));
            if l.words.is_empty() {
                b.push_str(&l.text);
            }
            for w in &l.words {
                b.push_str(&stamp_text(w.at, '<', '>'));
                b.push_str(&w.text);
            }
            b.push('\n');
        }
        b
    }

    /// The lyrics as SubRip subtitles, each line shown until the next one
    /// starts (a last line, or one before a long pause, for a few seconds);
    /// plain text when not synced.
    pub fn srt(&self) -> String {
        if !self.synced {
            return self.text();
        }
        let clock = |d: Duration| {
            let ms = d.as_millis();
            format!(
                "{:02}:{:02}:{:02},{:03}",
                ms / 3_600_000,
                ms / 60_000 % 60,
                ms / 1000 % 60,
                ms % 1000
            )
        };
        let hold = Duration::from_secs(6);
        let mut b = String::new();
        for (i, l) in self.lines.iter().enumerate() {
            let at = l.at.unwrap_or_default();
            let mut end = at + hold;
            if let Some(next) = self.lines.get(i + 1) {
                end = end.min(
                    next.at
                        .unwrap_or_default()
                        .max(at + Duration::from_millis(500)),
                );
            }
            b.push_str(&format!(
                "{}\n{} --> {}\n{}\n\n",
                i + 1,
                clock(at),
                clock(end),
                l.text
            ));
        }
        b
    }
}

fn stamp_text(d: Duration, open: char, close: char) -> String {
    let cs = (d.as_millis() as f64 / 10.0).round() as u64;
    format!(
        "{open}{:02}:{:02}.{:02}{close}",
        cs / 6000,
        cs / 100 % 60,
        cs % 100
    )
}

/// The lyrics file extensions looked for next to a song, in order of preference.
pub const SIDECARS: &[&str] = &[".lrc", ".elrc", ".lrc8", ".srt", ".snc", ".txt"];

/// Looks for a lyrics file named like the song (the extension's case aside)
/// and parses the best one: synced before unsynced.
pub fn find_file(song: &str) -> Option<Lyrics> {
    let song = Path::new(song);
    let dir = song.parent()?;
    let stem = song.file_stem()?.to_string_lossy().into_owned();
    let entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    let mut plain_found: Option<Lyrics> = None;
    for ext in SIDECARS {
        for e in &entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let p = Path::new(&name);
            let this_ext = p
                .extension()
                .map(|x| format!(".{}", x.to_string_lossy()))
                .unwrap_or_default();
            if !this_ext.eq_ignore_ascii_case(ext)
                || p.file_stem()
                    .map(|s| s.to_string_lossy() != stem)
                    .unwrap_or(true)
            {
                continue;
            }
            if e.file_type().map(|t| t.is_dir()).unwrap_or(true) {
                continue;
            }
            let Ok(data) = std::fs::read(e.path()) else {
                continue;
            };
            let Some(l) = parse(&name, &data) else {
                continue;
            };
            if l.synced {
                return Some(l);
            }
            if plain_found.is_none() {
                plain_found = Some(l);
            }
        }
    }
    plain_found
}

/// The small scanners the formats need, written by hand (they replace regular
/// expressions, which cost half a megabyte of binary). Digits are ASCII
/// only. All delimiters are ASCII, so byte offsets are always on character
/// boundaries.
mod scan {
    use std::time::Duration;

    /// A run of ASCII digits at `i`, up to `max` of them (greedy), at least `min`: its end.
    fn digits(b: &[u8], i: usize, min: usize, max: usize) -> Option<usize> {
        let mut j = i;
        while j < b.len() && j - i < max && b[j].is_ascii_digit() {
            j += 1;
        }
        (j - i >= min).then_some(j)
    }

    fn num(b: &[u8], from: usize, to: usize) -> u64 {
        std::str::from_utf8(&b[from..to])
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    /// `open` mm:ss[.xx] `close` at `i`: `[01:02]`, `[01:02.5]`, `[1:2:345]`.
    /// Minutes have 1 to 3 digits, seconds 1 or 2, the optional fraction
    /// (after `.` or `:`) 1 to 3: ".5" is 500 ms, ".05" 50 ms. Returns the time
    /// and where the stamp ends.
    pub fn stamp_at(b: &[u8], i: usize, open: u8, close: u8) -> Option<(Duration, usize)> {
        if b.get(i) != Some(&open) {
            return None;
        }
        let m_end = digits(b, i + 1, 1, 3)?;
        if b.get(m_end) != Some(&b':') {
            return None;
        }
        let s_end = digits(b, m_end + 1, 1, 2)?;
        let secs = Duration::from_secs(num(b, i + 1, m_end) * 60 + num(b, m_end + 1, s_end));
        // With a fraction (after `.` or `:`) ...
        if matches!(b.get(s_end), Some(b'.') | Some(b':')) {
            if let Some(f_end) = digits(b, s_end + 1, 1, 3) {
                if b.get(f_end) == Some(&close) {
                    return Some((
                        secs + Duration::from_millis(scale_millis(
                            num(b, s_end + 1, f_end),
                            f_end - s_end - 1,
                        )),
                        f_end + 1,
                    ));
                }
            }
        }
        // ... or without.
        (b.get(s_end) == Some(&close)).then_some((secs, s_end + 1))
    }

    /// A fraction of a second written with `digits` digits, in milliseconds.
    fn scale_millis(mut f: u64, digits: usize) -> u64 {
        for _ in digits..3 {
            f *= 10;
        }
        f
    }

    /// The first stamp anywhere in `s`: where it starts and ends, and its time.
    pub fn find_stamp(s: &str, open: u8, close: u8) -> Option<(usize, usize, Duration)> {
        let b = s.as_bytes();
        (0..b.len())
            .filter(|&i| b[i] == open)
            .find_map(|i| stamp_at(b, i, open, close).map(|(d, e)| (i, e, d)))
    }

    /// Every stamp of `s`, left to right, none overlapping.
    pub fn stamps(s: &str, open: u8, close: u8) -> Vec<(usize, usize, Duration)> {
        let b = s.as_bytes();
        let (mut out, mut i) = (Vec::new(), 0);
        while i < b.len() {
            match stamp_at(b, i, open, close) {
                Some((d, e)) => {
                    out.push((i, e, d));
                    i = e;
                }
                None => i += 1,
            }
        }
        out
    }

    /// `s` without its `<mm:ss.xx>` word stamps.
    pub fn strip_word_stamps(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for (a, e, _) in stamps(s, b'<', b'>') {
            out.push_str(&s[last..a]);
            last = e;
        }
        out.push_str(&s[last..]);
        out
    }

    /// A whole line like `[ar:Artist]`: the key (letters or `#`) and the value
    /// (anything but `]`, colons included).
    pub fn lrc_tag(s: &str) -> Option<(&str, &str)> {
        let inner = s.strip_prefix('[')?.strip_suffix(']')?;
        let (key, value) = inner.split_once(':')?;
        let key_ok = !key.is_empty() && key.bytes().all(|c| c.is_ascii_alphabetic() || c == b'#');
        (key_ok && !value.contains(']')).then_some((key, value))
    }

    /// `h:mm:ss,mmm -->` anywhere in `s` (`.` may stand for `,`): the time of its start.
    /// Hours are any number of digits, minutes and seconds two, the fraction 1 to 3.
    pub fn srt_start(s: &str) -> Option<Duration> {
        let b = s.as_bytes();
        for i in 0..b.len() {
            if !b[i].is_ascii_digit() {
                continue;
            }
            // A start inside a run of digits is tried too, by the loop.
            let h_end = digits(b, i, 1, usize::MAX).unwrap_or(i + 1);
            if let Some(d) = srt_at(b, i, h_end) {
                return Some(d);
            }
        }
        None
    }

    fn srt_at(b: &[u8], i: usize, h_end: usize) -> Option<Duration> {
        if b.get(h_end) != Some(&b':') {
            return None;
        }
        let m_end = digits(b, h_end + 1, 2, 2)?;
        if b.get(m_end) != Some(&b':') {
            return None;
        }
        let s_end = digits(b, m_end + 1, 2, 2)?;
        if !matches!(b.get(s_end), Some(b',') | Some(b'.')) {
            return None;
        }
        let f_end = digits(b, s_end + 1, 1, 3)?;
        let mut j = f_end;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if !b[j..].starts_with(b"-->") {
            return None;
        }
        let ms = scale_millis(num(b, s_end + 1, f_end), f_end - s_end - 1);
        Some(Duration::from_millis(
            num(b, i, h_end)
                .saturating_mul(3_600_000)
                .saturating_add(num(b, h_end + 1, m_end) * 60_000)
                .saturating_add(num(b, m_end + 1, s_end) * 1000)
                .saturating_add(ms),
        ))
    }

    /// `s` without subtitle markup: `<…>` and `{…}` spans (`<i>`, `{\an8}`).
    pub fn strip_markup(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(i) = rest.find(['<', '{']) {
            let close = if rest.as_bytes()[i] == b'<' { '>' } else { '}' };
            match rest[i + 1..].find(close) {
                Some(j) => {
                    out.push_str(&rest[..i]);
                    rest = &rest[i + 1 + j + 1..];
                }
                None => {
                    // An opener with no closer is text; so may be what follows it.
                    out.push_str(&rest[..=i]);
                    rest = &rest[i + 1..];
                }
            }
        }
        out.push_str(rest);
        out
    }
}

/// Reads a lyrics file; `name`'s extension picks the format, and timestamps in
/// the text are recognised whatever it is.
pub fn parse(name: &str, data: &[u8]) -> Option<Lyrics> {
    let text = decode(data);
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut l = if ext == "srt"
        || (scan::srt_start(&text).is_some() && scan::find_stamp(&text, b'[', b']').is_none())
    {
        parse_srt(&text)
    } else if scan::find_stamp(&text, b'[', b']').is_some() {
        parse_lrc(&text)
    } else {
        plain(&text)
    };
    if l.lines.is_empty() {
        return None;
    }
    l.source = Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Some(l)
}

/// Reads lyrics kept in a tag: LRC if it has timestamps, else plain text.
pub fn from_text(text: &str, source: &str) -> Option<Lyrics> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut l = if scan::find_stamp(text, b'[', b']').is_some() {
        parse_lrc(text)
    } else {
        plain(text)
    };
    if l.lines.is_empty() {
        return None;
    }
    l.source = source.into();
    Some(l)
}

fn plain(text: &str) -> Lyrics {
    let mut lines: Vec<Line> = normalize(text)
        .split('\n')
        .map(|s| Line {
            at: None,
            text: s.trim().into(),
            words: vec![],
        })
        .collect();
    // Drop blank lines at the ends.
    while lines.first().is_some_and(|l| l.text.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.text.is_empty()) {
        lines.pop();
    }
    Lyrics {
        lines,
        synced: false,
        source: String::new(),
    }
}

fn normalize(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Reads LRC: "[mm:ss.xx]text" lines (several stamps may share a line),
/// Enhanced LRC "<mm:ss.xx>" word stamps, and the [offset:ms] tag.
pub fn parse_lrc(text: &str) -> Lyrics {
    let mut l = Lyrics {
        synced: true,
        ..Default::default()
    };
    let mut offset: i64 = 0; // ms; a positive offset shows the lyrics sooner
    for raw in normalize(text).split('\n') {
        let mut s = raw.trim();
        if let Some((key, value)) = scan::lrc_tag(s) {
            if scan::find_stamp(s, b'[', b']').is_none() {
                if key.eq_ignore_ascii_case("offset") {
                    if let Ok(ms) = value.trim().parse::<i64>() {
                        offset = ms;
                    }
                }
                continue;
            }
        }
        let mut stamps: Vec<Duration> = Vec::new();
        while let Some((d, end)) = scan::stamp_at(s.as_bytes(), 0, b'[', b']') {
            stamps.push(d);
            s = &s[end..];
        }
        if stamps.is_empty() {
            continue;
        }
        let words = parse_words(s, stamps[0]);
        let body = scan::strip_word_stamps(s).trim().to_string();
        let shift = |d: Duration| -> Duration {
            let ms = d.as_millis() as i64 - offset;
            Duration::from_millis(ms.max(0) as u64)
        };
        for &at in &stamps {
            let mut line = Line {
                at: Some(shift(at)),
                text: body.clone(),
                words: vec![],
            };
            for w in &words {
                line.words.push(Word {
                    at: shift(w.at + (at - stamps[0])),
                    text: w.text.clone(),
                });
            }
            l.lines.push(line);
        }
    }
    l.lines.sort_by_key(|x| x.at); // stable
    l
}

/// Splits "<00:01.00>Hel<00:01.50>lo <00:02.00>world" into timed words; empty
/// without word stamps. Text before the first word stamp is sung at the
/// line's own time.
fn parse_words(s: &str, line_at: Duration) -> Vec<Word> {
    let locs = scan::stamps(s, b'<', b'>');
    let Some(first) = locs.first() else {
        return vec![];
    };
    let mut out = Vec::new();
    let lead = &s[..first.0];
    if !lead.trim().is_empty() {
        out.push(Word {
            at: line_at,
            text: lead.into(),
        });
    }
    for (i, (_, end, at)) in locs.iter().enumerate() {
        let to = locs.get(i + 1).map(|n| n.0).unwrap_or(s.len());
        let text = &s[*end..to];
        if !text.is_empty() {
            out.push(Word {
                at: *at,
                text: text.into(),
            });
        }
    }
    out
}

/// Reads SubRip subtitles: numbered blocks of "start --> end" and text.
pub fn parse_srt(text: &str) -> Lyrics {
    let mut l = Lyrics {
        synced: true,
        ..Default::default()
    };
    for block in normalize(text).split("\n\n") {
        let mut at: Option<Duration> = None;
        let mut lines: Vec<String> = Vec::new();
        for s in block.trim().split('\n') {
            if at.is_none() {
                if let Some(d) = scan::srt_start(s) {
                    at = Some(d);
                    continue;
                }
            }
            if at.is_some() {
                // Subtitle markup (<i>, {\an8}) is not lyrics.
                lines.push(scan::strip_markup(s).trim().to_string());
            }
        }
        if let Some(at) = at {
            l.lines.push(Line {
                at: Some(at),
                text: lines.join(" "),
                words: vec![],
            });
        }
    }
    l
}

/// Turns lyrics bytes into text: UTF-8 or UTF-16 by their byte order mark,
/// UTF-8 if valid, else a Windows code page: Arabic (Windows-1256) when most
/// letters are high bytes, as in Persian and Arabic lyrics files, Western
/// (Windows-1252) otherwise.
pub fn decode(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if b.starts_with(&[0xff, 0xfe]) {
        return encoding_rs::UTF_16LE
            .decode_without_bom_handling(&b[2..])
            .0
            .into_owned();
    }
    if b.starts_with(&[0xfe, 0xff]) {
        return encoding_rs::UTF_16BE
            .decode_without_bom_handling(&b[2..])
            .0
            .into_owned();
    }
    if let Ok(s) = std::str::from_utf8(b) {
        return s.into();
    }
    let (mut high, mut letters) = (0, 0);
    for &c in b {
        if c >= 0xc0 {
            high += 1;
            letters += 1;
        } else if c.is_ascii_alphabetic() {
            letters += 1;
        }
    }
    let enc = if letters > 0 && high * 2 > letters {
        encoding_rs::WINDOWS_1256
    } else {
        encoding_rs::WINDOWS_1252
    };
    enc.decode_without_bom_handling(b).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn parses_lrc_with_several_stamps_and_offset() {
        let l = parse_lrc("[ar:x]\n[offset:500]\n[00:01.00][00:03.50]La la\n[00:02.5]Next\n");
        assert!(l.synced);
        let got: Vec<_> = l
            .lines
            .iter()
            .map(|x| (x.at.unwrap().as_millis(), x.text.as_str()))
            .collect();
        assert_eq!(got, vec![(500, "La la"), (2000, "Next"), (3000, "La la")]);
    }

    #[test]
    fn parses_enhanced_lrc_words() {
        let l = parse_lrc("[00:01.00]<00:01.00>Hel<00:01.50>lo <00:02.00>world\n");
        let w = &l.lines[0].words;
        assert_eq!(
            w.iter()
                .map(|x| (x.at.as_millis(), x.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(1000, "Hel"), (1500, "lo "), (2000, "world")]
        );
        assert_eq!(l.lines[0].text, "Hello world");
        assert!(l.has_words());
        assert!(l.elrc().contains("<00:01.50>lo "));
    }

    #[test]
    fn current_line_follows_the_position() {
        let l = parse_lrc("[00:01.00]a\n[00:05.00]b\n");
        assert_eq!(l.current(ms(0)), None);
        assert_eq!(l.current(ms(1000)), Some(0));
        assert_eq!(l.current(ms(4999)), Some(0));
        assert_eq!(l.current(ms(9000)), Some(1));
        assert_eq!(plain("x").current(ms(5)), None);
    }

    #[test]
    fn srt_and_conversions() {
        let l = parse("a.srt", b"1\n00:00:01,000 --> 00:00:03,000\n<i>Hello</i>\nthere\n\n2\n00:00:04,500 --> 00:00:06,000\nBye\n").unwrap();
        assert_eq!(l.lines[0].text, "Hello there");
        assert_eq!(l.lines[1].at, Some(ms(4500)));
        assert_eq!(l.lrc(), "[00:01.00]Hello there\n[00:04.50]Bye\n");
        let srt = l.srt();
        assert!(srt.contains("00:00:01,000 --> 00:00:04,500"), "{srt}");
        assert!(srt.contains("00:00:04,500 --> 00:00:10,500"), "{srt}");
        assert_eq!(l.text(), "Hello there\nBye\n");
    }

    #[test]
    fn plain_text_is_trimmed() {
        let l = from_text("\n\n  one \r\ntwo\n\n", "tags").unwrap();
        assert!(!l.synced);
        assert_eq!(l.text(), "one\ntwo\n");
        assert_eq!(l.source, "tags");
        assert!(from_text("  \n ", "tags").is_none());
        assert_eq!(l.lrc(), l.text());
    }

    #[test]
    fn decodes_encodings() {
        assert_eq!(decode(b"\xef\xbb\xbfhi"), "hi");
        assert_eq!(decode(&[0xff, 0xfe, b'h', 0, b'i', 0]), "hi");
        assert_eq!(decode(&[0xfe, 0xff, 0, b'h', 0, b'i']), "hi");
        assert_eq!(decode("héllo".as_bytes()), "héllo");
        assert_eq!(decode(b"caf\xe9"), "café"); // Windows-1252
        assert_eq!(decode(&[0xe3, 0xd1, 0xcd, 0xc8, 0xc7]), "مرحبا"); // Windows-1256
    }

    #[test]
    fn finds_sidecar_files_preferring_synced() {
        let d = std::env::temp_dir().join(format!("mozvox-lyr-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("song.TXT"), "plain words").unwrap();
        let song = d.join("song.xm");
        let l = find_file(song.to_str().unwrap()).unwrap();
        assert!(!l.synced && l.source == "song.TXT");
        std::fs::write(d.join("song.lrc"), "[00:01.00]synced").unwrap();
        let l = find_file(song.to_str().unwrap()).unwrap();
        assert!(l.synced && l.source == "song.lrc");
        assert!(find_file(d.join("other.xm").to_str().unwrap()).is_none());
        std::fs::remove_dir_all(d).ok();
    }
}

/// The scanners against the regular expressions they replaced.
#[cfg(test)]
mod scan_tests {
    use super::scan;
    use rand::{Rng, SeedableRng, rngs::StdRng};
    use regex::Regex;
    use std::time::Duration;

    fn re(p: &str) -> Regex {
        Regex::new(p).unwrap()
    }

    // (?-u:...) keeps `\d` and `\s` ASCII, as the scanners do.
    fn lrc() -> Regex {
        re(r"\[((?-u:\d){1,3}):((?-u:\d){1,2})(?:[.:]((?-u:\d){1,3}))?\]")
    }

    fn word() -> Regex {
        re(r"<((?-u:\d){1,3}):((?-u:\d){1,2})(?:[.:]((?-u:\d){1,3}))?>")
    }

    fn time_of(c: &regex::Captures) -> Duration {
        let min: u64 = c[1].parse().unwrap();
        let sec: u64 = c[2].parse().unwrap();
        let mut d = Duration::from_secs(min * 60 + sec);
        if let Some(f) = c.get(3) {
            let mut v: u64 = f.as_str().parse().unwrap();
            for _ in f.as_str().len()..3 {
                v *= 10;
            }
            d += Duration::from_millis(v);
        }
        d
    }

    /// Text made of the characters the patterns care about, so that near-misses are common.
    fn sample(rng: &mut StdRng) -> String {
        const PARTS: &[&str] = &[
            "[",
            "]",
            "<",
            ">",
            "{",
            "}",
            ":",
            ".",
            ",",
            " ",
            "\t",
            "-->",
            "--",
            "-",
            "0",
            "1",
            "2",
            "5",
            "9",
            "12",
            "345",
            "6789",
            "00:01.00",
            "[00:01.00]",
            "[1:2]",
            "<01:02.5>",
            "ab",
            "ar",
            "#",
            "é",
            "۱۲",
            "٣",
            "\n",
            "x",
            "offset",
        ];
        (0..rng.random_range(0..14))
            .map(|_| PARTS[rng.random_range(0..PARTS.len())])
            .collect()
    }

    #[test]
    fn stamps_match_the_regex() {
        let mut rng = StdRng::seed_from_u64(1);
        let (lrc, word) = (lrc(), word());
        for _ in 0..30_000 {
            let s = sample(&mut rng);
            let want = lrc.captures(&s).map(|c| {
                (
                    c.get(0).unwrap().start(),
                    c.get(0).unwrap().end(),
                    time_of(&c),
                )
            });
            assert_eq!(scan::find_stamp(&s, b'[', b']'), want, "{s:?}");
            let want: Vec<_> = word
                .captures_iter(&s)
                .map(|c| {
                    (
                        c.get(0).unwrap().start(),
                        c.get(0).unwrap().end(),
                        time_of(&c),
                    )
                })
                .collect();
            assert_eq!(scan::stamps(&s, b'<', b'>'), want, "{s:?}");
            assert_eq!(
                scan::strip_word_stamps(&s),
                word.replace_all(&s, ""),
                "{s:?}"
            );
            // A stamp at the very start, as the line parser asks for.
            let want = lrc
                .captures(&s)
                .filter(|c| c.get(0).unwrap().start() == 0)
                .map(|c| (time_of(&c), c.get(0).unwrap().end()));
            assert_eq!(scan::stamp_at(s.as_bytes(), 0, b'[', b']'), want, "{s:?}");
        }
    }

    #[test]
    fn tags_match_the_regex() {
        let mut rng = StdRng::seed_from_u64(2);
        let tag = re(r"^\[([a-zA-Z#]+):([^\]]*)\]$");
        for _ in 0..30_000 {
            let s = sample(&mut rng);
            let want = tag.captures(&s).map(|c| {
                (
                    c.get(1).unwrap().as_str().to_string(),
                    c.get(2).unwrap().as_str().to_string(),
                )
            });
            assert_eq!(
                scan::lrc_tag(&s).map(|(k, v)| (k.to_string(), v.to_string())),
                want,
                "{s:?}"
            );
        }
        for s in [
            "[ar:x]",
            "[offset:+500]",
            "[a:b:c]",
            "[:x]",
            "[a b:c]",
            "[a:]",
            "[#:1]",
            "[ar:x]y",
            "[ar:x]]",
        ] {
            let want = tag
                .captures(s)
                .map(|c| (c[1].to_string(), c[2].to_string()));
            assert_eq!(
                scan::lrc_tag(s).map(|(k, v)| (k.to_string(), v.to_string())),
                want,
                "{s:?}"
            );
        }
    }

    #[test]
    fn srt_times_match_the_regex() {
        let mut rng = StdRng::seed_from_u64(3);
        let srt = re(r"((?-u:\d)+):((?-u:\d){2}):((?-u:\d){2})[,.]((?-u:\d){1,3})(?-u:\s)*-->");
        let want_of = |s: &str| {
            srt.captures(s).map(|c| {
                let n = |i: usize| c[i].parse::<u64>().unwrap_or(0);
                let ms: u64 = format!("{}00", &c[4])[..3].parse().unwrap();
                Duration::from_millis(n(1) * 3_600_000 + n(2) * 60_000 + n(3) * 1000 + ms)
            })
        };
        for _ in 0..30_000 {
            let s = sample(&mut rng);
            assert_eq!(scan::srt_start(&s), want_of(&s), "{s:?}");
        }
        for s in [
            "00:00:01,000 --> 00:00:03,000",
            "1:02:03.5 -->",
            "10:02:03,5\t -->x",
            "00:00:01,0000 -->",
            "00:0:01,000 -->",
            "99999:59:59,999 --> 1",
            "x 5 00:00:01,000-->",
            "12:34:56,789 - ->",
        ] {
            assert_eq!(scan::srt_start(s), want_of(s), "{s:?}");
        }
    }

    #[test]
    fn markup_is_stripped_like_the_regex() {
        let mut rng = StdRng::seed_from_u64(4);
        let markup = re(r"<[^>]*>|\{[^}]*\}");
        for _ in 0..30_000 {
            let s = sample(&mut rng);
            assert_eq!(scan::strip_markup(&s), markup.replace_all(&s, ""), "{s:?}");
        }
        for s in [
            "<i>Hi</i>",
            "{\\an8}Up",
            "a < b and c > d",
            "<a{b>c}",
            "{a<b}c>",
            "x<",
            "<>",
            "{}{",
            "é<i>ü</i>",
        ] {
            assert_eq!(scan::strip_markup(s), markup.replace_all(s, ""), "{s:?}");
        }
    }

    #[test]
    fn digits_are_ascii_only() {
        assert!(scan::find_stamp("[۰۱:۰۲]", b'[', b']').is_none());
        assert!(scan::srt_start("۰۰:۰۰:۰۱,۰۰۰ -->").is_none());
    }

    #[test]
    fn edge_cases() {
        let ms = Duration::from_millis;
        assert_eq!(
            scan::find_stamp("[1:2]", b'[', b']'),
            Some((0, 5, ms(62_000)))
        );
        assert_eq!(
            scan::find_stamp("x[123:45.678]y", b'[', b']'),
            Some((1, 13, ms(123 * 60_000 + 45_678)))
        );
        assert_eq!(
            scan::find_stamp("[00:01:500]", b'[', b']'),
            Some((0, 11, ms(1_500)))
        );
        assert_eq!(scan::find_stamp("[1234:00]", b'[', b']'), None);
        assert_eq!(scan::find_stamp("[00:100]", b'[', b']'), None);
        assert_eq!(scan::find_stamp("[00:01.1234]", b'[', b']'), None);
        assert_eq!(scan::find_stamp("[00:01.]", b'[', b']'), None);
        assert_eq!(scan::find_stamp("[00:01", b'[', b']'), None);
        assert_eq!(scan::find_stamp("", b'[', b']'), None);
        // The second one is the first that is whole.
        assert_eq!(
            scan::find_stamp("[0:0[00:02]", b'[', b']'),
            Some((4, 11, ms(2_000)))
        );
        assert_eq!(scan::strip_word_stamps("<00:01.00>a<00:02.00>b"), "ab");
        assert_eq!(scan::stamps("[00:01][00:02]x[00:03]", b'[', b']').len(), 3);
    }
}
