//! Synchronised lyrics (`SYLT`) of an ID3v2 tag at the start of a file, which the decoders do
//! not hand over. They come out as LRC text (`[01:02.50]line`), the form the lyrics reader knows.

/// 4 bytes of a syncsafe integer (7 bits each).
fn syncsafe(b: &[u8]) -> usize {
    b.iter()
        .take(4)
        .fold(0, |n, x| n << 7 | (*x & 0x7f) as usize)
}

fn be(b: &[u8]) -> usize {
    b.iter().fold(0, |n, x| n << 8 | *x as usize)
}

/// Undoes unsynchronisation: every FF 00 becomes FF.
fn deunsync(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        out.push(b[i]);
        if b[i] == 0xff && b.get(i + 1) == Some(&0) {
            i += 1;
        }
        i += 1;
    }
    out
}

/// Reads one terminated string in an ID3 text encoding (0 Latin-1, 1 UTF-16 with a byte order
/// mark, 2 UTF-16BE, 3 UTF-8) and moves `pos` past the terminator. None without a terminator.
fn read_string(b: &[u8], pos: &mut usize, encoding: u8) -> Option<String> {
    let wide = encoding == 1 || encoding == 2;
    let start = *pos;
    let mut end = start;
    if wide {
        while end + 1 < b.len() && !(b[end] == 0 && b[end + 1] == 0) {
            end += 2;
        }
        if end + 1 >= b.len() {
            return None;
        }
    } else {
        while end < b.len() && b[end] != 0 {
            end += 1;
        }
        if end >= b.len() {
            return None;
        }
    }
    let raw = &b[start..end];
    *pos = end + if wide { 2 } else { 1 };
    Some(match encoding {
        0 => raw.iter().map(|&c| c as char).collect(),
        3 => String::from_utf8_lossy(raw).into_owned(),
        _ => {
            let (mut little, mut raw) = (false, raw);
            if encoding == 1 {
                match raw {
                    [0xff, 0xfe, rest @ ..] => (little, raw) = (true, rest),
                    [0xfe, 0xff, rest @ ..] => raw = rest,
                    _ => {}
                }
            }
            let units: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| {
                    if little {
                        u16::from_le_bytes([c[0], c[1]])
                    } else {
                        u16::from_be_bytes([c[0], c[1]])
                    }
                })
                .collect();
            String::from_utf16_lossy(&units)
        }
    })
}

/// The body of a `SYLT` frame as LRC: encoding, language, time format, content type, a
/// descriptor, then pairs of text and a 32-bit time.
fn sylt(f: &[u8], sample_rate: u32) -> String {
    if f.len() < 6 {
        return String::new();
    }
    let (encoding, format, content) = (f[0], f[4], f[5]);
    // 1 is lyrics; transcriptions, chords and the like are not.
    if content != 1 || (format != 1 && format != 2) {
        return String::new();
    }
    let mut pos = 6;
    if read_string(f, &mut pos, encoding).is_none() {
        return String::new(); // the descriptor
    }
    // A frame of MPEG layer III holds 1152 samples (576 below 32 kHz).
    let ms_per_frame = if sample_rate == 0 {
        0.0
    } else {
        (if sample_rate >= 32000 { 1152.0 } else { 576.0 }) * 1000.0 / sample_rate as f64
    };
    let mut lrc = Vec::new();
    while pos < f.len() {
        let Some(text) = read_string(f, &mut pos, encoding) else {
            break;
        };
        if pos + 4 > f.len() {
            break;
        }
        let stamp = be(&f[pos..pos + 4]) as f64;
        pos += 4;
        // The spec puts the line break before the next line; LRC has one line per stamp.
        let text = text.trim_matches(['\r', '\n']).replace(['\r', '\n'], " ");
        if text.is_empty() {
            continue;
        }
        let ms = if format == 2 {
            stamp
        } else {
            stamp * ms_per_frame
        };
        let centis = (ms / 10.0 + 0.5) as u64;
        lrc.push(format!(
            "[{:02}:{:02}.{:02}]{text}",
            centis / 6000,
            centis / 100 % 60,
            centis % 100
        ));
    }
    lrc.join("\n")
}

/// The synchronised lyrics of the ID3v2 tag at the start of `data` (empty when there are none).
/// `data` holds the start of the file, at least the whole tag; `sample_rate` turns times given
/// in MPEG frames into time.
pub fn synced_lyrics(data: &[u8], sample_rate: u32) -> String {
    if data.len() < 10 || &data[..3] != b"ID3" {
        return String::new();
    }
    let (major, flags) = (data[3], data[5]);
    if !(2..=4).contains(&major) || data[6..10].iter().any(|b| b & 0x80 != 0) {
        return String::new();
    }
    if major == 2 && flags & 0x40 != 0 {
        return String::new(); // compression: undefined in the spec
    }
    let size = syncsafe(&data[6..10]).min(data.len() - 10);
    let mut body = data[10..10 + size].to_vec();
    // Before v2.4 the flag covers the whole tag; in v2.4 it is applied per frame.
    if major < 4 && flags & 0x80 != 0 {
        body = deunsync(&body);
    }
    let mut pos = 0;
    if major >= 3 && flags & 0x40 != 0 && body.len() >= 4 {
        let ext = if major == 3 {
            be(&body[..4]) + 4
        } else {
            syncsafe(&body[..4])
        };
        if ext < 4 || ext > body.len() {
            return String::new();
        }
        pos = ext;
    }
    let (id_len, head) = if major == 2 { (3, 6) } else { (4, 10) };
    while pos + head <= body.len() {
        if body[pos] == 0 {
            break; // padding
        }
        let id = &body[pos..pos + id_len];
        let (len, fflags) = match major {
            2 => (be(&body[pos + 3..pos + 6]), 0),
            3 => (be(&body[pos + 4..pos + 8]), body[pos + 9]),
            _ => {
                if body[pos + 4..pos + 8].iter().any(|b| b & 0x80 != 0) {
                    break;
                }
                (syncsafe(&body[pos + 4..pos + 8]), body[pos + 9])
            }
        };
        pos += head;
        if len > body.len() - pos {
            break; // damaged: stop with what there is
        }
        let mut frame = &body[pos..pos + len];
        pos += len;
        if id != b"SYLT" && id != b"SLT" {
            continue;
        }
        // Per-frame flags: frames that are compressed or encrypted are skipped, the optional
        // prefixes stripped.
        let mut unsynced = major == 4 && flags & 0x80 != 0;
        if major == 3 {
            if fflags & 0xc0 != 0 {
                continue;
            }
            if fflags & 0x20 != 0 {
                if frame.is_empty() {
                    continue;
                }
                frame = &frame[1..];
            }
        } else if major == 4 {
            if fflags & 0x0c != 0 {
                continue;
            }
            if fflags & 0x02 != 0 {
                unsynced = true;
            }
            if fflags & 0x40 != 0 {
                if frame.is_empty() {
                    continue;
                }
                frame = &frame[1..];
            }
            if fflags & 0x01 != 0 {
                if frame.len() < 4 {
                    continue;
                }
                frame = &frame[4..];
            }
        }
        let lrc = if unsynced {
            sylt(&deunsync(frame), sample_rate)
        } else {
            sylt(frame, sample_rate)
        };
        if !lrc.is_empty() {
            return lrc;
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(s: &str) -> Vec<u8> {
        let mut v = vec![0xff, 0xfe];
        v.extend(s.encode_utf16().flat_map(|u| u.to_le_bytes()));
        v.extend([0, 0]);
        v
    }

    /// A v2.3 tag with one SYLT frame in UTF-16 and times in milliseconds.
    fn tag(format: u8, lines: &[(&str, u32)]) -> Vec<u8> {
        let mut f = vec![1, b'e', b'n', b'g', format, 1];
        f.extend(utf16("lyrics"));
        for (t, ms) in lines {
            f.extend(utf16(t));
            f.extend(ms.to_be_bytes());
        }
        let mut frame = b"SYLT".to_vec();
        frame.extend((f.len() as u32).to_be_bytes());
        frame.extend([0, 0]);
        frame.extend(f);
        let n = frame.len();
        let mut out = b"ID3\x03\x00\x00".to_vec();
        out.extend([
            (n >> 21) as u8 & 0x7f,
            (n >> 14) as u8 & 0x7f,
            (n >> 7) as u8 & 0x7f,
            n as u8 & 0x7f,
        ]);
        out.extend(frame);
        out
    }

    #[test]
    fn lines_become_lrc() {
        let t = tag(2, &[("Hello\n", 1500), ("\nWorld é", 62_340)]);
        assert_eq!(
            synced_lyrics(&t, 44100),
            "[00:01.50]Hello\n[01:02.34]World é"
        );
    }

    #[test]
    fn mpeg_frame_times_use_the_sample_rate() {
        // 100 frames of 1152 samples at 48 kHz are 2.4 s.
        let t = tag(1, &[("x", 100)]);
        assert_eq!(synced_lyrics(&t, 48000), "[00:02.40]x");
    }

    #[test]
    fn other_content_and_bad_data_give_nothing() {
        assert_eq!(synced_lyrics(b"", 44100), "");
        assert_eq!(synced_lyrics(b"RIFFxxxxxxxxxxxx", 44100), "");
        let mut t = tag(2, &[("x", 1)]);
        t[10 + 10 + 5] = 2; // content type: transcription
        assert_eq!(synced_lyrics(&t, 44100), "");
        let cut = &tag(2, &[("long line", 1)])[..30];
        assert_eq!(synced_lyrics(cut, 44100), "");
    }
}
