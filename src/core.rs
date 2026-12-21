//! Binding to mozvox-core, the decoder shared library, loaded at run time.
//!
//! The library is found in `$MOZVOX_CORE`, next to the executable (or in its
//! `lib` folder), or in `../mozvox-core/dist` from the working directory.

use std::collections::HashSet;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;

use crate::crash;

/// `mozvox_state`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Stopped,
    Playing,
    Paused,
    Ended,
}

type Handle = *mut c_void;

struct Api {
    _lib: libloading::Library,
    version: unsafe extern "C" fn() -> *const c_char,
    get_formats: unsafe extern "C" fn() -> *const c_char,
    get_extensions: unsafe extern "C" fn() -> *const c_char,
    last_error: unsafe extern "C" fn() -> *const c_char,
    open_file: unsafe extern "C" fn(*const c_char) -> Handle,
    close: unsafe extern "C" fn(Handle),
    play: unsafe extern "C" fn(Handle) -> i32,
    pause: unsafe extern "C" fn(Handle) -> i32,
    seek: unsafe extern "C" fn(Handle, i64) -> i32,
    read: unsafe extern "C" fn(Handle, *mut f32, usize) -> usize,
    get_state: unsafe extern "C" fn(Handle) -> i32,
    get_position: unsafe extern "C" fn(Handle) -> i64,
    get_duration: unsafe extern "C" fn(Handle) -> i64,
    get_sample_rate: unsafe extern "C" fn(Handle) -> u32,
    get_channels: unsafe extern "C" fn(Handle) -> u32,
    get_metadata: unsafe extern "C" fn(Handle) -> *const c_char,
    subsong_count: unsafe extern "C" fn(Handle) -> u32,
    set_subsong: unsafe extern "C" fn(Handle, u32) -> i32,
    image_count: unsafe extern "C" fn(Handle) -> u32,
    get_image: unsafe extern "C" fn(Handle, u32, *mut usize) -> *const c_void,
    image_metadata: unsafe extern "C" fn(Handle, u32) -> *const c_char,
    chapter_count: unsafe extern "C" fn(Handle) -> u32,
    get_chapter: unsafe extern "C" fn(Handle, u32) -> *const c_char,
    get_lyrics: unsafe extern "C" fn(Handle) -> *const c_char,
    set_soundfont: unsafe extern "C" fn(*const c_char) -> i32,
    set_psf_bios: unsafe extern "C" fn(*const c_char) -> i32,
    set_opna_rhythm: unsafe extern "C" fn(*const c_char) -> i32,
    read_playlist: unsafe extern "C" fn(*const c_char) -> *const c_char,
    mp3: Option<Mp3Api>,
    path: PathBuf,
}

#[derive(Clone, Copy)]
struct Mp3Api {
    open: unsafe extern "C" fn(
        *const c_char,
        u32,
        u32,
        i32,
        i32,
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
    ) -> Handle,
    write: unsafe extern "C" fn(Handle, *const f32, usize) -> i32,
    close: unsafe extern "C" fn(Handle) -> i32,
    discard: unsafe extern "C" fn(Handle),
}

// The function pointers are plain data, and the library is thread safe.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Result<Api, String>> = OnceLock::new();
/// mozvox_read_playlist keeps its result in per-thread storage; the call and
/// the copy of its string stay on one thread under this lock.
static PLAYLIST_LOCK: Mutex<()> = Mutex::new(());

/// Finds the shared library.
pub fn locate() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("MOZVOX_CORE") {
        if !p.is_empty() {
            return match std::fs::metadata(&p) {
                Ok(_) => Ok(PathBuf::from(p)),
                Err(e) => Err(format!("MOZVOX_CORE: {e}")),
            };
        }
    }
    let prefix = "mozvox-core-";
    let suffix = format!("-{}-{}.{}", os_name(), arch(), EXT);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
            dirs.push(d.join("lib"));
        }
    }
    // An AppImage runs from inside its image: the library sits beside the AppImage file.
    if let Some(d) = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        dirs.push(d);
    }
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut found: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix) && n.ends_with(&suffix))
            })
            .collect();
        found.sort();
        if let Some(p) = found.pop() {
            return Ok(std::fs::canonicalize(&p).unwrap_or(p));
        }
    }
    Err("mozvox-core library not found (set MOZVOX_CORE)".into())
}

#[cfg(windows)]
const EXT: &str = "dll";
#[cfg(target_os = "macos")]
const EXT: &str = "dylib";
#[cfg(not(any(windows, target_os = "macos")))]
const EXT: &str = "so";

fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}

fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        a => a,
    }
}

fn load_api() -> Result<Api, String> {
    let path = locate()?;
    unsafe {
        #[cfg(unix)]
        #[cfg(unix)]
        let lib: libloading::Library = libloading::os::unix::Library::open(
            Some(&path),
            libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_GLOBAL,
        )
        .map(libloading::Library::from)
        .map_err(|e| e.to_string())?;
        #[cfg(not(unix))]
        let lib = libloading::Library::new(&path).map_err(|e| e.to_string())?;
        #[cfg(not(unix))]
        let lib = libloading::Library::new(&path).map_err(|e| e.to_string())?;
        macro_rules! sym {
            ($name:literal) => {
                *lib.get(concat!("mozvox_", $name, "\0").as_bytes())
                    .map_err(|e| format!("mozvox_{}: {e}", $name))?
            };
        }
        let mp3 = match lib.get::<unsafe extern "C" fn()>(b"mozvox_mp3_open\0") {
            Ok(_) => Some(Mp3Api {
                open: *lib.get(b"mozvox_mp3_open\0").map_err(|e| e.to_string())?,
                write: *lib.get(b"mozvox_mp3_write\0").map_err(|e| e.to_string())?,
                close: *lib.get(b"mozvox_mp3_close\0").map_err(|e| e.to_string())?,
                discard: *lib
                    .get(b"mozvox_mp3_discard\0")
                    .map_err(|e| e.to_string())?,
            }),
            Err(_) => None,
        };
        Ok(Api {
            version: sym!("version"),
            get_formats: sym!("get_formats"),
            get_extensions: sym!("get_file_extensions"),
            last_error: sym!("last_error"),
            open_file: sym!("open_file"),
            close: sym!("close"),
            play: sym!("play"),
            pause: sym!("pause"),
            seek: sym!("seek"),
            read: sym!("read"),
            get_state: sym!("get_state"),
            get_position: sym!("get_position_ms"),
            get_duration: sym!("get_duration_ms"),
            get_sample_rate: sym!("get_sample_rate"),
            get_channels: sym!("get_channels"),
            get_metadata: sym!("get_metadata"),
            subsong_count: sym!("get_subsong_count"),
            set_subsong: sym!("set_subsong"),
            image_count: sym!("get_image_count"),
            get_image: sym!("get_image"),
            image_metadata: sym!("get_image_metadata"),
            chapter_count: sym!("get_chapter_count"),
            get_chapter: sym!("get_chapter"),
            get_lyrics: sym!("get_lyrics"),
            set_soundfont: sym!("set_soundfont"),
            set_psf_bios: sym!("set_psf_bios"),
            set_opna_rhythm: sym!("set_opna_rhythm_rom"),
            read_playlist: sym!("read_playlist"),
            mp3,
            path,
            _lib: lib,
        })
    }
}

fn api() -> Result<&'static Api, String> {
    API.get_or_init(load_api).as_ref().map_err(|e| e.clone())
}

/// Opens the library once; later calls return the first result.
pub fn load() -> Result<(), String> {
    api().map(|_| ())
}

/// The loaded library's file.
pub fn path() -> Option<PathBuf> {
    api().ok().map(|a| a.path.clone())
}

pub fn version() -> String {
    api()
        .map(|a| unsafe { cstr((a.version)()) })
        .unwrap_or_default()
}

/// Reads a C string; "" for null.
unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

#[cfg(unix)]
fn cpath(p: &Path) -> CString {
    use std::os::unix::ffi::OsStrExt;
    CString::new(p.as_os_str().as_bytes()).unwrap_or_default()
}

#[cfg(not(unix))]
fn cpath(p: &Path) -> CString {
    c(&p.to_string_lossy())
}

fn last_err(a: &Api) -> String {
    let m = unsafe { cstr((a.last_error)()) };
    if m.is_empty() {
        "mozvox-core: unknown error".into()
    } else {
        m
    }
}

fn status(a: &Api, code: i32) -> Result<(), String> {
    if code == 0 { Ok(()) } else { Err(last_err(a)) }
}

/// A supported file format.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Format {
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
}

pub fn formats() -> Vec<Format> {
    let Ok(a) = api() else { return vec![] };
    serde_json::from_str(&unsafe { cstr((a.get_formats)()) }).unwrap_or_default()
}

/// Supported file extensions: lower case, no dot.
pub fn extensions() -> HashSet<String> {
    let Ok(a) = api() else { return HashSet::new() };
    let l: Vec<String> =
        serde_json::from_str(&unsafe { cstr((a.get_extensions)()) }).unwrap_or_default();
    l.into_iter().map(|e| e.to_lowercase()).collect()
}

/// Sets the SoundFont MIDI files play with ("" forgets it).
pub fn set_soundfont(path: &str) -> Result<(), String> {
    let a = api()?;
    let p = c(path);
    status(a, unsafe { (a.set_soundfont)(p.as_ptr()) })
}

/// Sets the PlayStation BIOS ("" forgets it).
pub fn set_psf_bios(path: &str) -> Result<(), String> {
    let a = api()?;
    let p = c(path);
    status(a, unsafe { (a.set_psf_bios)(p.as_ptr()) })
}

/// Sets the YM2608 drum ROM for PC-98 songs ("" forgets it).
pub fn set_rhythm_rom(path: &str) -> Result<(), String> {
    let a = api()?;
    let p = c(path);
    status(a, unsafe { (a.set_opna_rhythm)(p.as_ptr()) })
}

/// One track of a playlist or cue sheet.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct PlaylistEntry {
    #[serde(default)]
    pub index: i64,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub track: i64,
    #[serde(default)]
    pub start_ms: i64,
    #[serde(default)]
    pub end_ms: Option<i64>,
}

/// Reads M3U, PLS, XSPF, WPL, ASX, SMIL or CUE files.
pub fn read_playlist(path: &Path) -> Result<Vec<PlaylistEntry>, String> {
    let a = api()?;
    let _g = PLAYLIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let p = cpath(path);
    let text = unsafe { cstr((a.read_playlist)(p.as_ptr())) };
    if text.is_empty() {
        return Err(last_err(a));
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// An embedded picture.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Picture {
    #[serde(default)]
    pub mime_type: String,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(skip)]
    pub data: Vec<u8>,
}

/// A chapter mark.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Chapter {
    #[serde(default)]
    pub index: i64,
    #[serde(default)]
    pub start_ms: i64,
    #[serde(default)]
    pub end_ms: i64,
    #[serde(default)]
    pub title: String,
}

/// An open song. The library's functions are thread safe, so the player may
/// be shared between a decoding thread and the interface.
pub struct Player {
    h: Mutex<Handle>,
    pub rate: u32,
    pub channels: u32,
}

unsafe impl Send for Player {}
unsafe impl Sync for Player {}

impl Player {
    /// Opens a song, detecting its format from the content.
    pub fn open(path: &Path) -> Result<Player, String> {
        let a = api()?;
        let p = path.to_string_lossy().into_owned();
        if crash::is_bad(&p) {
            return Err("skipped: this file crashed the decoder library before".into());
        }
        let done = crash::mark(&p);
        let cp = cpath(path);
        let h = unsafe { (a.open_file)(cp.as_ptr()) };
        let err = if h.is_null() { Some(last_err(a)) } else { None };
        drop(done);
        if let Some(e) = err {
            return Err(e);
        }
        let (rate, channels) = unsafe { ((a.get_sample_rate)(h), (a.get_channels)(h)) };
        Ok(Player {
            h: Mutex::new(h),
            rate,
            channels,
        })
    }

    fn with<T>(&self, f: impl FnOnce(&Api, Handle) -> T) -> Option<T> {
        let a = api().ok()?;
        let g = self.h.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_null() { None } else { Some(f(a, *g)) }
    }

    /// Frees the player; further calls are no-ops.
    pub fn close(&self) {
        if let Ok(a) = api() {
            let mut g = self.h.lock().unwrap_or_else(|e| e.into_inner());
            if !g.is_null() {
                unsafe { (a.close)(*g) };
                *g = std::ptr::null_mut();
            }
        }
    }

    pub fn play(&self) -> Result<(), String> {
        self.with(|a, h| status(a, unsafe { (a.play)(h) }))
            .unwrap_or_else(|| Err("player closed".into()))
    }

    pub fn pause(&self) {
        self.with(|a, h| unsafe { (a.pause)(h) });
    }

    pub fn seek_ms(&self, ms: i64) -> Result<(), String> {
        self.with(|a, h| status(a, unsafe { (a.seek)(h, ms) }))
            .unwrap_or_else(|| Err("player closed".into()))
    }

    /// Decodes up to `frames` frames of interleaved float32 into `buf` and
    /// returns the frames written. Fewer than asked means the song ended (or
    /// the player is not playing).
    pub fn read(&self, buf: &mut [f32], frames: usize) -> usize {
        let ch = self.channels as usize;
        if frames == 0 || buf.len() < frames * ch {
            return 0;
        }
        self.with(|a, h| unsafe { (a.read)(h, buf.as_mut_ptr(), frames) })
            .unwrap_or(0)
    }

    pub fn state(&self) -> State {
        match self.with(|a, h| unsafe { (a.get_state)(h) }) {
            Some(1) => State::Playing,
            Some(2) => State::Paused,
            Some(3) => State::Ended,
            _ => State::Stopped,
        }
    }

    pub fn position_ms(&self) -> i64 {
        self.with(|a, h| unsafe { (a.get_position)(h) })
            .unwrap_or(0)
    }

    /// The length, -1 when unknown.
    pub fn duration_ms(&self) -> i64 {
        self.with(|a, h| unsafe { (a.get_duration)(h) })
            .unwrap_or(-1)
    }

    /// The tags and technical properties of the current subsong.
    pub fn metadata(&self) -> std::collections::HashMap<String, String> {
        self.with(|a, h| {
            serde_json::from_str(&unsafe { cstr((a.get_metadata)(h)) }).unwrap_or_default()
        })
        .unwrap_or_default()
    }

    pub fn subsong_count(&self) -> u32 {
        self.with(|a, h| unsafe { (a.subsong_count)(h) })
            .unwrap_or(0)
    }

    /// Switches subsong; the player stops and rewinds.
    pub fn set_subsong(&self, i: u32) -> Result<(), String> {
        self.with(|a, h| status(a, unsafe { (a.set_subsong)(h, i) }))
            .unwrap_or_else(|| Err("player closed".into()))
    }

    /// The file's lyrics (LRC form when timed), or "".
    pub fn lyrics(&self) -> String {
        self.with(|a, h| unsafe { cstr((a.get_lyrics)(h)) })
            .unwrap_or_default()
    }

    /// The embedded pictures, with their bytes copied.
    pub fn pictures(&self) -> Vec<Picture> {
        self.with(|a, h| {
            let n = unsafe { (a.image_count)(h) };
            let mut out = Vec::new();
            for i in 0..n {
                let mut pic: Picture =
                    serde_json::from_str(&unsafe { cstr((a.image_metadata)(h, i)) })
                        .unwrap_or_default();
                let mut size = 0usize;
                let p = unsafe { (a.get_image)(h, i, &mut size) };
                if p.is_null() || size == 0 {
                    continue;
                }
                pic.data = unsafe { std::slice::from_raw_parts(p as *const u8, size) }.to_vec();
                out.push(pic);
            }
            out
        })
        .unwrap_or_default()
    }

    pub fn chapters(&self) -> Vec<Chapter> {
        self.with(|a, h| {
            let n = unsafe { (a.chapter_count)(h) };
            (0..n)
                .map(|i| {
                    serde_json::from_str(&unsafe { cstr((a.get_chapter)(h, i)) })
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.close();
    }
}

/// Whether the loaded library can encode MP3.
pub fn has_mp3() -> bool {
    api().map(|a| a.mp3.is_some()).unwrap_or(false)
}

/// How to encode.
#[derive(Clone, Default)]
pub struct Mp3Options {
    pub sample_rate: u32,
    pub channels: u32,
    /// kbit/s for constant bitrate; 0 selects variable bitrate with `vbr_quality`.
    pub bitrate: i32,
    /// 0 (best, about 245 kbit/s) to 9 (smallest).
    pub vbr_quality: i32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: String,
    pub comment: String,
}

/// An MP3 file being written by the library.
pub struct Mp3Encoder {
    h: Handle,
    channels: usize,
    api: Mp3Api,
    last_error: unsafe extern "C" fn() -> *const c_char,
}

unsafe impl Send for Mp3Encoder {}

impl Mp3Encoder {
    /// Creates `path` and starts encoding into it.
    pub fn new(path: &Path, mut o: Mp3Options) -> Result<Mp3Encoder, String> {
        let a = api()?;
        let m = a.mp3.ok_or("this mozvox-core library has no MP3 encoder")?;
        if o.channels == 0 {
            o.channels = 2;
        }
        let (p, t, ar, al, y, co) = (
            cpath(path),
            c(&o.title),
            c(&o.artist),
            c(&o.album),
            c(&o.year),
            c(&o.comment),
        );
        let h = unsafe {
            (m.open)(
                p.as_ptr(),
                o.sample_rate,
                o.channels,
                o.bitrate,
                o.vbr_quality,
                t.as_ptr(),
                ar.as_ptr(),
                al.as_ptr(),
                y.as_ptr(),
                co.as_ptr(),
            )
        };
        if h.is_null() {
            return Err(last_err(a));
        }
        Ok(Mp3Encoder {
            h,
            channels: o.channels as usize,
            api: m,
            last_error: a.last_error,
        })
    }

    /// Encodes interleaved float32 samples. After an error the file is gone
    /// and the encoder can only be closed.
    pub fn write(&mut self, pcm: &[f32]) -> Result<(), String> {
        if self.h.is_null() {
            return Err("the MP3 encoder is closed".into());
        }
        let frames = pcm.len() / self.channels;
        if frames == 0 {
            return Ok(());
        }
        let code = unsafe { (self.api.write)(self.h, pcm.as_ptr(), frames) };
        if code == 0 { Ok(()) } else { Err(self.err()) }
    }

    fn err(&self) -> String {
        let m = unsafe { cstr((self.last_error)()) };
        if m.is_empty() {
            "mozvox-core: unknown error".into()
        } else {
            m
        }
    }

    /// Finishes the file. The encoder is gone whatever the result.
    pub fn finish(mut self) -> Result<(), String> {
        let h = std::mem::replace(&mut self.h, std::ptr::null_mut());
        if h.is_null() {
            return Ok(());
        }
        let code = unsafe { (self.api.close)(h) };
        if code == 0 { Ok(()) } else { Err(self.err()) }
    }
}

impl Drop for Mp3Encoder {
    /// An encoder dropped without `finish` frees itself and removes the
    /// unfinished file.
    fn drop(&mut self) {
        if !self.h.is_null() {
            unsafe { (self.api.discard)(self.h) };
            self.h = std::ptr::null_mut();
        }
    }
}

/// Keeps glibc from giving every thread its own malloc arena: the decoders
/// open and close files on a few threads at once, and each arena keeps what
/// it freed. Big blocks (the pixels of a cover being decoded) get their own
/// mapping, which goes back to the system as soon as it is freed, instead of
/// leaving holes in the heap. Call it first, before the threads allocate.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn limit_memory() {
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 512 * 1024);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn limit_memory() {}

/// Returns the memory C has freed to the system.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn trim() {
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn trim() {}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test song of the folder `MOZVOX_TEST_ASSETS` names; the tests that need one (and the
    /// library, see `MOZVOX_CORE`) are skipped without it.
    fn asset(rel: &str) -> Option<PathBuf> {
        load().ok()?;
        let p = PathBuf::from(std::env::var_os("MOZVOX_TEST_ASSETS")?).join(rel);
        p.exists().then_some(p)
    }

    #[test]
    fn the_library_loads_and_knows_formats() {
        if load().is_err() {
            return;
        }
        assert!(!version().is_empty());
        let exts = extensions();
        assert!(
            exts.contains("mp3") && exts.contains("xm") && exts.contains("mod"),
            "{} extensions",
            exts.len()
        );
        assert!(formats().len() > 10);
    }

    #[test]
    fn decodes_a_song() {
        let Some(p) = asset("ffmpeg/tone.mp3") else {
            return;
        };
        let player = Player::open(&p).unwrap();
        assert!(player.rate >= 8000 && player.channels >= 1);
        assert!(player.duration_ms() > 0);
        player.play().unwrap();
        let ch = player.channels as usize;
        let mut buf = vec![0f32; 4096 * ch];
        let got = player.read(&mut buf, 4096);
        assert_eq!(got, 4096);
        assert!(buf.iter().any(|s| s.abs() > 0.01), "silence");
        player.seek_ms(500).unwrap();
        assert!(player.position_ms() >= 400);
        assert_eq!(player.state(), State::Playing);
        assert!(player.metadata().contains_key("format") || !player.metadata().is_empty());
    }

    #[test]
    fn a_missing_file_is_an_error_not_a_crash() {
        if load().is_err() {
            return;
        }
        assert!(Player::open(Path::new("/nonexistent/song.xm")).is_err());
    }

    #[test]
    fn reads_the_cover_of_a_tagged_song() {
        let Some(p) = asset("ffmpeg/tone-cover.mp3") else {
            return;
        };
        let player = Player::open(&p).unwrap();
        let pics = player.pictures();
        assert_eq!(pics.len(), 1);
        assert!(pics[0].data.len() > 100 && pics[0].mime_type.starts_with("image/"));
    }

    #[test]
    fn encodes_mp3() {
        let Some(src) = asset("ffmpeg/tone.mp3") else {
            return;
        };
        if !has_mp3() {
            return;
        }
        let out = std::env::temp_dir().join(format!("mozvox-enc-{}.mp3", std::process::id()));
        let player = Player::open(&src).unwrap();
        player.play().unwrap();
        let mut enc = Mp3Encoder::new(
            &out,
            Mp3Options {
                sample_rate: player.rate,
                channels: 2,
                bitrate: 0,
                vbr_quality: 5,
                title: "T".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let ch = player.channels as usize;
        let mut raw = vec![0f32; 2048 * ch];
        let mut st = vec![0f32; 2048 * 2];
        for _ in 0..10 {
            let got = player.read(&mut raw, 2048);
            for i in 0..got {
                st[2 * i] = raw[i * ch];
                st[2 * i + 1] = raw[i * ch + (ch - 1).min(1)];
            }
            enc.write(&st[..got * 2]).unwrap();
        }
        enc.finish().unwrap();
        let size = std::fs::metadata(&out).unwrap().len();
        assert!(size > 1000, "{size}");
        // The result decodes again.
        assert!(Player::open(&out).unwrap().duration_ms() > 0);
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn an_unfinished_encoder_removes_its_file() {
        if !has_mp3() {
            return;
        }
        let out = std::env::temp_dir().join(format!("mozvox-enc2-{}.mp3", std::process::id()));
        let enc = Mp3Encoder::new(
            &out,
            Mp3Options {
                sample_rate: 44100,
                channels: 2,
                bitrate: 128,
                ..Default::default()
            },
        )
        .unwrap();
        drop(enc);
        assert!(!out.exists());
    }

    #[test]
    fn reads_playlists() {
        let Some(p) = asset("playlist") else { return };
        let Ok(rd) = std::fs::read_dir(&p) else {
            return;
        };
        let mut n = 0;
        for e in rd.flatten() {
            let path = e.path();
            if path
                .extension()
                .is_some_and(|x| x == "m3u" || x == "m3u8" || x == "pls")
            {
                if let Ok(entries) = read_playlist(&path) {
                    n += entries.len();
                }
            }
        }
        assert!(n > 0);
    }
}
