//! Renders songs to MP3 files: decoded by mozvox-core, kept below full scale
//! by a limiter, encoded by the core (LAME).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::core;
use crate::dsp;
use crate::player;

/// An encoder setting.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Quality {
    /// VBR V0, about 245 kbit/s
    Best,
    /// VBR V2, about 190 kbit/s
    High,
    /// VBR V5, about 130 kbit/s
    Small,
    /// constant 320 kbit/s
    Cbr320,
}

impl Quality {
    /// The constant bitrate (0 for VBR) and the VBR quality.
    pub fn encoding(self) -> (i32, i32) {
        match self {
            Quality::Best => (0, 0),
            Quality::High => (0, 2),
            Quality::Small => (0, 5),
            Quality::Cbr320 => (320, 0),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Best => "best",
            Quality::High => "high",
            Quality::Small => "small",
            Quality::Cbr320 => "cbr320",
        }
    }

    pub fn parse(s: &str) -> Quality {
        match s {
            "best" => Quality::Best,
            "small" => Quality::Small,
            "cbr320" => Quality::Cbr320,
            _ => Quality::High,
        }
    }
}

/// How to render.
pub struct Options {
    /// Output folder.
    pub dir: PathBuf,
    /// Overwrite existing files.
    pub replace: bool,
    pub quality: Quality,
    /// Hard cap for endless songs (default 15 min).
    pub max_len: Duration,
    /// Fade applied when `max_len` cuts a song (default 5 s).
    pub fade_out: Duration,
}

impl Options {
    pub fn new(dir: PathBuf, replace: bool, quality: Quality) -> Options {
        Options {
            dir,
            replace,
            quality,
            max_len: Duration::from_secs(15 * 60),
            fade_out: Duration::from_secs(5),
        }
    }
}

/// One file's outcome.
pub struct Outcome {
    pub src: String,
    pub dst: PathBuf,
    /// The file existed and replacing was off.
    pub skipped: bool,
    pub err: Option<String>,
}

/// Picks an output name for each source: song.xm becomes song.mp3; when two
/// sources would share a name the source extension is kept (song.xm.mp3,
/// song.it.mp3), and the same name from different folders is numbered.
pub fn names(paths: &[String]) -> Vec<String> {
    let stem = |p: &str| {
        Path::new(p)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let base = |p: &str| {
        Path::new(p)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let mut count = std::collections::HashMap::<String, usize>::new();
    for p in paths {
        *count.entry(stem(p).to_lowercase()).or_default() += 1;
    }
    let mut used = std::collections::HashSet::<String>::new();
    paths
        .iter()
        .map(|p| {
            let mut name = stem(p);
            if count[&name.to_lowercase()] > 1 {
                name = base(p);
            }
            let mut n = format!("{name}.mp3");
            let mut k = 2;
            while used.contains(&n.to_lowercase()) {
                n = format!("{name} ({k}).mp3");
                k += 1;
            }
            used.insert(n.to_lowercase());
            n
        })
        .collect()
}

/// Renders `paths` one after the other, calling `progress(done, total)` after
/// each. A cancelled run removes the unfinished file.
pub fn run(
    cancel: &AtomicBool,
    paths: &[String],
    o: &Options,
    progress: &dyn Fn(usize, usize),
) -> Vec<Outcome> {
    let names = names(paths);
    let mut res = Vec::with_capacity(paths.len());
    if let Err(e) = std::fs::create_dir_all(&o.dir) {
        return paths
            .iter()
            .map(|p| Outcome {
                src: p.clone(),
                dst: PathBuf::new(),
                skipped: false,
                err: Some(e.to_string()),
            })
            .collect();
    }
    for (i, p) in paths.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let dst = o.dir.join(&names[i]);
        let mut r = Outcome {
            src: p.clone(),
            dst: dst.clone(),
            skipped: false,
            err: None,
        };
        if dst.exists() && !o.replace {
            r.skipped = true;
        } else {
            r.err = render_file(cancel, p, &dst, o).err();
            if r.err.is_some() {
                let _ = std::fs::remove_file(&dst);
            }
        }
        res.push(r);
        progress(i + 1, paths.len());
    }
    res
}

fn render_file(cancel: &AtomicBool, src: &str, dst: &Path, o: &Options) -> Result<(), String> {
    if !core::load().is_ok() || !core::has_mp3() {
        return Err("this mozvox-core library has no MP3 encoder".into());
    }
    let p = player::Player::open(Path::new(src))?;
    let meta = p.metadata();
    p.play()?;
    let (rate, ch) = (p.rate as usize, p.channels as usize);
    let (bitrate, vbr) = o.quality.encoding();
    let get = |k: &str| meta.get(k).cloned().unwrap_or_default();
    let year = if get("year").is_empty() {
        get("date")
    } else {
        get("year")
    };
    let mut enc = core::Mp3Encoder::new(
        dst,
        core::Mp3Options {
            sample_rate: p.rate,
            channels: 2,
            bitrate,
            vbr_quality: vbr,
            title: get("title"),
            artist: get("artist"),
            album: get("album"),
            year,
            comment: String::new(),
        },
    )?;
    // Keeps the sound below full scale, nothing else.
    let mut limiter = dsp::Effects::fixed(p.rate, dsp::Params::default());
    let max_frames = (o.max_len.as_secs_f64() * rate as f64) as i64;
    let fade_frames = (o.fade_out.as_secs_f64() * rate as f64) as i64;
    // A song that goes on past the cap is faded out at the cap; one that ends
    // before it is not touched.
    let dur = p.duration_ms();
    let endless = dur < 0 || dur * rate as i64 / 1000 > max_frames;
    let mut inbuf = vec![0f32; 4096 * ch];
    let mut out = vec![0f32; 4096 * 2];
    let mut frames: i64 = 0;
    while frames < max_frames {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let got = p.read(&mut inbuf, 4096);
        for i in 0..got {
            let l = inbuf[i * ch];
            let r = if ch > 1 { inbuf[i * ch + 1] } else { l };
            let (mut l, mut r) = (l, r);
            let left = max_frames - frames - i as i64;
            if endless && left < fade_frames {
                let g = (left as f32 / fade_frames as f32).max(0.0);
                l *= g;
                r *= g;
            }
            out[2 * i] = l;
            out[2 * i + 1] = r;
        }
        if got > 0 {
            limiter.process(&mut out[..got * 2], 1.0, 1.0);
            enc.write(&out[..got * 2])?;
            frames += got as i64;
        }
        if got < 4096 {
            break;
        }
    }
    enc.finish()
}

/// Describes results in a sentence.
pub fn summary(rs: &[Outcome]) -> String {
    let (mut ok, mut skipped, mut failed) = (0, 0, 0);
    for r in rs {
        if r.err.is_some() {
            failed += 1;
        } else if r.skipped {
            skipped += 1;
        } else {
            ok += 1;
        }
    }
    let mut s = format!("Converted {ok}");
    if skipped > 0 {
        s.push_str(&format!(", skipped {skipped} existing"));
    }
    if failed > 0 {
        s.push_str(&format!(", {failed} failed"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: &[&str]) -> Vec<String> {
        names(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn plain_names_swap_the_extension() {
        assert_eq!(
            n(&["/a/song.xm", "/a/other.it"]),
            vec!["song.mp3", "other.mp3"]
        );
    }

    #[test]
    fn clashing_stems_keep_the_source_extension() {
        assert_eq!(
            n(&["/a/song.xm", "/a/song.it"]),
            vec!["song.xm.mp3", "song.it.mp3"]
        );
    }

    #[test]
    fn identical_names_are_numbered() {
        assert_eq!(
            n(&["/a/song.xm", "/b/song.xm"]),
            vec!["song.xm.mp3", "song.xm (2).mp3"]
        );
    }

    #[test]
    fn qualities() {
        assert_eq!(Quality::parse("cbr320").encoding(), (320, 0));
        assert_eq!(Quality::parse("anything").encoding(), (0, 2));
        assert_eq!(Quality::Small.as_str(), "small");
    }

    #[test]
    fn summary_text() {
        let ok = Outcome {
            src: "a".into(),
            dst: PathBuf::new(),
            skipped: false,
            err: None,
        };
        let sk = Outcome {
            src: "b".into(),
            dst: PathBuf::new(),
            skipped: true,
            err: None,
        };
        let bad = Outcome {
            src: "c".into(),
            dst: PathBuf::new(),
            skipped: false,
            err: Some("x".into()),
        };
        assert_eq!(
            summary(&[ok, sk, bad]),
            "Converted 1, skipped 1 existing, 1 failed"
        );
    }
}
