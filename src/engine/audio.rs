//! The audio path: each loaded track has a `Voice`, a thread that decodes it
//! with mozvox-core, runs the sound effects and resamples to the output's
//! rate into a ring buffer; the `Mixer` the output callback runs plays the
//! current voice and, when it ends, the prepared next one without a gap.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::dsp;
use crate::player;

/// How much decoded audio a voice keeps ready, in seconds.
const BUFFER_SECS: f64 = 0.35;
/// Frames decoded at a time.
const CHUNK: usize = 2048;

/// What the output callback tells the engine.
#[derive(Debug, Clone, Copy)]
pub enum Event {
    /// The voice played to its end and nothing was ready to follow it.
    Ended(u64),
    /// The voice played to its end and the prepared next voice took over.
    Advanced(u64),
}

struct Ring {
    buf: VecDeque<f32>,
    /// Bumped by every seek: decoded audio of an older generation is dropped.
    epoch: u64,
    eof: bool,
    seek: Option<i64>,
    stop: bool,
}

/// One track being decoded and played.
pub struct Voice {
    pub id: u64,
    pub path: String,
    pub player: Arc<player::Player>,
    out_rate: u32,
    ring: Mutex<Ring>,
    cv: Condvar,
    /// Output frames played since the last seek (or the start).
    consumed: AtomicU64,
    /// The position at `consumed == 0`.
    base_ms: AtomicI64,
    /// Output frames heard in all: seeks do not count.
    heard: AtomicU64,
    /// The normalization gain (f32 bits).
    gain: AtomicU32,
    end_sent: AtomicBool,
    error: Mutex<Option<String>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Voice {
    /// Starts decoding `player` (which must be playing).
    pub fn start(
        id: u64,
        path: &str,
        player: player::Player,
        out_rate: u32,
        fx: dsp::Handle,
    ) -> Arc<Voice> {
        let v = Arc::new(Voice {
            id,
            path: path.into(),
            player: Arc::new(player),
            out_rate,
            ring: Mutex::new(Ring {
                buf: VecDeque::new(),
                epoch: 0,
                eof: false,
                seek: None,
                stop: false,
            }),
            cv: Condvar::new(),
            consumed: AtomicU64::new(0),
            base_ms: AtomicI64::new(0),
            heard: AtomicU64::new(0),
            gain: AtomicU32::new(1f32.to_bits()),
            end_sent: AtomicBool::new(false),
            error: Mutex::new(None),
            thread: Mutex::new(None),
        });
        let t = v.clone();
        let handle = std::thread::Builder::new()
            .name("decoder".into())
            .spawn(move || {
                crate::crash::guard("decoder", || t.decode_loop(fx));
            })
            .ok();
        *v.thread.lock().unwrap_or_else(|e| e.into_inner()) = handle;
        v
    }

    pub fn set_gain(&self, g: f32) {
        self.gain.store(g.to_bits(), Ordering::Relaxed);
    }

    fn ring(&self) -> std::sync::MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stops the decoder thread; the player closes when the last reference goes.
    pub fn stop(&self) {
        self.ring().stop = true;
        self.cv.notify_all();
    }

    /// Stops the decoder thread and waits for it, then closes the player: for shutdown,
    /// when nothing may still be inside the decoder library as the process exits.
    pub fn shutdown(&self) {
        self.stop();
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = handle {
            if h.thread().id() != std::thread::current().id() {
                let _ = h.join();
            }
        }
        self.player.close();
    }

    /// Moves to `ms`; what was buffered is dropped.
    pub fn seek(&self, ms: i64) {
        let mut r = self.ring();
        r.buf.clear();
        r.epoch += 1;
        r.eof = false;
        r.seek = Some(ms);
        self.base_ms.store(ms, Ordering::Relaxed);
        self.consumed.store(0, Ordering::Relaxed);
        self.end_sent.store(false, Ordering::Relaxed);
        drop(r);
        self.cv.notify_all();
    }

    /// Where the voice is heard.
    pub fn position(&self) -> Duration {
        let ms = self.base_ms.load(Ordering::Relaxed) as f64
            + self.consumed.load(Ordering::Relaxed) as f64 * 1000.0 / self.out_rate as f64;
        Duration::from_secs_f64(ms.max(0.0) / 1000.0)
    }

    /// The audio actually heard, not counting seeks.
    pub fn heard(&self) -> Duration {
        Duration::from_secs_f64(self.heard.load(Ordering::Relaxed) as f64 / self.out_rate as f64)
    }

    /// A decoding failure, if there was one.
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether the song has played out: decoded to its end and nothing is left to play.
    fn finished(&self) -> bool {
        let r = self.ring();
        r.eof && r.buf.is_empty()
    }

    /// Copies decoded frames into `out` (interleaved stereo); returns the frames written.
    fn pull(&self, out: &mut [f32]) -> usize {
        let mut r = self.ring();
        let n = (out.len() / 2).min(r.buf.len() / 2);
        if n == 0 {
            return 0;
        }
        let (a, b) = r.buf.as_slices();
        let want = n * 2;
        let first = a.len().min(want);
        out[..first].copy_from_slice(&a[..first]);
        if first < want {
            out[first..want].copy_from_slice(&b[..want - first]);
        }
        r.buf.drain(..want);
        self.consumed.fetch_add(n as u64, Ordering::Relaxed);
        self.heard.fetch_add(n as u64, Ordering::Relaxed);
        drop(r);
        self.cv.notify_one();
        n
    }

    fn decode_loop(self: Arc<Self>, fx_handle: dsp::Handle) {
        let rate = self.player.rate.max(1);
        let ch = self.player.channels.max(1) as usize;
        let cap = (BUFFER_SECS * self.out_rate as f64) as usize * 2;
        let mut fx = dsp::Effects::new(rate, fx_handle);
        let mut rs = Resampler::new(rate, self.out_rate);
        let mut raw = vec![0f32; CHUNK * ch];
        let mut stereo = vec![0f32; CHUNK * 2];
        let mut out: Vec<f32> = Vec::with_capacity(CHUNK * 3);
        loop {
            // Wait for room or a command.
            let (seek, epoch) = {
                let mut r = self.ring();
                loop {
                    if r.stop {
                        return;
                    }
                    if let Some(ms) = r.seek.take() {
                        break (Some(ms), r.epoch);
                    }
                    if !r.eof && r.buf.len() < cap {
                        break (None, r.epoch);
                    }
                    r = self.cv.wait(r).unwrap_or_else(|e| e.into_inner());
                }
            };
            if let Some(ms) = seek {
                let mut res = self.player.seek_ms(ms);
                // A seek keeps the state, but a song that ended stops: play again.
                if res.is_ok() && self.player.state() != player::State::Playing {
                    res = self.player.play();
                    if res.is_ok() && ms > 0 {
                        res = self.player.seek_ms(ms);
                    }
                }
                if let Err(e) = res {
                    *self.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                    let mut r = self.ring();
                    if r.epoch == epoch {
                        r.eof = true;
                    }
                }
                rs.reset();
                continue;
            }
            let got = self.player.read(&mut raw, CHUNK);
            to_stereo(&raw[..got * ch], ch, &mut stereo[..got * 2]);
            let g = f32::from_bits(self.gain.load(Ordering::Relaxed));
            if g != 1.0 {
                for s in &mut stereo[..got * 2] {
                    *s *= g;
                }
            }
            fx.process(&mut stereo[..got * 2], 1.0, 1.0);
            out.clear();
            rs.process(&stereo[..got * 2], &mut out);
            let mut r = self.ring();
            if r.epoch == epoch {
                r.buf.extend(out.iter().copied());
                if got < CHUNK {
                    r.eof = true;
                }
            } else {
                rs.reset();
            }
        }
    }
}

/// Mixes any channel count down to (or up to) interleaved stereo.
fn to_stereo(src: &[f32], ch: usize, dst: &mut [f32]) {
    match ch {
        2 => dst.copy_from_slice(src),
        1 => {
            for (i, s) in src.iter().enumerate() {
                dst[2 * i] = *s;
                dst[2 * i + 1] = *s;
            }
        }
        _ => {
            for (i, fr) in src.chunks_exact(ch).enumerate() {
                dst[2 * i] = fr[0];
                dst[2 * i + 1] = fr[1];
            }
        }
    }
}

/// A streaming cubic (Catmull-Rom) resampler for interleaved stereo.
pub struct Resampler {
    ratio: f64,
    pos: f64,
    buf: Vec<f32>,
    same: bool,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Resampler {
        Resampler {
            ratio: from as f64 / to as f64,
            pos: 0.0,
            buf: Vec::new(),
            same: from == to,
        }
    }

    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.buf.clear();
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.same {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);
        let n = self.buf.len() / 2;
        let at =
            |i: isize, ch: usize, buf: &[f32]| buf[(i.clamp(0, n as isize - 1) as usize) * 2 + ch];
        while (self.pos.floor() as usize) + 2 < n {
            let i = self.pos.floor() as isize;
            let t = (self.pos - i as f64) as f32;
            for ch in 0..2 {
                let (p0, p1, p2, p3) = (
                    at(i - 1, ch, &self.buf),
                    at(i, ch, &self.buf),
                    at(i + 1, ch, &self.buf),
                    at(i + 2, ch, &self.buf),
                );
                let v = 0.5
                    * ((2.0 * p1)
                        + (-p0 + p2) * t
                        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
                        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t);
                out.push(v);
            }
            self.pos += self.ratio;
        }
        let drop = (self.pos.floor() as usize).saturating_sub(1).min(n);
        self.buf.drain(..drop * 2);
        self.pos -= drop as f64;
    }
}

/// What the output callback plays.
pub struct Mixer {
    pub cur: Option<Arc<Voice>>,
    pub next: Option<Arc<Voice>>,
    pub paused: bool,
    pub events: Sender<Event>,
}

/// State shared by the output callback and the engine.
pub struct Shared {
    pub mixer: Mutex<Mixer>,
    /// The volume, 0 to 2 (f32 bits).
    volume: AtomicU32,
    pub out_rate: u32,
    last_volume: Mutex<f32>,
    limit_gain: Mutex<f32>,
}

impl Shared {
    pub fn new(out_rate: u32, events: Sender<Event>) -> Arc<Shared> {
        Arc::new(Shared {
            mixer: Mutex::new(Mixer {
                cur: None,
                next: None,
                paused: false,
                events,
            }),
            volume: AtomicU32::new(1f32.to_bits()),
            out_rate,
            last_volume: Mutex::new(1.0),
            limit_gain: Mutex::new(1.0),
        })
    }

    pub fn set_volume(&self, v: f32) {
        self.volume
            .store(v.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn mixer(&self) -> std::sync::MutexGuard<'_, Mixer> {
        self.mixer.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Fills `out` (interleaved stereo) with what is playing.
    pub fn render(&self, out: &mut [f32]) {
        out.fill(0.0);
        let frames = out.len() / 2;
        {
            let mut m = self.mixer();
            if !m.paused {
                let mut filled = 0;
                while filled < frames {
                    let Some(v) = m.cur.clone() else { break };
                    filled += v.pull(&mut out[filled * 2..]);
                    if filled >= frames {
                        break;
                    }
                    if !v.finished() {
                        break; // an underrun: silence until the decoder catches up
                    }
                    if let Some(next) = m.next.take() {
                        let _ = m.events.send(Event::Advanced(v.id));
                        m.cur = Some(next);
                        continue;
                    }
                    if !v.end_sent.swap(true, Ordering::Relaxed) {
                        let _ = m.events.send(Event::Ended(v.id));
                    }
                    break;
                }
            }
        }
        // The volume, ramped over the buffer so that changes do not click;
        // above 100% a limiter keeps the sound from clipping.
        let target = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let mut last = self.last_volume.lock().unwrap_or_else(|e| e.into_inner());
        let step = (target - *last) / frames.max(1) as f32;
        let mut g = *last;
        let mut lim = self.limit_gain.lock().unwrap_or_else(|e| e.into_inner());
        let release = 1.0 - (-1.0 / (0.08 * self.out_rate as f32)).exp();
        for fr in out.chunks_exact_mut(2) {
            g += step;
            let (mut l, mut r) = (fr[0] * g, fr[1] * g);
            if *lim < 1.0 {
                *lim = (*lim + (1.0 - *lim) * release).min(1.0);
            }
            let peak = l.abs().max(r.abs()) * *lim;
            if peak > 0.98 {
                *lim *= 0.98 / peak;
            }
            l *= *lim;
            r *= *lim;
            fr[0] = l;
            fr[1] = r;
        }
        *last = target;
    }
}

/// The sound device (or a silent clock when there is none).
pub struct Output {
    pub shared: Arc<Shared>,
    pub device_name: String,
    pub is_null: bool,
}

impl Output {
    /// Opens the default output device. When there is none (or `MOZVOX_AUDIO=null`
    /// is set) a silent clock drives the player so that everything else works.
    pub fn open(events: Sender<Event>, silent: bool) -> Output {
        if !silent && std::env::var("MOZVOX_AUDIO").as_deref() != Ok("null") {
            match open_device(events.clone()) {
                Ok(o) => return o,
                Err(e) => crate::logf!("audio output: {e}; playing silently"),
            }
        }
        let shared = Shared::new(48000, events);
        let s = shared.clone();
        crate::crash::spawn("null audio", move || {
            let frames = 960usize; // 20 ms
            let mut buf = vec![0f32; frames * 2];
            let mut next = std::time::Instant::now();
            loop {
                s.render(&mut buf);
                next += Duration::from_millis(20);
                let now = std::time::Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
        });
        Output {
            shared,
            device_name: "no output device".into(),
            is_null: true,
        }
    }
}

fn open_device(events: Sender<Event>) -> Result<Output, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let (tx, rx) = std::sync::mpsc::channel::<Result<(Arc<Shared>, String), String>>();
    // The stream is not Send: it lives on a thread of its own.
    std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let built = (|| -> Result<(Arc<Shared>, cpal::Stream, String), String> {
                let host = cpal::default_host();
                let device = host.default_output_device().ok_or("no output device")?;
                let name = device
                    .description()
                    .map(|d| d.to_string())
                    .unwrap_or_else(|_| "audio output".into());
                let config = device.default_output_config().map_err(|e| e.to_string())?;
                let fmt = config.sample_format();
                let cfg: cpal::StreamConfig = config.into();
                let shared = Shared::new(cfg.sample_rate, events);
                let stream = match fmt {
                    cpal::SampleFormat::F32 => build_stream::<f32>(&device, cfg, shared.clone()),
                    cpal::SampleFormat::I16 => build_stream::<i16>(&device, cfg, shared.clone()),
                    cpal::SampleFormat::U16 => build_stream::<u16>(&device, cfg, shared.clone()),
                    cpal::SampleFormat::I32 => build_stream::<i32>(&device, cfg, shared.clone()),
                    f => Err(format!("unsupported sample format {f}")),
                }?;
                stream.play().map_err(|e| e.to_string())?;
                Ok((shared, stream, name))
            })();
            match built {
                Ok((shared, stream, name)) => {
                    let _ = tx.send(Ok((shared, name)));
                    // Keep the stream alive for the life of the process.
                    let _keep = stream;
                    loop {
                        std::thread::park();
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        })
        .map_err(|e| e.to_string())?;
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok((shared, name))) => Ok(Output {
            shared,
            device_name: name,
            is_null: false,
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("the audio device did not answer".into()),
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    cfg: cpal::StreamConfig,
    shared: Arc<Shared>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let channels = cfg.channels as usize;
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_output_stream(
            cfg,
            move |data: &mut [T], _| {
                let frames = data.len() / channels.max(1);
                scratch.resize(frames * 2, 0.0);
                shared.render(&mut scratch);
                for (i, fr) in data.chunks_exact_mut(channels).enumerate() {
                    let (l, r) = (scratch[2 * i], scratch[2 * i + 1]);
                    for (c, s) in fr.iter_mut().enumerate() {
                        let v = match (channels, c) {
                            (1, _) => (l + r) * 0.5,
                            (_, 0) => l,
                            (_, 1) => r,
                            _ => 0.0,
                        };
                        *s = T::from_sample(v);
                    }
                }
            },
            |e| crate::logf!("audio stream: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_preserves_a_tone_across_rates() {
        let (from, to) = (44100u32, 48000u32);
        let n = 44100;
        let input: Vec<f32> = (0..n)
            .flat_map(|i| {
                let s = (2.0 * std::f64::consts::PI * 440.0 * i as f64 / from as f64).sin() as f32
                    * 0.5;
                [s, s]
            })
            .collect();
        let mut rs = Resampler::new(from, to);
        let mut out = Vec::new();
        for chunk in input.chunks(2048 * 2) {
            rs.process(chunk, &mut out);
        }
        let frames = out.len() / 2;
        assert!((frames as i64 - 48000).abs() < 8, "{frames}");
        // The output follows the same sine at the new rate.
        let mut worst = 0f32;
        for i in 10..frames - 10 {
            let want =
                (2.0 * std::f64::consts::PI * 440.0 * i as f64 / to as f64).sin() as f32 * 0.5;
            worst = worst.max((out[2 * i] - want).abs());
        }
        assert!(worst < 0.01, "worst error {worst}");
    }

    #[test]
    fn same_rate_passes_through() {
        let mut rs = Resampler::new(44100, 44100);
        let mut out = Vec::new();
        rs.process(&[0.1, 0.2, 0.3, 0.4], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3, 0.4]);
    }

    #[test]
    fn channels_mix_to_stereo() {
        let mut d = [0f32; 4];
        to_stereo(&[0.5, -0.5], 1, &mut d);
        assert_eq!(d, [0.5, 0.5, -0.5, -0.5]);
        let mut d = [0f32; 2];
        to_stereo(&[1.0, 2.0, 3.0, 4.0], 4, &mut d);
        assert_eq!(d, [1.0, 2.0]);
    }
}
