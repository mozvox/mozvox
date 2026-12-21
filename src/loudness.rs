//! Measures a track's integrated loudness (EBU R128 / ITU-R BS.1770:
//! K-weighted, gated) for volume normalization.

use std::f64::consts::PI;

#[derive(Default, Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z: [[f64; 2]; 2],
}

impl Biquad {
    #[inline]
    fn process(&mut self, ch: usize, x: f64) -> f64 {
        let z = &mut self.z[ch];
        let y = self.b0 * x + z[0];
        z[0] = self.b1 * x - self.a1 * y + z[1];
        z[1] = self.b2 * x - self.a2 * y;
        y
    }
}

/// Measures interleaved stereo audio fed to `add`.
pub struct Meter {
    pre: Biquad,
    rlb: Biquad,
    block: usize,
    acc: f64,
    n: usize,
    /// Mean square of each 100 ms step.
    steps: Vec<f64>,
}

impl Meter {
    /// A meter for a sample rate, with the K-weighting filters computed for it
    /// (as libebur128 does).
    pub fn new(rate: u32) -> Meter {
        let fs = rate as f64;
        let (f0, g, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
        let k = (PI * f0 / fs).tan();
        let vh = 10f64.powf(g / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        let pre = Biquad {
            b0: (vh + vb * k / q + k * k) / a0,
            b1: 2.0 * (k * k - vh) / a0,
            b2: (vh - vb * k / q + k * k) / a0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
            z: [[0.0; 2]; 2],
        };
        let (f0, q) = (38.13547087602444, 0.5003270373238773);
        let k = (PI * f0 / fs).tan();
        let a0 = 1.0 + k / q + k * k;
        let rlb = Biquad {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
            z: [[0.0; 2]; 2],
        };
        Meter {
            pre,
            rlb,
            block: (rate / 10) as usize,
            acc: 0.0,
            n: 0,
            steps: Vec::new(),
        }
    }

    /// Feeds interleaved stereo samples.
    pub fn add(&mut self, pcm: &[f32]) {
        for fr in pcm.chunks_exact(2) {
            for ch in 0..2 {
                let y = self.rlb.process(ch, self.pre.process(ch, fr[ch] as f64));
                self.acc += y * y;
            }
            self.n += 1;
            if self.n == self.block {
                self.steps.push(self.acc / self.block as f64);
                self.acc = 0.0;
                self.n = 0;
            }
        }
    }

    /// The gated loudness in LUFS; None for audio too short or too quiet to measure.
    pub fn integrated(&self) -> Option<f64> {
        let lufs = |ms: f64| -0.691 + 10.0 * ms.log10();
        // 400 ms blocks, overlapping by 75%: four 100 ms steps each.
        let mut blocks = Vec::new();
        for w in self.steps.windows(4) {
            let b = (w[0] + w[1] + w[2] + w[3]) / 4.0;
            if b > 0.0 && lufs(b) > -70.0 {
                blocks.push(b);
            }
        }
        if blocks.is_empty() {
            return None;
        }
        let mean = |bs: &[f64]| bs.iter().sum::<f64>() / bs.len() as f64;
        let gate = lufs(mean(&blocks)) - 10.0;
        let kept: Vec<f64> = blocks.into_iter().filter(|b| lufs(*b) > gate).collect();
        if kept.is_empty() {
            return None;
        }
        Some(lufs(mean(&kept)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, secs: f64, amp: f64) -> Vec<f32> {
        let n = (rate as f64 * secs) as usize;
        let mut v = Vec::with_capacity(n * 2);
        for i in 0..n {
            let s = (2.0 * PI * 1000.0 * i as f64 / rate as f64).sin() * amp;
            v.push(s as f32);
            v.push(s as f32);
        }
        v
    }

    #[test]
    fn a_1khz_sine_reads_its_level_in_lufs() {
        // EBU Tech 3341: the same sine in both channels at -20 dBFS reads -20 LUFS.
        let mut m = Meter::new(48000);
        m.add(&tone(48000, 5.0, 0.1));
        let l = m.integrated().unwrap();
        assert!((l + 20.0).abs() < 0.1, "{l}");
    }

    #[test]
    fn quieter_is_lower() {
        let mut a = Meter::new(44100);
        a.add(&tone(44100, 4.0, 0.5));
        let mut b = Meter::new(44100);
        b.add(&tone(44100, 4.0, 0.25));
        let d = a.integrated().unwrap() - b.integrated().unwrap();
        assert!((d - 6.02).abs() < 0.1, "{d}");
    }

    #[test]
    fn silence_and_short_audio_do_not_measure() {
        let mut m = Meter::new(44100);
        m.add(&vec![0.0; 44100 * 2]);
        assert!(m.integrated().is_none());
        let mut s = Meter::new(44100);
        s.add(&tone(44100, 0.2, 0.5));
        assert!(s.integrated().is_none());
    }
}
