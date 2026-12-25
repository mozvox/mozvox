//! Plays the queue: it opens each track with mozvox-core, feeds it to the
//! audio output, and moves on at the end of a track.

pub mod audio;
pub mod loud;

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::dsp;
use crate::player;
use crate::queue::{Queue, Repeat};
use crate::settings::Effects;
use crate::util;

use audio::{Event, Output, Voice};

/// Why a track stopped being heard.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EndReason {
    /// Played to its end.
    Finished,
    /// The user moved to another track.
    Skipped,
    /// The user pressed Stop.
    Stopped,
    /// It could not be opened or decoded.
    Error,
    /// The player shut down.
    Closed,
}

impl EndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            EndReason::Finished => "finished",
            EndReason::Skipped => "skipped",
            EndReason::Stopped => "stopped",
            EndReason::Error => "error",
            EndReason::Closed => "closed",
        }
    }
}

/// A track that stopped being heard (for the listening history).
#[derive(Clone, Debug)]
pub struct Ended {
    pub index: Option<usize>,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub kind: String,
    /// Unix seconds.
    pub started: i64,
    /// The track length; zero if unknown.
    pub duration: Duration,
    pub reason: EndReason,
    /// Where in the track it stopped.
    pub position: Duration,
    /// Audio actually heard, not counting seeks.
    pub listened: Duration,
    pub err: Option<String>,
}

impl Ended {
    pub fn to_history(&self) -> crate::history::Ended {
        crate::history::Ended {
            path: self.path.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            kind: self.kind.clone(),
            started: self.started,
            duration_ms: self.duration.as_millis() as i64,
            reason: self.reason.as_str().into(),
            position_ms: self.position.as_millis() as i64,
            listened_ms: self.listened.as_millis() as i64,
            error: self.err.clone(),
        }
    }
}

/// The loaded track's details, read from the file as it opens.
#[derive(Clone, Debug, Default)]
pub struct Current {
    pub path: String,
    pub meta: HashMap<String, String>,
    /// Zero if unknown.
    pub duration: Duration,
    pub lyrics: String,
    /// The encoded picture, if any.
    pub cover: Option<Arc<Vec<u8>>>,
    pub chapters: Vec<player::Chapter>,
    pub subsongs: u32,
}

/// Tells the interface what changed; the callbacks run on engine threads and
/// must not block.
pub struct Callbacks {
    /// The queue, the current track or the transport state changed.
    pub changed: Box<dyn Fn() + Send + Sync>,
    /// A track stopped being heard.
    pub ended: Box<dyn Fn(Ended) + Send + Sync>,
    /// A track could not be opened or decoded.
    pub error: Box<dyn Fn(String, String) + Send + Sync>,
}

/// A track opened and ready to play.
struct Loaded {
    voice: Arc<Voice>,
    info: Arc<Current>,
}

struct State {
    q: Queue<String>,
    repeat: Repeat,
    volume: f64,
    /// Index in the queue of the loaded track.
    cur: Option<usize>,
    voice: Option<Arc<Voice>>,
    info: Option<Arc<Current>>,
    next: Option<Loaded>,
    /// Counts loads and unloads; a load that finds it changed is out of date.
    load_tok: u64,
    /// The file being opened, with what to do when it is.
    load_path: Option<String>,
    load_play: bool,
    /// Songs in a row that failed to open and were passed over; a round of them stops the skipping.
    fail_run: usize,
    /// The next `load` is a skip over a failed song, not the user's.
    skipping: bool,
    pending_seek: Option<Duration>,
    gapless: bool,
    /// Previous restarts a track that has played for a while, before going back.
    previous_restarts: bool,
    effects: Effects,
    started: i64,
    paused: bool,
    closed: bool,
    /// Bumped whenever the queue's tracks or their order change.
    qv: u64,
    voice_ids: u64,
}

struct Inner {
    cb: Callbacks,
    st: Mutex<State>,
    out: Output,
    fx: dsp::Handle,
    loud: loud::Loudness,
    /// Tracks being opened on background threads (inside the decoder library).
    opening: Arc<std::sync::atomic::AtomicUsize>,
}

/// Counts a track being opened for as long as it lives.
struct Opening(Arc<std::sync::atomic::AtomicUsize>);

impl Opening {
    fn new(c: &Arc<std::sync::atomic::AtomicUsize>) -> Opening {
        c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Opening(c.clone())
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Safe for concurrent use.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    /// An engine with an empty queue.
    pub fn new(cb: Callbacks) -> Engine {
        Engine::with_output(cb, false)
    }

    /// An engine that plays to a silent clock: for tests and machines without sound.
    pub fn silent(cb: Callbacks) -> Engine {
        Engine::with_output(cb, true)
    }

    fn with_output(cb: Callbacks, silent: bool) -> Engine {
        let (tx, rx) = channel();
        let out = Output::open(tx, silent);
        let effects = Effects::default();
        let seed = util::unix_now() as u64 ^ std::process::id() as u64;
        let weak: Arc<Mutex<Option<std::sync::Weak<Inner>>>> = Arc::new(Mutex::new(None));
        let w2 = weak.clone();
        let loud = loud::Loudness::new(move |path| {
            if let Some(inner) = w2
                .lock()
                .ok()
                .and_then(|g| g.as_ref().and_then(|w| w.upgrade()))
            {
                let e = Engine { inner };
                let mut g = e.g();
                if g.info.as_ref().is_some_and(|i| i.path == path) {
                    e.apply_gain(&mut g);
                }
            }
        });
        let inner = Arc::new(Inner {
            cb,
            st: Mutex::new(State {
                q: Queue::new(seed),
                repeat: Repeat::Off,
                volume: 1.0,
                cur: None,
                voice: None,
                info: None,
                next: None,
                load_tok: 0,
                load_path: None,
                load_play: false,
                fail_run: 0,
                skipping: false,
                pending_seek: None,
                gapless: true,
                previous_restarts: false,
                effects: effects.clone(),
                started: 0,
                paused: false,
                closed: false,
                qv: 0,
                voice_ids: 0,
            }),
            out,
            fx: dsp::Handle::new(effects.params()),
            loud,
            opening: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });
        *weak.lock().unwrap() = Some(Arc::downgrade(&inner));
        let e = Engine { inner };
        let ev = e.clone();
        crate::crash::spawn("engine events", move || ev.event_loop(rx));
        e
    }

    fn g(&self) -> MutexGuard<'_, State> {
        self.inner.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn changed(&self) {
        (self.inner.cb.changed)();
    }

    /// The name of the sound device in use.
    pub fn device_name(&self) -> String {
        self.inner.out.device_name.clone()
    }

    /// Changes the sound effects and the normalization; the playing track
    /// hears them at once.
    pub fn set_effects(&self, mut fx: Effects) {
        fx.validate();
        self.inner.fx.set(fx.params());
        let mut g = self.g();
        g.effects = fx;
        self.apply_gain(&mut g);
        if let Some(n) = &g.next {
            let (gain, _) = self.gain_of(&g, &n.info);
            n.voice.set_gain(gain);
        }
    }

    fn gain_of(&self, g: &State, info: &Current) -> (f32, bool) {
        loud::gain_for(&g.effects.normalize, &info.meta, || {
            self.inner.loud.get(&info.path)
        })
    }

    /// Sets the loaded track's normalization gain, asking for its loudness to
    /// be measured when that is what it needs.
    fn apply_gain(&self, g: &mut State) {
        let (Some(v), Some(info)) = (g.voice.clone(), g.info.clone()) else {
            return;
        };
        let (gain, ok) = self.gain_of(g, &info);
        if !ok {
            self.inner.loud.want(&info.path);
        }
        v.set_gain(gain);
    }

    // ---- reading state ----

    /// The queue's tracks.
    pub fn queue(&self) -> Vec<String> {
        self.g().q.items()
    }

    pub fn queue_len(&self) -> usize {
        self.g().q.len()
    }

    /// The queue index of the current track.
    pub fn index(&self) -> Option<usize> {
        self.g().cur
    }

    /// The loaded track's details.
    pub fn current(&self) -> Option<Arc<Current>> {
        self.g().info.clone()
    }

    /// Whether the loaded track is audible.
    pub fn playing(&self) -> bool {
        let g = self.g();
        g.voice.is_some() && !g.paused
    }

    /// Whether a track is loaded (playing or paused).
    pub fn loaded(&self) -> bool {
        self.g().voice.is_some()
    }

    /// Where the loaded track is heard.
    pub fn position(&self) -> Duration {
        match self.g().voice.clone() {
            Some(v) => v.position(),
            None => Duration::ZERO,
        }
    }

    /// The loaded track's length; zero if unknown.
    pub fn duration(&self) -> Duration {
        self.g()
            .info
            .as_ref()
            .map(|i| i.duration)
            .unwrap_or_default()
    }

    /// The file being opened.
    pub fn loading(&self) -> Option<String> {
        self.g().load_path.clone()
    }

    pub fn repeat(&self) -> Repeat {
        self.g().repeat
    }

    /// Changes whenever the queue's tracks or their order do.
    pub fn queue_version(&self) -> u64 {
        self.g().qv
    }

    // ---- control ----

    /// Replaces the queue and loads the track at `start` (None loads none).
    pub fn set_queue(&self, paths: Vec<String>, start: Option<usize>, play: bool) {
        {
            let mut g = self.g();
            g.qv += 1;
            self.end(&mut g, EndReason::Skipped);
            g.q.set(paths, start.unwrap_or(0));
            g.cur = None;
            if let Some(s) = start.filter(|s| *s < g.q.len()) {
                self.load(&mut g, s, play);
            }
        }
        self.changed();
    }

    /// Plays the queue's track `i`.
    pub fn play_index(&self, i: usize) {
        {
            let mut g = self.g();
            if i < g.q.len() {
                self.end(&mut g, EndReason::Skipped);
                g.q.jump(i);
                self.load(&mut g, i, true);
            }
        }
        self.changed();
    }

    /// Plays or pauses; with nothing loaded it starts the queue.
    pub fn toggle(&self) {
        {
            let mut g = self.g();
            if g.load_path.is_some() {
                g.load_play = !g.load_play;
            } else if g.voice.is_none() {
                if g.q.len() > 0 {
                    let i = g.q.current().unwrap_or(0);
                    self.load(&mut g, i, true);
                }
            } else if g.paused {
                let (v, d) = (
                    g.voice.clone().unwrap(),
                    g.info.as_ref().map(|i| i.duration).unwrap_or_default(),
                );
                // Ended and paused (the pause came late): start over.
                if !d.is_zero() && v.position() >= d {
                    v.seek(0);
                }
                g.paused = false;
                self.inner.out.shared.mixer().paused = false;
            } else {
                g.paused = true;
                self.inner.out.shared.mixer().paused = true;
            }
        }
        self.changed();
    }

    /// Starts playing if not already.
    pub fn play(&self) {
        if !self.playing() {
            self.toggle();
        }
    }

    /// Pauses if playing.
    pub fn pause(&self) {
        if self.playing() {
            self.toggle();
        }
    }

    /// Stops playback and unloads the track; the queue stays.
    pub fn stop(&self) {
        {
            let mut g = self.g();
            self.end(&mut g, EndReason::Stopped);
        }
        self.changed();
    }

    /// Moves to the next track (at the end of the queue it stops).
    pub fn next(&self) {
        self.advance(false);
    }

    /// Moves to the previous track (or, with `set_previous_restarts`, restarts a track
    /// that has played for more than 3 s first).
    pub fn previous(&self) {
        {
            let mut g = self.g();
            if let Some(v) = g.voice.clone().filter(|_| g.previous_restarts) {
                if v.position() > Duration::from_secs(3) {
                    v.seek(0);
                    return;
                }
            }
            if let Some(i) = g.q.previous() {
                self.end(&mut g, EndReason::Skipped);
                self.load(&mut g, i, true);
            }
        }
        self.changed();
    }

    fn advance(&self, auto: bool) {
        {
            let mut g = self.g();
            let reason = if auto {
                EndReason::Finished
            } else {
                EndReason::Skipped
            };
            let n = g.q.next(auto);
            self.end(&mut g, reason);
            if let Some(i) = n {
                self.load(&mut g, i, true);
            }
        }
        self.changed();
    }

    /// Moves within the loaded track.
    pub fn seek(&self, pos: Duration) {
        let mut g = self.g();
        let d = g.info.as_ref().map(|i| i.duration).unwrap_or_default();
        let Some(v) = g.voice.clone() else {
            if g.load_path.is_some() {
                g.pending_seek = Some(pos); // done as the track opens
            }
            return;
        };
        let mut pos = pos;
        if !d.is_zero() {
            pos = pos.min(d.saturating_sub(Duration::from_millis(50)));
        }
        drop(g);
        v.seek(pos.as_millis() as i64);
    }

    /// Sets the gain, 0 to 2.
    pub fn set_volume(&self, v: f64) {
        let v = v.clamp(0.0, 2.0);
        self.g().volume = v;
        self.inner.out.shared.set_volume(v as f32);
    }

    pub fn set_repeat(&self, r: Repeat) {
        let mut g = self.g();
        g.repeat = r;
        g.q.set_repeat(r);
        self.prepare_next(&mut g);
    }

    pub fn set_shuffle(&self, on: bool) {
        let mut g = self.g();
        g.q.set_shuffle(on);
        self.prepare_next(&mut g);
    }

    /// Adds tracks at queue position `at` (None: the end); `next` puts them
    /// after the current one.
    pub fn insert(&self, at: Option<usize>, paths: Vec<String>, next: bool) {
        {
            let mut g = self.g();
            g.qv += 1;
            let at = at.unwrap_or(g.q.len());
            g.q.insert(at, paths, next);
            self.fix_cur(&mut g);
        }
        self.changed();
    }

    /// Drops the tracks at the queue indexes; a removed current track stops.
    pub fn remove(&self, idx: &[usize]) {
        {
            let mut g = self.g();
            g.qv += 1;
            if g.cur.is_some_and(|c| idx.contains(&c)) {
                self.end(&mut g, EndReason::Skipped);
            }
            g.q.remove(idx);
            self.fix_cur(&mut g);
        }
        self.changed();
    }

    /// Moves one queue track.
    pub fn move_item(&self, from: usize, to: usize) {
        {
            let mut g = self.g();
            g.qv += 1;
            g.q.move_item(from, to);
            self.fix_cur(&mut g);
        }
        self.changed();
    }

    /// Reorders the whole queue: `order[i]` is the old index of the new track i.
    pub fn permute(&self, order: &[usize]) {
        {
            let mut g = self.g();
            g.qv += 1;
            g.q.permute(order);
            self.fix_cur(&mut g);
        }
        self.changed();
    }

    /// Re-reads which queue index the loaded track has.
    fn fix_cur(&self, g: &mut State) {
        if g.voice.is_none() {
            if g.load_path.is_none() {
                g.cur = None;
            } else if let Some(i) = g.q.current() {
                g.cur = Some(i);
            }
            return;
        }
        if let Some(i) = g.q.current() {
            g.cur = Some(i);
        }
        self.prepare_next(g);
    }

    /// Whether Previous first restarts a track that has played for more than 3 s.
    pub fn set_previous_restarts(&self, on: bool) {
        self.g().previous_restarts = on;
    }

    /// Turns the preparation of the next track on or off.
    pub fn set_gapless(&self, on: bool) {
        let mut g = self.g();
        g.gapless = on;
        if on {
            self.prepare_next(&mut g);
        } else {
            self.drop_next(&mut g);
        }
    }

    /// Stops playback and shuts the engine down.
    pub fn close(&self) {
        let voices: Vec<Arc<Voice>> = {
            let mut g = self.g();
            if g.closed {
                return;
            }
            g.closed = true;
            let mut v: Vec<Arc<Voice>> = g.voice.iter().cloned().collect();
            v.extend(g.next.iter().map(|n| n.voice.clone()));
            self.drop_next(&mut g);
            self.end(&mut g, EndReason::Closed);
            v
        };
        // Nothing may be inside the decoder library when the process exits: wait (a little)
        // for the tracks still being opened.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while self.inner.opening.load(std::sync::atomic::Ordering::SeqCst) > 0
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        for v in voices {
            v.shutdown();
        }
    }

    // ---- loading ----

    fn drop_next(&self, g: &mut State) {
        let mut m = self.inner.out.shared.mixer();
        if m.next.is_none() && g.next.is_some() {
            return; // the output already moved on to it: `on_advanced` takes it
        }
        m.next = None;
        drop(m);
        if let Some(n) = g.next.take() {
            n.voice.stop();
        }
    }

    /// Unloads the track and reports it.
    fn end(&self, g: &mut State, reason: EndReason) {
        g.load_tok += 1; // a load still on its way is out of date
        g.load_path = None;
        let Some(v) = g.voice.take() else { return };
        let info = g.info.take().unwrap_or_default();
        let end = self.ended_of(g, &v, &info, reason);
        {
            let mut m = self.inner.out.shared.mixer();
            m.cur = None;
            m.paused = false;
        }
        v.stop();
        g.paused = false;
        let cb = self.clone();
        std::thread::spawn(move || (cb.inner.cb.ended)(end));
    }

    fn ended_of(&self, g: &State, v: &Voice, info: &Current, reason: EndReason) -> Ended {
        Ended {
            index: g.cur,
            path: info.path.clone(),
            title: info.meta.get("title").cloned().unwrap_or_default(),
            artist: info.meta.get("artist").cloned().unwrap_or_default(),
            kind: util::ext_of(&info.path),
            started: g.started,
            duration: info.duration,
            reason,
            position: v.position(),
            listened: v.heard(),
            err: v.error(),
        }
    }

    /// Opens a track; it touches no engine state, so it runs unlocked.
    fn build(&self, id: u64, path: &str, volume_gain: f32) -> Result<Loaded, String> {
        let p = player::Player::open(Path::new(path))?;
        p.play()?;
        let meta = p.metadata();
        let mut info = Current {
            path: path.into(),
            lyrics: p.lyrics(),
            chapters: p.chapters(),
            subsongs: p.subsong_count(),
            ..Default::default()
        };
        info.meta = meta;
        let d = p.duration_ms();
        if d > 0 {
            info.duration = Duration::from_millis(d as u64);
        }
        if let Some(pic) = p.pictures().into_iter().next() {
            info.cover = Some(Arc::new(pic.data));
        }
        let voice = Voice::start(
            id,
            path,
            p,
            self.inner.out.shared.out_rate,
            self.inner.fx.clone(),
        );
        voice.set_gain(volume_gain);
        Ok(Loaded {
            voice,
            info: Arc::new(info),
        })
    }

    fn next_voice_id(g: &mut State) -> u64 {
        g.voice_ids += 1;
        g.voice_ids
    }

    /// Starts queue track `i`. A prepared track starts at once; any other is
    /// opened on its own thread, because opening can take seconds (some
    /// formats are scanned for their length) and the interface must not wait.
    fn load(&self, g: &mut State, i: usize, play: bool) {
        if !g.skipping {
            g.fail_run = 0;
        }
        g.skipping = false;
        let path = g.q.item(i).clone();
        g.cur = Some(i);
        g.load_tok += 1;
        if g.next.as_ref().is_some_and(|n| n.voice.path == path) {
            let n = g.next.take().unwrap();
            self.inner.out.shared.mixer().next = None;
            g.load_path = None;
            self.install(g, n, play);
            self.prepare_next(g);
            return;
        }
        self.drop_next(g);
        let tok = g.load_tok;
        g.load_path = Some(path.clone());
        g.load_play = play;
        g.pending_seek = None;
        let id = Self::next_voice_id(g);
        let e = self.clone();
        // Counted before the thread starts, so that `close` sees it.
        let opening = Opening::new(&self.inner.opening);
        crate::crash::spawn("engine load", move || {
            let _opening = opening;
            let res = e.build(id, &path, 1.0);
            let mut g = e.g();
            if g.closed || g.load_tok != tok {
                if let Ok(l) = res {
                    l.voice.stop();
                }
                return;
            }
            g.load_path = None;
            match res {
                Err(err) => {
                    e.fail(&mut g, i, &path, err);
                    // A song that cannot be played is passed over: on to the next one, until a
                    // whole round of the queue has failed.
                    if g.fail_run < g.q.len() {
                        g.fail_run += 1;
                        let play = g.load_play;
                        if let Some(n) = g.q.next(false) {
                            g.skipping = true;
                            e.load(&mut g, n, play);
                        }
                    }
                }
                Ok(l) => {
                    g.fail_run = 0;
                    let play = g.load_play;
                    let seek = g.pending_seek.take();
                    e.install(&mut g, l, play);
                    if let Some(s) = seek {
                        if let Some(v) = g.voice.clone() {
                            v.seek(s.as_millis() as i64);
                        }
                    }
                    e.prepare_next(&mut g);
                }
            }
            drop(g);
            e.changed();
        });
    }

    fn install(&self, g: &mut State, l: Loaded, play: bool) {
        g.voice = Some(l.voice.clone());
        g.info = Some(l.info);
        g.started = util::unix_now();
        g.paused = !play;
        {
            let mut m = self.inner.out.shared.mixer();
            m.cur = Some(l.voice);
            m.paused = !play;
        }
        self.apply_gain(g);
    }

    /// Reports a track that did not open.
    fn fail(&self, g: &mut State, i: usize, path: &str, err: String) {
        let e = self.clone();
        let (p, er) = (path.to_string(), err.clone());
        std::thread::spawn(move || (e.inner.cb.error)(p, er));
        let end = Ended {
            index: Some(i),
            path: path.into(),
            title: String::new(),
            artist: String::new(),
            kind: util::ext_of(path),
            started: util::unix_now(),
            duration: Duration::ZERO,
            reason: EndReason::Error,
            position: Duration::ZERO,
            listened: Duration::ZERO,
            err: Some(err),
        };
        let e = self.clone();
        std::thread::spawn(move || (e.inner.cb.ended)(end));
        g.voice = None;
        g.info = None;
    }

    /// Opens the track that follows the current one in the background, so that
    /// it starts the moment the current one ends.
    fn prepare_next(&self, g: &mut State) {
        if !g.gapless || g.closed || g.voice.is_none() {
            return;
        }
        let nx = g.q.peek_next(true);
        let Some(i) = nx.filter(|_| g.repeat != Repeat::One) else {
            self.drop_next(g);
            return;
        };
        let path = g.q.item(i).clone();
        if let Some(n) = &g.next {
            if n.voice.path == path {
                return;
            }
            self.drop_next(g);
        }
        let cur_id = g.voice.as_ref().map(|v| v.id).unwrap_or(0);
        let id = Self::next_voice_id(g);
        let e = self.clone();
        crate::crash::spawn("engine prepare", move || {
            let Ok(l) = e.build(id, &path, 1.0) else {
                return;
            };
            let mut g = e.g();
            let stale = g.closed
                || g.next.is_some()
                || g.voice.as_ref().map(|v| v.id) != Some(cur_id)
                || g.q.peek_next(true).map(|j| g.q.item(j).clone()).as_deref()
                    != Some(path.as_str());
            if stale {
                l.voice.stop();
                return;
            }
            let (gain, ok) = e.gain_of(&g, &l.info);
            if !ok {
                e.inner.loud.want(&l.info.path);
            }
            l.voice.set_gain(gain);
            e.inner.out.shared.mixer().next = Some(l.voice.clone());
            g.next = Some(l);
        });
    }

    // ---- what the output tells ----

    fn event_loop(&self, rx: Receiver<Event>) {
        for ev in rx {
            crate::crash::guard("engine event", || match ev {
                Event::Advanced(id) => self.on_advanced(id),
                Event::Ended(id) => self.on_ended(id),
            });
        }
    }

    /// The output moved on to the prepared next track by itself.
    fn on_advanced(&self, old_id: u64) {
        {
            let mut g = self.g();
            let Some(old) = g.voice.clone().filter(|v| v.id == old_id) else {
                return;
            };
            let info = g.info.clone().unwrap_or_default();
            let end = self.ended_of(&g, &old, &info, EndReason::Finished);
            old.stop();
            if let Some(i) = g.q.next(true) {
                g.cur = Some(i);
            }
            match g.next.take() {
                Some(n) => {
                    g.voice = Some(n.voice);
                    g.info = Some(n.info);
                }
                None => {
                    g.voice = None;
                    g.info = None;
                }
            }
            g.started = util::unix_now();
            self.apply_gain(&mut g);
            self.prepare_next(&mut g);
            let e = self.clone();
            std::thread::spawn(move || (e.inner.cb.ended)(end));
        }
        self.changed();
    }

    /// The current track played to its end with nothing prepared after it.
    fn on_ended(&self, id: u64) {
        let (err, path) = {
            let g = self.g();
            let Some(v) = g.voice.clone().filter(|v| v.id == id) else {
                return;
            };
            (
                v.error(),
                g.info.as_ref().map(|i| i.path.clone()).unwrap_or_default(),
            )
        };
        if let Some(err) = err {
            {
                let mut g = self.g();
                self.end(&mut g, EndReason::Error);
            }
            (self.inner.cb.error)(path, err);
            self.changed();
            return;
        }
        if self.repeat() == Repeat::One {
            let g = self.g();
            if let Some(v) = g.voice.clone().filter(|v| v.id == id) {
                v.seek(0);
            }
            return;
        }
        let stale = self.g().voice.as_ref().map(|v| v.id) != Some(id);
        if !stale {
            self.advance(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;

    #[test]
    fn end_reasons_have_the_history_names() {
        assert_eq!(EndReason::Finished.as_str(), "finished");
        assert_eq!(EndReason::Closed.as_str(), "closed");
    }

    #[test]
    fn queue_control_without_audio() {
        let e = Engine::silent(Callbacks {
            changed: Box::new(|| {}),
            ended: Box::new(|_| {}),
            error: Box::new(|_, _| {}),
        });
        assert_eq!(e.queue_len(), 0);
        e.insert(None, vec!["/a".into(), "/b".into(), "/c".into()], false);
        assert_eq!(e.queue(), vec!["/a", "/b", "/c"]);
        e.move_item(0, 2);
        assert_eq!(e.queue(), vec!["/b", "/c", "/a"]);
        e.permute(&[2, 1, 0]);
        assert_eq!(e.queue(), vec!["/a", "/c", "/b"]);
        e.remove(&[1]);
        assert_eq!(e.queue(), vec!["/a", "/b"]);
        assert!(!e.playing() && e.position() == Duration::ZERO);
        let v = e.queue_version();
        e.insert(Some(0), vec!["/z".into()], false);
        assert!(e.queue_version() > v);
        e.set_volume(5.0);
        e.set_repeat(Repeat::All);
        assert_eq!(e.repeat(), Repeat::All);
        e.close();
    }

    #[test]
    fn effects_are_validated_when_set() {
        let e = Engine::silent(Callbacks {
            changed: Box::new(|| {}),
            ended: Box::new(|_| {}),
            error: Box::new(|_, _| {}),
        });
        let mut fx = Effects {
            bass: 9.0,
            ..Default::default()
        };
        fx.enabled = true;
        e.set_effects(fx);
        assert_eq!(e.g().effects.bass, 1.0);
        let _ = settings::NORMALIZE_OFF;
    }
}

#[cfg(test)]
mod playback_tests {
    use super::*;
    use crate::core;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn asset(rel: &str) -> Option<String> {
        core::load().ok()?;
        let p = std::path::PathBuf::from(std::env::var_os("MOZVOX_TEST_ASSETS")?).join(rel);
        p.exists().then(|| p.to_string_lossy().into_owned())
    }

    fn wait(what: &str, mut ok: impl FnMut() -> bool) {
        for _ in 0..400 {
            if ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn plays_a_queue_gaplessly_and_reports_each_track() {
        let (Some(a), Some(b)) = (asset("ffmpeg/tone.mp3"), asset("ffmpeg/tone-cover.mp3")) else {
            return;
        };
        let ended: Arc<Mutex<Vec<Ended>>> = Arc::default();
        let changes = Arc::new(AtomicUsize::new(0));
        let (e2, c2) = (ended.clone(), changes.clone());
        let e = Engine::silent(Callbacks {
            changed: Box::new(move || {
                c2.fetch_add(1, Ordering::Relaxed);
            }),
            ended: Box::new(move |x| e2.lock().unwrap().push(x)),
            error: Box::new(|_, _| {}),
        });
        e.set_queue(vec![a.clone(), b.clone()], Some(0), true);
        wait("the first track to load", || e.current().is_some());
        assert_eq!(e.index(), Some(0));
        assert!(e.playing());
        let d = e.duration();
        assert!(d > Duration::ZERO);
        wait("the position to move", || {
            e.position() > Duration::from_millis(200)
        });
        // A seek is heard at once, even to a paused track.
        e.seek(Duration::from_millis(100));
        wait("the seek", || e.position() < Duration::from_millis(400));
        e.pause();
        assert!(!e.playing());
        let p = e.position();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(e.position(), p, "paused audio moved");
        e.toggle();
        assert!(e.playing());
        // Seek near the end: the next track follows by itself.
        e.seek(d.saturating_sub(Duration::from_millis(300)));
        wait("the second track", || {
            e.index() == Some(1) && e.current().is_some_and(|c| c.path == b)
        });
        wait("the history event of the first", || {
            !ended.lock().unwrap().is_empty()
        });
        let first = ended.lock().unwrap()[0].clone();
        assert_eq!(
            (first.path.as_str(), first.reason),
            (a.as_str(), EndReason::Finished)
        );
        assert!(first.listened > Duration::ZERO && first.listened < d);
        // The last track ends the queue.
        let d2 = e.duration();
        e.seek(d2.saturating_sub(Duration::from_millis(200)));
        wait("the queue to end", || !e.loaded());
        wait("the second history event", || {
            ended.lock().unwrap().len() >= 2
        });
        assert_eq!(ended.lock().unwrap()[1].reason, EndReason::Finished);
        assert!(changes.load(Ordering::Relaxed) > 0);
        e.close();
    }

    #[test]
    fn repeat_one_replays_and_next_wraps() {
        let Some(a) = asset("ffmpeg/tone.mp3") else {
            return;
        };
        let e = Engine::silent(Callbacks {
            changed: Box::new(|| {}),
            ended: Box::new(|_| {}),
            error: Box::new(|_, _| {}),
        });
        e.set_repeat(Repeat::One);
        e.set_queue(vec![a], Some(0), true);
        wait("loaded", || e.current().is_some());
        let d = e.duration();
        e.seek(d.saturating_sub(Duration::from_millis(250)));
        wait("the track to restart", || {
            let p = e.position();
            e.playing() && p < Duration::from_millis(500) && p > Duration::ZERO
        });
        e.close();
    }

    #[test]
    fn previous_goes_back_or_restarts_first_as_set() {
        let (Some(a), Some(long)) = (
            asset("ffmpeg/tone.mp3"),
            asset("real/v2m/1-dansze-mucyka-reed-fairlight.v2m"),
        ) else {
            return;
        };
        let e = Engine::silent(Callbacks {
            changed: Box::new(|| {}),
            ended: Box::new(|_| {}),
            error: Box::new(|_, _| {}),
        });
        e.set_queue(vec![a, long], Some(1), true);
        wait("loaded", || e.current().is_some());
        e.seek(Duration::from_secs(10));
        wait("the seek", || e.position() >= Duration::from_secs(9));
        // By default Previous goes to the previous track, however far the track is.
        e.previous();
        wait("the first track", || {
            e.index() == Some(0) && e.current().is_some()
        });
        // With the setting on, a track that has played a while restarts first.
        e.play_index(1);
        wait("loaded again", || {
            e.index() == Some(1) && e.current().is_some_and(|c| c.path.ends_with(".v2m"))
        });
        e.set_previous_restarts(true);
        e.seek(Duration::from_secs(10));
        wait("the seek again", || e.position() >= Duration::from_secs(9));
        e.previous();
        wait("the restart", || e.position() < Duration::from_secs(3));
        assert_eq!(e.index(), Some(1));
        e.previous();
        wait("the first track again", || e.index() == Some(0));
        e.close();
    }

    #[test]
    fn a_broken_file_is_reported_and_skipped() {
        let Some(a) = asset("ffmpeg/tone.mp3") else {
            return;
        };
        let errors: Arc<Mutex<Vec<String>>> = Arc::default();
        let e2 = errors.clone();
        let e = Engine::silent(Callbacks {
            changed: Box::new(|| {}),
            ended: Box::new(|_| {}),
            error: Box::new(move |p, _| e2.lock().unwrap().push(p)),
        });
        e.set_queue(vec!["/nonexistent/x.xm".into(), a], Some(0), true);
        wait("the error", || !errors.lock().unwrap().is_empty());
        assert_eq!(errors.lock().unwrap()[0], "/nonexistent/x.xm");
        e.close();
    }

    /// A second of silence as a WAV file.
    fn silent_wav(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("mozvox-eng-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        let (rate, n) = (8000u32, 8000u32);
        let mut b = Vec::new();
        b.extend(b"RIFF");
        b.extend((36 + n).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes()); // PCM
        b.extend(1u16.to_le_bytes()); // mono
        b.extend(rate.to_le_bytes());
        b.extend(rate.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(8u16.to_le_bytes());
        b.extend(b"data");
        b.extend(n.to_le_bytes());
        b.extend(std::iter::repeat_n(128u8, n as usize));
        std::fs::write(&path, b).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn songs_that_cannot_be_played_are_passed_over() {
        let good = silent_wav("good.wav");
        let e = Engine::silent(Callbacks {
            changed: Box::new(|| {}),
            ended: Box::new(|_| {}),
            error: Box::new(|_, _| {}),
        });
        e.set_queue(
            vec![
                "/nonexistent/a.xm".into(),
                "/nonexistent/b.mp3".into(),
                good.clone(),
            ],
            Some(0),
            true,
        );
        wait("the playable song", || {
            e.index() == Some(2) && e.current().is_some_and(|c| c.path == good)
        });
        // A queue of nothing playable stops after one round instead of looping.
        e.set_queue(
            vec!["/nonexistent/a.xm".into(), "/nonexistent/b.xm".into()],
            Some(0),
            true,
        );
        std::thread::sleep(Duration::from_millis(500));
        assert!(e.current().is_none());
        e.close();
    }
}
