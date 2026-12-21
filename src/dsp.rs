//! The player's sound effects: a 10-band graphic equalizer, bass and treble
//! enhancement modelled on ViPER4Android's ViPER Bass and ViPER Clarity, and a
//! lookahead-free limiter that keeps boosted audio (and volume above 100%)
//! from clipping. It runs on the audio output, so changes are heard at once.

use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

/// The equalizer's centre frequencies in Hz.
pub const BANDS: [f64; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// Treble modes, after ViPER Clarity's.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TrebleMode {
    /// High frequencies sharpened by their slope.
    #[default]
    Natural,
    /// A high shelf at 8.25 kHz.
    OZone,
}

/// The effect settings. The default value is no effect.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Params {
    /// ViPER Bass amount, 0..1: a low-passed mono copy of the audio, below
    /// `bass_freq` Hz (the "speaker size"), mixed back in.
    pub bass: f64,
    pub bass_freq: f64,
    /// ViPER Clarity amount, 0..1.
    pub treble: f64,
    pub treble_mode: TrebleMode,
    /// Each band's gain in dB (-12..12).
    pub eq: [f64; 10],
    /// Mix the channels, for one speaker or earbud.
    pub mono: bool,
}

impl Params {
    fn eq_on(&self) -> bool {
        self.eq.iter().any(|g| *g != 0.0)
    }

    fn clamped(mut self) -> Params {
        self.bass = self.bass.clamp(0.0, 1.0);
        self.treble = self.treble.clamp(0.0, 1.0);
        if self.bass_freq <= 0.0 {
            self.bass_freq = 76.0;
        }
        self.bass_freq = self.bass_freq.clamp(30.0, 300.0);
        for g in &mut self.eq {
            *g = g.clamp(-12.0, 12.0);
        }
        self
    }
}

/// A second-order IIR filter (RBJ Audio EQ Cookbook forms), transposed direct
/// form II, with one state per channel. Changing the coefficients keeps the
/// state, so parameters move without resetting.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z: [[f64; 2]; 2],
}

impl Biquad {
    fn set(&mut self, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    fn passthrough(&mut self) {
        self.set(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    }

    #[inline]
    fn process(&mut self, ch: usize, x: f64) -> f64 {
        let z = &mut self.z[ch];
        let y = self.b0 * x + z[0];
        z[0] = self.b1 * x - self.a1 * y + z[1];
        z[1] = self.b2 * x - self.a2 * y;
        y
    }

    fn omega(freq: f64, rate: f64) -> (f64, f64) {
        let w = 2.0 * PI * freq.min(rate * 0.49) / rate;
        (w.sin(), w.cos())
    }

    /// A bell boost or cut of `gain` dB around `freq`.
    fn peaking(&mut self, freq: f64, q: f64, gain: f64, rate: f64) {
        let a = 10f64.powf(gain / 40.0);
        let (sn, cs) = Self::omega(freq, rate);
        let alpha = sn / (2.0 * q);
        self.set(
            1.0 + alpha * a,
            -2.0 * cs,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cs,
            1.0 - alpha / a,
        );
    }

    fn lowpass(&mut self, freq: f64, q: f64, rate: f64) {
        let (sn, cs) = Self::omega(freq, rate);
        let alpha = sn / (2.0 * q);
        self.set(
            (1.0 - cs) / 2.0,
            1.0 - cs,
            (1.0 - cs) / 2.0,
            1.0 + alpha,
            -2.0 * cs,
            1.0 - alpha,
        );
    }

    /// Boosts (or cuts) `gain` dB above `freq`, with shelf slope `s`.
    fn high_shelf(&mut self, freq: f64, s: f64, gain: f64, rate: f64) {
        let a = 10f64.powf(gain / 40.0);
        let (sn, cs) = Self::omega(freq, rate);
        let alpha = sn / 2.0 * ((a + 1.0 / a) * (1.0 / s - 1.0) + 2.0).sqrt();
        let sq = 2.0 * a.sqrt() * alpha;
        self.set(
            a * ((a + 1.0) + (a - 1.0) * cs + sq),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
            a * ((a + 1.0) + (a - 1.0) * cs - sq),
            (a + 1.0) - (a - 1.0) * cs + sq,
            2.0 * ((a - 1.0) - (a + 1.0) * cs),
            (a + 1.0) - (a - 1.0) * cs - sq,
        );
    }

    /// The filter's gain at `freq`.
    #[cfg(test)]
    fn response(&self, freq: f64, rate: f64) -> f64 {
        let w = 2.0 * PI * freq / rate;
        let e = |k: f64| ((-k * w).cos(), (-k * w).sin());
        let mul = |c: (f64, f64), r: f64| (c.0 * r, c.1 * r);
        let add = |a: (f64, f64), b: (f64, f64)| (a.0 + b.0, a.1 + b.1);
        let num = add(
            add((self.b0, 0.0), mul(e(1.0), self.b1)),
            mul(e(2.0), self.b2),
        );
        let den = add(add((1.0, 0.0), mul(e(1.0), self.a1)), mul(e(2.0), self.a2));
        num.0.hypot(num.1) / den.0.hypot(den.1)
    }
}

const CEILING: f64 = 0.98; // about -0.2 dBFS

/// Keeps the output below the ceiling with no added latency: the gain drops
/// at once to what a sample needs and recovers over the release time. Audio
/// that stays below the ceiling passes through unchanged.
struct Limiter {
    gain: f64,
    release: f64,
}

impl Limiter {
    fn new(rate: f64) -> Limiter {
        Limiter {
            gain: 1.0,
            release: 1.0 - (-1.0 / (0.08 * rate)).exp(),
        }
    }

    #[inline]
    fn process(&mut self, a: f64, b: f64) -> (f32, f32) {
        if self.gain < 1.0 {
            self.gain = (self.gain + (1.0 - self.gain) * self.release).min(1.0);
        }
        let peak = a.abs().max(b.abs()) * self.gain;
        if peak > CEILING {
            self.gain *= CEILING / peak;
        }
        ((a * self.gain) as f32, (b * self.gain) as f32)
    }
}

/// The settings shared with the audio thread.
#[derive(Clone)]
pub struct Handle(Arc<Mutex<(u64, Params)>>);

impl Handle {
    pub fn new(p: Params) -> Handle {
        Handle(Arc::new(Mutex::new((1, p.clamped()))))
    }

    /// Changes the effects; the audio thread picks them up on its next buffer.
    pub fn set(&self, p: Params) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        g.0 += 1;
        g.1 = p.clamped();
    }

    fn get(&self) -> (u64, Params) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Processes interleaved stereo float32 audio on the audio thread.
pub struct Effects {
    rate: f64,
    handle: Handle,
    rev: u64,
    p: Params,
    eq: [Biquad; 10],
    eq_on: bool,
    bass_lp: Biquad,
    bass_k: f64,
    clar_lp: Biquad,
    shelf: Biquad,
    clar_k: f64,
    prev: [f64; 2],
    lim: Limiter,
}

impl Effects {
    pub fn new(rate: u32, handle: Handle) -> Effects {
        let mut e = Effects {
            rate: rate as f64,
            handle,
            rev: 0,
            p: Params::default(),
            eq: [Biquad::default(); 10],
            eq_on: false,
            bass_lp: Biquad::default(),
            bass_k: 0.0,
            clar_lp: Biquad::default(),
            shelf: Biquad::default(),
            clar_k: 0.0,
            prev: [0.0; 2],
            lim: Limiter::new(rate as f64),
        };
        for f in e.eq.iter_mut() {
            f.passthrough();
        }
        e.bass_lp.passthrough();
        e.clar_lp.passthrough();
        e.shelf.passthrough();
        e
    }

    /// Effects with fixed parameters, for rendering.
    pub fn fixed(rate: u32, p: Params) -> Effects {
        Effects::new(rate, Handle::new(p))
    }

    fn update(&mut self, rev: u64, p: Params) {
        self.rev = rev;
        self.p = p;
        self.eq_on = p.eq_on();
        for i in 0..10 {
            // About one octave wide, like a graphic equalizer's.
            self.eq[i].peaking(BANDS[i], 1.41, p.eq[i], self.rate);
        }
        // ViPER Bass (Natural Bass): the mono sum through a low-pass at the
        // speaker size with Q 0.53, times the bass factor, added to both channels.
        self.bass_lp.lowpass(p.bass_freq, 0.53, self.rate);
        self.bass_k = 3.0 * p.bass;
        // ViPER Clarity. Natural: x + k·(x - previous x), then a low-pass just
        // under Nyquist; OZone+: a high shelf at 8.25 kHz of 20·log10(k+1) dB.
        self.clar_k = 3.0 * p.treble;
        self.clar_lp
            .lowpass(self.rate / 2.0 - 1000.0, 0.707, self.rate);
        self.shelf
            .high_shelf(8250.0, 1.0, 20.0 * (self.clar_k + 1.0).log10(), self.rate);
    }

    /// Applies the effects and then the gain (linear, ramped from `from_gain`
    /// to `to_gain` to avoid clicks), and limits the result below 0 dBFS.
    pub fn process(&mut self, buf: &mut [f32], from_gain: f32, to_gain: f32) {
        let (rev, p) = self.handle.get();
        if rev != self.rev {
            self.update(rev, p);
        }
        let p = self.p;
        let n = buf.len() / 2;
        let step = (to_gain - from_gain) / n.max(1) as f32;
        let mut g = from_gain;
        for i in 0..n {
            let (mut l, mut r) = (buf[2 * i] as f64, buf[2 * i + 1] as f64);
            if p.mono {
                let m = (l + r) / 2.0;
                l = m;
                r = m;
            }
            if self.eq_on {
                for b in self.eq.iter_mut() {
                    l = b.process(0, l);
                    r = b.process(1, r);
                }
            }
            if self.bass_k > 0.0 {
                let bass = self.bass_k * self.bass_lp.process(0, (l + r) / 2.0);
                l += bass;
                r += bass;
            }
            if self.clar_k > 0.0 {
                if p.treble_mode == TrebleMode::OZone {
                    l = self.shelf.process(0, l);
                    r = self.shelf.process(1, r);
                } else {
                    let (dl, dr) = (l - self.prev[0], r - self.prev[1]);
                    self.prev = [l, r];
                    l = self.clar_lp.process(0, l + self.clar_k * dl);
                    r = self.clar_lp.process(1, r + self.clar_k * dr);
                }
            }
            g += step;
            l *= g as f64;
            r *= g as f64;
            let (a, b) = self.lim.process(l, r);
            buf[2 * i] = a;
            buf[2 * i + 1] = b;
        }
    }
}

/// A named equalizer curve (dB per band).
pub struct Preset {
    pub name: &'static str,
    pub gains: [f64; 10],
}

/// The equalizer's built-in curves, in menu order.
pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Flat",
        gains: [0.0; 10],
    },
    Preset {
        name: "Bass boost",
        gains: [6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Preset {
        name: "Treble boost",
        gains: [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 2.0, 4.0, 5.0, 6.0],
    },
    Preset {
        name: "Loudness",
        gains: [5.0, 4.0, 2.0, 0.0, -1.0, -1.0, 0.0, 2.0, 4.0, 5.0],
    },
    Preset {
        name: "Vocal",
        gains: [-2.0, -2.0, -1.0, 1.0, 3.0, 4.0, 3.0, 1.0, 0.0, -1.0],
    },
    Preset {
        name: "Rock",
        gains: [4.0, 3.0, 2.0, 0.0, -1.0, -1.0, 1.0, 2.0, 3.0, 4.0],
    },
    Preset {
        name: "Pop",
        gains: [-1.0, 1.0, 3.0, 4.0, 3.0, 0.0, -1.0, -1.0, 1.0, 2.0],
    },
    Preset {
        name: "Jazz",
        gains: [3.0, 2.0, 1.0, 2.0, -1.0, -1.0, 0.0, 1.0, 2.0, 3.0],
    },
    Preset {
        name: "Classical",
        gains: [3.0, 2.0, 1.0, 0.0, 0.0, 0.0, -1.0, -1.0, 1.0, 3.0],
    },
    Preset {
        name: "Electronic",
        gains: [5.0, 4.0, 1.0, 0.0, -2.0, 1.0, 1.0, 2.0, 4.0, 5.0],
    },
    // Square and pulse waves are bright; this takes the edge off them.
    Preset {
        name: "Warm chiptune",
        gains: [2.0, 2.0, 1.0, 0.5, 0.0, -0.5, -1.5, -2.5, -3.5, -4.0],
    },
];

/// A preset's curve, if it exists.
pub fn preset_gains(name: &str) -> Option<[f64; 10]> {
    PRESETS.iter().find(|p| p.name == name).map(|p| p.gains)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f64, n: usize, amp: f64) -> Vec<f32> {
        let mut v = Vec::with_capacity(n * 2);
        for i in 0..n {
            let s = (2.0 * PI * freq * i as f64 / rate as f64).sin() * amp;
            v.push(s as f32);
            v.push(s as f32);
        }
        v
    }

    fn rms(v: &[f32]) -> f64 {
        (v.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
    }

    #[test]
    fn peaking_filter_boosts_its_centre() {
        let mut f = Biquad::default();
        f.peaking(1000.0, 1.41, 6.0, 48000.0);
        let g = 20.0 * f.response(1000.0, 48000.0).log10();
        assert!((g - 6.0).abs() < 0.1, "gain {g}");
        assert!((f.response(100.0, 48000.0) - 1.0).abs() < 0.05);
    }

    #[test]
    fn no_effects_leave_audio_alone() {
        let mut fx = Effects::fixed(44100, Params::default());
        let mut a = sine(44100, 440.0, 4410, 0.5);
        let b = a.clone();
        fx.process(&mut a, 1.0, 1.0);
        for (x, y) in a.iter().zip(&b) {
            assert!((x - y).abs() < 1e-6);
        }
    }

    #[test]
    fn limiter_keeps_below_ceiling() {
        let mut fx = Effects::fixed(44100, Params::default());
        let mut a = sine(44100, 440.0, 44100, 1.0);
        fx.process(&mut a, 2.0, 2.0);
        assert!(a.iter().all(|x| x.abs() <= 0.981), "clipped");
    }

    #[test]
    fn mono_mixes_channels() {
        let mut fx = Effects::fixed(
            44100,
            Params {
                mono: true,
                ..Default::default()
            },
        );
        let mut a = vec![1.0f32, 0.0, 0.5, -0.5];
        fx.process(&mut a, 1.0, 1.0);
        assert!((a[0] - 0.5).abs() < 1e-6 && (a[1] - 0.5).abs() < 1e-6);
        assert!(a[2].abs() < 1e-6 && a[3].abs() < 1e-6);
    }

    #[test]
    fn bass_adds_low_energy() {
        let dry = sine(44100, 60.0, 44100, 0.2);
        let mut wet = dry.clone();
        let mut fx = Effects::fixed(
            44100,
            Params {
                bass: 1.0,
                bass_freq: 100.0,
                ..Default::default()
            },
        );
        fx.process(&mut wet, 1.0, 1.0);
        assert!(rms(&wet) > rms(&dry) * 1.5);
    }

    #[test]
    fn presets_exist() {
        assert_eq!(preset_gains("Flat"), Some([0.0; 10]));
        assert!(preset_gains("nope").is_none());
    }
}
