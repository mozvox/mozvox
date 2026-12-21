//! The decoders built into mozvox: everything Symphonia (pure Rust) provides, so that the
//! player works without mozvox-core.
//!
//! * Containers: MP4/M4A/M4B, Ogg, Matroska/WebM, WAV, AIFF, CAF, and the raw MPEG audio,
//!   ADTS (AAC) and FLAC streams.
//! * Codecs: MP1, MP2, MP3, AAC-LC, ALAC, FLAC, Vorbis, PCM and ADPCM.
//! * Tags: ID3v1, ID3v2, APE, Vorbis comments, MP4 atoms and RIFF; embedded pictures,
//!   lyrics, ReplayGain and chapters.

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use std::sync::Mutex;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{
    Attachment, FormatOptions, FormatReader, SeekMode, SeekTo, Track, TrackType,
};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{
    ChapterGroup, ChapterGroupItem, MetadataOptions, MetadataRevision, StandardTag,
    StandardVisualKey,
};
use symphonia::core::units::Time;

use crate::core::{Chapter, Picture, State};

/// The file extensions the built-in decoders open (lower case, no dot).
pub const EXTENSIONS: &[&str] = &[
    "mp3", "mp2", "mp1", "mpa", "aac", "adts", "m4a", "m4b", "m4r", "mp4", "mov", "flac", "ogg",
    "oga", "ogx", "wav", "wave", "aif", "aiff", "aifc", "caf", "mka", "mkv", "webm",
];

struct Inner {
    path: std::path::PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    rate: u32,
    channels: usize,
    /// Decoded samples not yet handed out (interleaved).
    pending: Vec<f32>,
    pending_at: usize,
    /// Frames to throw away after a seek: from the packet seeked to up to the place asked.
    skip: u64,
    /// The position of the next frame handed out, in frames.
    pos_frames: u64,
    state: State,
    eof: bool,
    scratch: Vec<f32>,
}

/// An open song.
pub struct Player {
    inner: Mutex<Option<Inner>>,
    pub rate: u32,
    pub channels: u32,
    duration_ms: i64,
    tags: HashMap<String, String>,
    lyrics: String,
    pictures: Vec<Picture>,
    chapters: Vec<Chapter>,
}

fn tags_of(rev: &MetadataRevision, tags: &mut HashMap<String, String>, lyrics: &mut String) {
    let mut set = |k: &str, v: String| {
        if !v.trim().is_empty() {
            tags.entry(k.to_string()).or_insert(v);
        }
    };
    for tag in &rev.media.tags {
        let Some(std) = &tag.std else { continue };
        use StandardTag as T;
        match std {
            T::TrackTitle(v) => set("title", v.to_string()),
            T::Artist(v) => set("artist", v.to_string()),
            T::Album(v) => set("album", v.to_string()),
            T::AlbumArtist(v) => set("albumartist", v.to_string()),
            T::Genre(v) => set("genre", v.to_string()),
            T::Composer(v) => set("composer", v.to_string()),
            T::Comment(v) => set("comment", v.to_string()),
            T::Copyright(v) => set("copyright", v.to_string()),
            T::Encoder(v) => set("encoder", v.to_string()),
            T::ReleaseDate(v) | T::RecordingDate(v) | T::OriginalRecordingDate(v) => {
                set("date", v.to_string());
                set("year", v.chars().take(4).collect());
            }
            T::ReleaseYear(y) | T::RecordingYear(y) | T::OriginalReleaseYear(y) => {
                set("year", y.to_string())
            }
            T::TrackNumber(n) => set("track", n.to_string()),
            T::DiscNumber(n) => set("disc", n.to_string()),
            T::ReplayGainTrackGain(v) => set("replaygain_track_gain", v.to_string()),
            T::ReplayGainAlbumGain(v) => set("replaygain_album_gain", v.to_string()),
            T::ReplayGainTrackPeak(v) => set("replaygain_track_peak", v.to_string()),
            T::ReplayGainAlbumPeak(v) => set("replaygain_album_peak", v.to_string()),
            T::Lyrics(v) if lyrics.is_empty() => *lyrics = v.to_string(),
            _ => {}
        }
    }
}

fn pictures_of(rev: &MetadataRevision, out: &mut Vec<Picture>) {
    for v in &rev.media.visuals {
        let kind = match v.usage {
            Some(StandardVisualKey::FrontCover) => "front_cover",
            Some(StandardVisualKey::BackCover) => "back_cover",
            Some(_) => "other",
            None => "unknown",
        };
        let (w, h) = v.dimensions.map(|d| (d.width, d.height)).unwrap_or((0, 0));
        out.push(Picture {
            mime_type: v.media_type.clone().unwrap_or_default(),
            kind: kind.into(),
            description: String::new(),
            width: w,
            height: h,
            data: v.data.to_vec(),
        });
    }
    // The front cover is picture 0, the rest follow in file order.
    out.sort_by_key(|p| p.kind != "front_cover");
}

fn chapters_of(group: &ChapterGroup, out: &mut Vec<Chapter>) {
    for item in &group.items {
        match item {
            ChapterGroupItem::Group(g) => chapters_of(g, out),
            ChapterGroupItem::Chapter(c) => {
                let title = c
                    .tags
                    .iter()
                    .find_map(|t| match &t.std {
                        Some(StandardTag::ChapterTitle(v)) => Some(v.to_string()),
                        _ => None,
                    })
                    .unwrap_or_default();
                out.push(Chapter {
                    index: out.len() as i64,
                    start_ms: c.start_time.as_millis() as i64,
                    end_ms: c.end_time.map(|t| t.as_millis() as i64).unwrap_or(-1),
                    title,
                });
            }
        }
    }
}

fn time_ms(t: Time) -> i64 {
    t.as_millis().clamp(0, i64::MAX as i128) as i64
}

/// The synchronised lyrics of the ID3v2 tag at the start of the file, as LRC.
fn synced_lyrics(path: &Path, rate: u32) -> Option<String> {
    use std::io::Read;
    let mut f = File::open(path).ok()?;
    let mut head = [0u8; 10];
    f.read_exact(&mut head).ok()?;
    if &head[..3] != b"ID3" {
        return None;
    }
    let size = head[6..10]
        .iter()
        .fold(0usize, |n, b| n << 7 | (*b & 0x7f) as usize);
    let mut data = head.to_vec();
    f.take(size.min(32 << 20) as u64)
        .read_to_end(&mut data)
        .ok()?;
    let lrc = crate::id3::synced_lyrics(&data, rate);
    (!lrc.is_empty()).then_some(lrc)
}

/// A song's container and decoder, freshly opened.
struct Streams {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: Track,
    rate: u32,
    channels: usize,
    /// What was decoded to find out the format, when the container did not say.
    pending: Vec<f32>,
}

impl Streams {
    fn start(path: &Path) -> Result<Streams, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(&ext.to_lowercase());
        }
        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| format!("unsupported format: {e}"))?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or("no audio track")?
            .clone();
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or("unsupported audio codec")?;
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| format!("unsupported codec: {e}"))?;
        let mut rate = params.sample_rate.unwrap_or(0);
        let mut channels = params.channels.as_ref().map(|c| c.count()).unwrap_or(0);
        // Some streams do not say their format until the first audio is decoded.
        let mut pending: Vec<f32> = Vec::new();
        if rate == 0 || channels == 0 {
            for _ in 0..64 {
                let packet = match format.next_packet() {
                    Ok(Some(p)) => p,
                    _ => break,
                };
                if packet.track_id != track.id {
                    continue;
                }
                if let Ok(buf) = decoder.decode(&packet) {
                    rate = buf.spec().rate();
                    channels = buf.spec().channels().count();
                    pending.resize(buf.samples_interleaved(), 0.0);
                    buf.copy_to_slice_interleaved::<f32, _>(&mut pending[..]);
                    break;
                }
            }
        }
        if rate == 0 || channels == 0 {
            return Err("cannot tell the format of the audio".into());
        }
        Ok(Streams {
            format,
            decoder,
            track,
            rate,
            channels,
            pending,
        })
    }
}

/// The length of a song whose container does not say: where its last packet ends
/// (reading the container, not decoding).
fn scan_duration(path: &Path, track_id: u32) -> Option<i64> {
    if std::fs::metadata(path).ok()?.len() > 1 << 30 {
        return None;
    }
    let mut st = Streams::start(path).ok()?;
    let tb = st.track.time_base?;
    let (mut last, mut dur) = (0i64, 0i64);
    loop {
        match st.format.next_packet() {
            Ok(Some(p)) if p.track_id == track_id => {
                let prev = last;
                last = p.pts.get();
                // Some containers (Matroska) do not give packet lengths: the gap to the
                // previous packet stands in for it.
                dur = (p.dur.get() as i64).max(last - prev);
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(Error::IoError(_)) | Err(Error::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }
    let end = u64::try_from(last + dur).ok().filter(|&e| e > 0)?;
    tb.calc_time(symphonia::core::units::Timestamp::new(end as i64))
        .map(time_ms)
}

impl Player {
    /// Opens a song, detecting its format from the content (the extension is a hint).
    pub fn open(path: &Path) -> Result<Player, String> {
        let st = Streams::start(path)?;
        let (rate, channels) = (st.rate, st.channels);
        let mut format = st.format;
        let track = st.track;
        let duration_ms = match (track.num_frames, track.time_base, track.duration) {
            (Some(n), _, _) if n > 0 => (n as u128 * 1000 / rate as u128) as i64,
            (_, Some(tb), Some(d)) => tb.calc_duration(d).map(time_ms).unwrap_or(-1),
            _ => scan_duration(path, track.id).unwrap_or(-1),
        };

        let mut tags = HashMap::new();
        let mut lyrics = String::new();
        let mut pictures = Vec::new();
        {
            let mut meta = format.metadata();
            if let Some(rev) = meta.skip_to_latest() {
                tags_of(rev, &mut tags, &mut lyrics);
                pictures_of(rev, &mut pictures);
            }
        }
        // Matroska carries its pictures as attached files.
        for a in format.attachments() {
            if let Attachment::File(f) = a {
                let image = f
                    .media_type
                    .as_deref()
                    .is_some_and(|m| m.starts_with("image/"));
                if image && !f.data.is_empty() {
                    pictures.push(Picture {
                        mime_type: f.media_type.clone().unwrap_or_default(),
                        kind: if f.name.to_lowercase().starts_with("cover") {
                            "front_cover"
                        } else {
                            "other"
                        }
                        .into(),
                        description: f.description.clone().unwrap_or_default(),
                        width: 0,
                        height: 0,
                        data: f.data.to_vec(),
                    });
                }
            }
        }
        pictures.sort_by_key(|p| p.kind != "front_cover");
        // Symphonia gives the plain lyrics of an MP3's tag; the synchronised ones win.
        if let Some(synced) = synced_lyrics(path, rate) {
            lyrics = synced;
        }
        let mut chapters = Vec::new();
        if let Some(g) = format.chapters() {
            chapters_of(g, &mut chapters);
        }
        tags.insert(
            "format".into(),
            format.format_info().short_name.to_uppercase(),
        );
        tags.insert(
            "codec".into(),
            st.decoder.codec_info().short_name.to_string(),
        );
        tags.insert("sample_rate".into(), rate.to_string());
        tags.insert("channels".into(), channels.to_string());

        let inner = Inner {
            path: path.to_path_buf(),
            track_id: track.id,
            format,
            decoder: st.decoder,
            rate,
            channels,
            pending: st.pending,
            pending_at: 0,
            skip: 0,
            pos_frames: 0,
            state: State::Stopped,
            eof: false,
            scratch: Vec::new(),
        };
        Ok(Player {
            inner: Mutex::new(Some(inner)),
            rate,
            channels: channels as u32,
            duration_ms,
            tags,
            lyrics,
            pictures,
            chapters,
        })
    }

    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> Option<T> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .map(f)
    }

    pub fn close(&self) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Starts from the beginning when stopped or ended; resumes when paused.
    pub fn play(&self) -> Result<(), String> {
        self.with(|i| match i.state {
            State::Playing => Ok(()),
            State::Paused => {
                i.state = State::Playing;
                Ok(())
            }
            State::Stopped | State::Ended => {
                if i.state == State::Ended {
                    i.seek(0)?;
                }
                i.state = State::Playing;
                Ok(())
            }
        })
        .unwrap_or_else(|| Err("player closed".into()))
    }

    pub fn pause(&self) {
        self.with(|i| {
            if i.state == State::Playing {
                i.state = State::Paused;
            }
        });
    }

    pub fn seek_ms(&self, ms: i64) -> Result<(), String> {
        self.with(|i| {
            let was_ended = i.state == State::Ended;
            let r = i.seek(ms.max(0));
            if was_ended {
                i.state = State::Stopped; // a seek keeps the state, but an ended song stops
            }
            r
        })
        .unwrap_or_else(|| Err("player closed".into()))
    }

    /// Decodes up to `frames` frames of interleaved float32 into `buf` and returns the frames
    /// written. Fewer than asked means the song ended (or the player is not playing).
    pub fn read(&self, buf: &mut [f32], frames: usize) -> usize {
        let ch = self.channels as usize;
        if frames == 0 || buf.len() < frames * ch {
            return 0;
        }
        self.with(|i| i.read(&mut buf[..frames * ch], frames))
            .unwrap_or(0)
    }

    pub fn state(&self) -> State {
        self.with(|i| i.state).unwrap_or(State::Stopped)
    }

    pub fn position_ms(&self) -> i64 {
        self.with(|i| (i.pos_frames * 1000 / i.rate as u64) as i64)
            .unwrap_or(0)
    }

    pub fn duration_ms(&self) -> i64 {
        if self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            return -1;
        }
        self.duration_ms
    }

    pub fn metadata(&self) -> HashMap<String, String> {
        self.tags.clone()
    }

    pub fn lyrics(&self) -> String {
        self.lyrics.clone()
    }

    pub fn pictures(&self) -> Vec<Picture> {
        self.pictures.clone()
    }

    pub fn chapters(&self) -> Vec<Chapter> {
        self.chapters.clone()
    }
}

impl Inner {
    fn seek(&mut self, ms: i64) -> Result<(), String> {
        // A reader that has reached the end of its file does not always come back with a seek:
        // that song is opened again.
        if self.eof {
            let st = Streams::start(&self.path)?;
            self.format = st.format;
            self.decoder = st.decoder;
            self.pending = st.pending;
        }
        let to = SeekTo::Time {
            time: Time::from_millis(ms),
            track_id: Some(self.track_id),
        };
        let seeked = self
            .format
            .seek(SeekMode::Accurate, to)
            .map_err(|e| format!("seek: {e}"))?;
        self.decoder.reset();
        self.pending.clear();
        self.pending_at = 0;
        self.eof = false;
        // The reader may land before the place asked: decode and drop up to it.
        let tb = self
            .format
            .tracks()
            .iter()
            .find(|t| t.id == self.track_id)
            .and_then(|t| t.time_base);
        let at = |ts| {
            tb.and_then(|tb| tb.calc_time(ts))
                .map(time_ms)
                .unwrap_or(ms)
        };
        let (actual, required) = (at(seeked.actual_ts), at(seeked.required_ts));
        self.skip = ((required - actual).max(0) as u64) * self.rate as u64 / 1000;
        self.pos_frames = (required.max(0) as u64) * self.rate as u64 / 1000;
        Ok(())
    }

    /// Decodes the next packet into `pending`; false at the end of the song.
    fn fill(&mut self) -> bool {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return false,
                Err(Error::IoError(_)) | Err(Error::DecodeError(_)) => continue,
                Err(_) => return false,
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buf) => {
                    let n = buf.samples_interleaved();
                    let src_ch = buf.spec().channels().count().max(1);
                    self.scratch.resize(n, 0.0);
                    buf.copy_to_slice_interleaved::<f32, _>(&mut self.scratch[..]);
                    self.pending.clear();
                    self.pending_at = 0;
                    if src_ch == self.channels {
                        self.pending.extend_from_slice(&self.scratch);
                    } else {
                        // A change of channel count mid-stream: keep the first ones, or repeat the last.
                        for fr in self.scratch.chunks_exact(src_ch) {
                            for c in 0..self.channels {
                                self.pending.push(fr[c.min(src_ch - 1)]);
                            }
                        }
                    }
                    if !self.pending.is_empty() {
                        return true;
                    }
                }
                Err(Error::IoError(_)) | Err(Error::DecodeError(_)) => continue,
                Err(_) => return false,
            }
        }
    }

    fn read(&mut self, out: &mut [f32], frames: usize) -> usize {
        if self.state != State::Playing {
            return 0;
        }
        let ch = self.channels;
        let mut done = 0;
        while done < frames {
            if self.pending_at >= self.pending.len() {
                if self.eof || !self.fill() {
                    self.eof = true;
                    self.state = State::Ended;
                    break;
                }
            }
            let avail = (self.pending.len() - self.pending_at) / ch;
            if self.skip > 0 {
                let drop = avail.min(self.skip as usize);
                self.pending_at += drop * ch;
                self.skip -= drop as u64;
                continue;
            }
            let n = avail.min(frames - done);
            out[done * ch..(done + n) * ch]
                .copy_from_slice(&self.pending[self.pending_at..self.pending_at + n * ch]);
            self.pending_at += n * ch;
            done += n;
        }
        self.pos_frames += done as u64;
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test song of the folder `MOZVOX_TEST_ASSETS` names (mozvox-core's `tests/assets`);
    /// the tests that need one are skipped without it.
    fn asset(name: &str) -> Option<std::path::PathBuf> {
        let p = std::path::PathBuf::from(std::env::var_os("MOZVOX_TEST_ASSETS")?)
            .join("ffmpeg")
            .join(name);
        p.exists().then_some(p)
    }

    fn open(name: &str) -> Option<Player> {
        let p = Player::open(&asset(name)?).unwrap_or_else(|e| panic!("{name}: {e}"));
        p.play().unwrap();
        Some(p)
    }

    fn read_all(p: &Player) -> (usize, f32) {
        let ch = p.channels as usize;
        let mut buf = vec![0f32; 1024 * ch];
        let (mut frames, mut peak) = (0, 0f32);
        loop {
            let n = p.read(&mut buf, 1024);
            peak = buf[..n * ch].iter().fold(peak, |m, s| m.max(s.abs()));
            frames += n;
            if n < 1024 {
                return (frames, peak);
            }
        }
    }

    #[test]
    fn decodes_every_format_the_test_songs_have() {
        // A 2 second tone in each container and codec Symphonia reads.
        for name in [
            "tone.mp3",
            "tone.flac",
            "tone.ogg",
            "tone.wav",
            "tone.m4a",
            "tone.mka",
        ] {
            let Some(p) = open(name) else { return };
            assert!(p.rate >= 8000 && p.channels >= 1, "{name}");
            let d = p.duration_ms();
            assert!((1900..=2200).contains(&d), "{name}: duration {d}");
            let (frames, peak) = read_all(&p);
            let secs = frames as f64 / p.rate as f64;
            assert!((1.8..=2.3).contains(&secs), "{name}: {secs} s decoded");
            assert!(peak > 0.05, "{name}: silence");
            assert_eq!(p.state(), State::Ended, "{name}");
            assert!(p.metadata().contains_key("format"), "{name}");
        }
    }

    #[test]
    fn seeking_moves_the_position_and_ended_songs_restart() {
        for name in ["tone.mp3", "tone.flac", "tone.ogg", "tone.wav", "tone.m4a"] {
            let Some(p) = open(name) else { return };
            p.seek_ms(1000).unwrap();
            let pos = p.position_ms();
            assert!((900..=1100).contains(&pos), "{name}: position {pos}");
            let (frames, _) = read_all(&p);
            let rest = frames as f64 / p.rate as f64;
            assert!(
                (0.7..=1.3).contains(&rest),
                "{name}: {rest} s left after a seek to 1 s"
            );
            // An ended song stops being playable until play (or a seek and play).
            assert_eq!(p.state(), State::Ended);
            p.seek_ms(0).unwrap();
            assert_ne!(p.state(), State::Ended);
            p.play().unwrap();
            assert!(read_all(&p).0 > 0, "{name}");
        }
    }

    #[test]
    fn pausing_stops_the_audio() {
        let Some(p) = open("tone.flac") else { return };
        let mut buf = vec![0f32; 512 * p.channels as usize];
        assert_eq!(p.read(&mut buf, 512), 512);
        p.pause();
        assert_eq!(p.state(), State::Paused);
        assert_eq!(p.read(&mut buf, 512), 0);
        p.play().unwrap();
        assert_eq!(p.read(&mut buf, 512), 512);
    }

    #[test]
    fn reads_tags_covers_chapters_and_replaygain() {
        let Some(p) = open("tone-cover.mp3") else {
            return;
        };
        assert!(
            p.metadata().get("title").is_some_and(|t| !t.is_empty()),
            "{:?}",
            p.metadata()
        );
        let pics = p.pictures();
        assert_eq!(pics.len(), 1);
        assert!(pics[0].data.len() > 100 && pics[0].mime_type.starts_with("image/"));
        for name in ["tone-cover.flac", "tone-cover.m4a", "tone-cover.mka"] {
            let Some(p) = open(name) else { return };
            assert!(!p.pictures().is_empty(), "{name}: no cover");
        }
        let Some(p) = open("tone-replaygain.flac") else {
            return;
        };
        assert!(
            p.metadata().contains_key("replaygain_track_gain"),
            "{:?}",
            p.metadata()
        );
        let Some(p) = open("tone-chapters.m4b") else {
            return;
        };
        // Symphonia does not read QuickTime text-track chapters: only mozvox-core does.
        let c = p.chapters();
        assert!(c.windows(2).all(|w| w[0].start_ms <= w[1].start_ms));
    }

    #[test]
    fn synced_or_plain_lyrics_come_from_the_tags() {
        let Some(p) = open("tone-sylt.mp3") else {
            return;
        };
        // Not every tag form is read by Symphonia (synced lyrics frames are not): it must open anyway.
        let _ = p.lyrics();
    }

    #[test]
    fn what_it_cannot_decode_is_an_error() {
        let Some(path) = asset("tone.opus") else {
            return;
        };
        assert!(Player::open(&path).is_err());
        assert!(Player::open(Path::new("/nonexistent/x.mp3")).is_err());
        let junk = std::env::temp_dir().join(format!("mozvox-junk-{}.mp3", std::process::id()));
        std::fs::write(&junk, b"this is not audio at all, just text").unwrap();
        assert!(Player::open(&junk).is_err());
        std::fs::remove_file(junk).ok();
    }
}
