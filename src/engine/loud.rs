//! Volume normalization: a track's gain from its ReplayGain tags or its
//! measured loudness, and the background measurer.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::loudness;
use crate::player;
use crate::settings;

/// A track's normalization gain: from its ReplayGain tags, or its measured
/// loudness (towards `NORMALIZE_TARGET`), limited to -20..+12 dB. The flag is
/// false while the loudness is still unknown.
pub fn gain_for(
    mode: &str,
    meta: &HashMap<String, String>,
    lufs: impl FnOnce() -> Option<f64>,
) -> (f32, bool) {
    if mode.is_empty() || mode == settings::NORMALIZE_OFF {
        return (1.0, true);
    }
    let read = |key: &str| meta.get(key).and_then(|v| parse_gain(v));
    let tagged = match mode {
        settings::NORMALIZE_ALBUM => {
            read("replaygain_album_gain").or_else(|| read("replaygain_track_gain"))
        }
        settings::NORMALIZE_TRACK => read("replaygain_track_gain"),
        _ => None,
    };
    let db = match tagged {
        Some(db) => db,
        None => match lufs() {
            Some(l) => settings::NORMALIZE_TARGET - l,
            None => return (1.0, false),
        },
    };
    let db = db.clamp(-20.0, 12.0);
    (10f64.powf(db / 20.0) as f32, true)
}

/// Reads "-6.5 dB" or "-6.5".
fn parse_gain(s: &str) -> Option<f64> {
    let s = s.trim();
    let s = s
        .strip_suffix("dB")
        .or_else(|| s.strip_suffix("DB"))
        .unwrap_or(s)
        .trim();
    s.parse().ok()
}

/// Keeps measured loudness by file and measures songs in the background.
pub struct Loudness {
    inner: Arc<Mutex<Inner>>,
    done: Arc<dyn Fn(&str) + Send + Sync>,
}

#[derive(Default)]
struct Inner {
    vals: HashMap<String, f64>,
    busy: HashSet<String>,
}

impl Loudness {
    /// A measurer; `done` is called (on its own thread) when a measurement finishes.
    pub fn new(done: impl Fn(&str) + Send + Sync + 'static) -> Loudness {
        Loudness {
            inner: Arc::new(Mutex::new(Inner::default())),
            done: Arc::new(done),
        }
    }

    /// The measured loudness in LUFS.
    pub fn get(&self, path: &str) -> Option<f64> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .vals
            .get(path)
            .copied()
    }

    /// Measures `path` in the background unless it already is.
    pub fn want(&self, path: &str) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.vals.contains_key(path) || g.busy.contains(path) {
                return;
            }
            g.busy.insert(path.to_string());
        }
        let (inner, done, path) = (self.inner.clone(), self.done.clone(), path.to_string());
        crate::crash::spawn("loudness", move || {
            let v = crate::crash::guard("loudness", || measure(&path)).flatten();
            {
                let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
                g.busy.remove(&path);
                if let Some(v) = v {
                    g.vals.insert(path.clone(), v);
                }
            }
            if v.is_some() {
                done(&path);
            }
        });
    }
}

/// Decodes the whole song and returns its integrated loudness.
fn measure(path: &str) -> Option<f64> {
    let p = player::Player::open(Path::new(path)).ok()?;
    let rate = p.rate;
    let ch = p.channels as usize;
    p.play().ok()?;
    let dur = p.duration_ms();
    if dur < 0 || dur > 20 * 60 * 1000 {
        return None; // keep marathons (and endless songs) out of it
    }
    let mut m = loudness::Meter::new(rate);
    let mut raw = vec![0f32; 8192 * ch];
    let mut st = vec![0f32; 8192 * 2];
    loop {
        let got = p.read(&mut raw, 8192);
        if got == 0 {
            break;
        }
        for i in 0..got {
            let l = raw[i * ch];
            let r = if ch > 1 { raw[i * ch + 1] } else { l };
            st[2 * i] = l;
            st[2 * i + 1] = r;
        }
        m.add(&st[..got * 2]);
        if got < 8192 {
            break;
        }
    }
    m.integrated()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(k: &str, v: &str) -> HashMap<String, String> {
        HashMap::from([(k.to_string(), v.to_string())])
    }

    #[test]
    fn off_is_unity() {
        assert_eq!(gain_for("off", &HashMap::new(), || None), (1.0, true));
    }

    #[test]
    fn replaygain_tags_come_first() {
        let (g, ok) = gain_for("track", &meta("replaygain_track_gain", "-6.0 dB"), || {
            panic!("not needed")
        });
        assert!(ok && (g - 0.501).abs() < 0.01);
        // Album mode falls back to the track gain.
        let (g, _) = gain_for("album", &meta("replaygain_track_gain", "6"), || None);
        assert!((g - 1.995).abs() < 0.01);
    }

    #[test]
    fn measured_loudness_aims_at_the_target() {
        let (g, ok) = gain_for("loudness", &HashMap::new(), || Some(-24.0));
        assert!(ok && (20.0 * (g as f64).log10() - 6.0).abs() < 0.01);
        assert_eq!(gain_for("loudness", &HashMap::new(), || None), (1.0, false));
    }

    #[test]
    fn gain_is_limited() {
        let (g, _) = gain_for("loudness", &HashMap::new(), || Some(-70.0));
        assert!((20.0 * (g as f64).log10() - 12.0).abs() < 0.01);
        let (g, _) = gain_for("loudness", &HashMap::new(), || Some(10.0));
        assert!((20.0 * (g as f64).log10() + 20.0).abs() < 0.01);
    }
}
