//! Small helpers shared by the modules.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Civil date and time (UTC) of a Unix time: year, month, day, hour, minute, second.
pub fn civil(t: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    // Howard Hinnant's days-to-civil.
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (secs / 3600) as u32,
        (secs / 60 % 60) as u32,
        (secs % 60) as u32,
    )
}

pub fn rfc3339_now() -> String {
    let (y, mo, d, h, mi, s) = civil(unix_now());
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

pub fn clock_now() -> String {
    let (_, _, _, h, mi, s) = civil(unix_now());
    format!("{h:02}:{mi:02}:{s:02}")
}

/// Formats a length as m:ss (h:mm:ss over an hour).
pub fn clock(d: Duration) -> String {
    let t = d.as_secs_f64().round() as u64;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        format!("{}:{:02}", t / 60, t % 60)
    }
}

/// A length for a list: "–" when unknown.
pub fn length_text(d: Duration) -> String {
    if d.is_zero() { "–".into() } else { clock(d) }
}

/// A count for a narrow place: 999, 1k, 1.2k, 17.1k, 123k, 1.5M.
pub fn short_count(n: usize) -> String {
    fn scaled(n: usize, unit: usize, suffix: &str) -> String {
        let tenths = n * 10 / unit;
        if tenths >= 1000 || tenths % 10 == 0 {
            format!("{}{suffix}", tenths / 10)
        } else {
            format!("{}.{}{suffix}", tenths / 10, tenths % 10)
        }
    }
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => scaled(n, 1_000, "k"),
        _ => scaled(n, 1_000_000, "M"),
    }
}

/// A number with thousands separated: 17,134.
pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { one.into() } else { many.into() }
}

/// Writes a file atomically (a temporary file, then a rename).
pub fn write_atomic(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

/// Writes a value as JSON, ignoring failures (state that is only a convenience).
pub fn write_json<T: serde::Serialize>(path: &std::path::Path, v: &T) {
    if let Ok(data) = serde_json::to_vec(v) {
        let _ = write_atomic(path, &data);
    }
}

/// Lower-cased file extension without the dot.
pub fn ext_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn base_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn dir_name(path: &str) -> String {
    std::path::Path::new(path)
        .parent()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Unix time in nanoseconds as a JSON RFC 3339 timestamp.
pub mod rfc3339 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn format(nanos: i64) -> String {
        let secs = nanos.div_euclid(1_000_000_000);
        let frac = nanos.rem_euclid(1_000_000_000);
        let (y, mo, d, h, mi, s) = super::civil(secs);
        let mut out = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}");
        if frac != 0 {
            let f = format!("{frac:09}");
            out.push('.');
            out.push_str(f.trim_end_matches('0'));
        }
        out.push('Z');
        out
    }

    fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    pub fn parse(s: &str) -> Option<i64> {
        let b = s.as_bytes();
        if b.len() < 20
            || b[4] != b'-'
            || b[7] != b'-'
            || !(b[10] == b'T' || b[10] == b't' || b[10] == b' ')
        {
            return None;
        }
        let num = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
        let (y, mo, d, h, mi, sec) = (
            num(0, 4)?,
            num(5, 7)?,
            num(8, 10)?,
            num(11, 13)?,
            num(14, 16)?,
            num(17, 19)?,
        );
        let mut i = 19;
        let mut frac = 0i64;
        if b.get(i) == Some(&b'.') {
            i += 1;
            let start = i;
            while b.get(i).is_some_and(|c| c.is_ascii_digit()) {
                i += 1;
            }
            let digits = &s[start..i];
            let mut f = digits.chars().take(9).collect::<String>();
            while f.len() < 9 {
                f.push('0');
            }
            frac = f.parse().ok()?;
        }
        let offset = match b.get(i) {
            Some(b'Z') | Some(b'z') => 0,
            Some(c @ (b'+' | b'-')) => {
                let oh = num(i + 1, i + 3)?;
                let om = num(i + 4, i + 6)?;
                let o = oh * 3600 + om * 60;
                if *c == b'+' { o } else { -o }
            }
            _ => return None,
        };
        let days = days_from_civil(y, mo, d);
        let secs = days * 86400 + h * 3600 + mi * 60 + sec - offset;
        secs.checked_mul(1_000_000_000)?.checked_add(frac)
    }

    pub fn serialize<S: Serializer>(v: &i64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format(*v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        let s = String::deserialize(d)?;
        // A time before 1970, or one that cannot be read, reads as 0 (not set).
        Ok(parse(&s).filter(|n| *n > 0).unwrap_or(0))
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn round_trips_and_reads_offsets() {
            let n = 1_766_130_600_123_456_789i64;
            assert_eq!(super::parse(&super::format(n)), Some(n));
            assert_eq!(
                super::parse("2025-12-19T10:00:00+03:30"),
                super::parse("2025-12-19T06:30:00Z")
            );
            assert_eq!(super::format(0), "1970-01-01T00:00:00Z");
            assert!(super::parse("nonsense").is_none());
        }
    }
}

/// The local time zone's offset from UTC in seconds at Unix time `t`.
#[cfg(unix)]
pub fn local_offset(t: i64) -> i64 {
    unsafe {
        let tt = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&tt, &mut tm);
        tm.tm_gmtoff
    }
}

/// On Windows the offset now in force is used for every time.
#[cfg(windows)]
pub fn local_offset(_t: i64) -> i64 {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SystemTime([u16; 8]);
    #[repr(C)]
    struct ZoneInfo {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime,
        daylight_bias: i32,
    }
    unsafe extern "system" {
        fn GetTimeZoneInformation(info: *mut ZoneInfo) -> u32;
    }
    let mut z: ZoneInfo = unsafe { std::mem::zeroed() };
    let kind = unsafe { GetTimeZoneInformation(&mut z) };
    let extra = match kind {
        1 => z.standard_bias,
        2 => z.daylight_bias,
        _ => 0,
    };
    -((z.bias + extra) as i64) * 60
}

/// Local civil time of a Unix time: year, month, day, hour, minute, second, weekday (0 = Sunday).
pub fn local_civil(t: i64) -> (i64, u32, u32, u32, u32, u32) {
    civil(t + local_offset(t))
}

/// Start of the local day containing `t`.
pub fn local_day_start(t: i64) -> i64 {
    let off = local_offset(t);
    let local = t + off;
    let day = local.div_euclid(86400) * 86400;
    // The offset may differ at the day's start (daylight saving); good enough.
    day - local_offset(day - off)
}

pub fn month_name(m: u32) -> &'static str {
    [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(m as usize - 1) % 12]
}

#[cfg(test)]
mod count_tests {
    use super::*;

    #[test]
    fn short_counts() {
        let c = short_count;
        assert_eq!(
            [
                0, 999, 1000, 1234, 1999, 17134, 99_999, 100_000, 123_456, 1_500_000
            ]
            .map(c),
            [
                "0", "999", "1k", "1.2k", "1.9k", "17.1k", "99.9k", "100k", "123k", "1.5M"
            ]
        );
    }

    #[test]
    fn grouped_numbers() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(17134), "17,134");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}
