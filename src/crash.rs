//! A log of what brings the app down, and a record of the files that crash
//! the decoder library.
//!
//! A fault inside the library kills the whole process, and no handler can
//! stop it. So files being opened are recorded in `inflight.json` for as long
//! as the library works on them; if the process dies, the next start finds
//! them there, finds out which really crash the library (in a child process),
//! and puts those in `bad.json`: they are never opened again.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

struct State {
    dir: Option<PathBuf>,
    log: Option<File>,
    inflight: HashMap<String, usize>,
    bad: HashSet<String>,
    suspects: Vec<String>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        dir: None,
        log: None,
        inflight: HashMap::new(),
        bad: HashSet::new(),
        suspects: Vec::new(),
    })
});

fn st() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Opens `<dir>/crash.log`, installs the panic hook and reads the records of
/// files that crashed the library.
pub fn init(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let mut s = st();
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("crash.log"))
    {
        let _ = writeln!(f, "\n=== mozvox started {} ===", crate::util::rfc3339_now());
        s.log = Some(f);
    }
    if let Ok(data) = std::fs::read_to_string(dir.join("bad.json")) {
        let list: Vec<String> = serde_json::from_str(&data).unwrap_or_default();
        s.bad.extend(list);
    }
    if let Ok(data) = std::fs::read_to_string(dir.join("inflight.json")) {
        let left: Vec<String> = serde_json::from_str(&data).unwrap_or_default();
        for p in left {
            if !s.bad.contains(&p) {
                s.suspects.push(p);
            }
        }
    }
    s.dir = Some(dir);
    write_inflight(&s);
    drop(s);
    std::panic::set_hook(Box::new(|info| {
        logf(format_args!(
            "panic: {info}\n{}",
            std::backtrace::Backtrace::force_capture()
        ));
    }));
}

/// Writes a line to the log (and stderr).
pub fn logf(args: std::fmt::Arguments) {
    eprintln!("mozvox: {args}");
    let mut s = st();
    if let Some(f) = s.log.as_mut() {
        let _ = writeln!(f, "{} {args}", crate::util::clock_now());
    }
}

#[macro_export]
macro_rules! logf {
    ($($t:tt)*) => { $crate::crash::logf(format_args!($($t)*)) };
}

/// Finds out which of the files that were being opened when the last run died
/// really crash the library: `crashes(path)` opens one in a process of its
/// own. Those that do go on the list and are not opened again.
pub fn verify(crashes: impl Fn(&str) -> bool) {
    let list = std::mem::take(&mut st().suspects);
    for p in list {
        if crashes(&p) {
            {
                let mut s = st();
                s.bad.insert(p.clone());
                save_bad(&s);
            }
            logf(format_args!(
                "opening {p} crashes the decoder library: it will not be opened again (see bad.json)"
            ));
        }
    }
}

fn save_bad(s: &State) {
    if let Some(d) = &s.dir {
        let mut list: Vec<&String> = s.bad.iter().collect();
        list.sort();
        if let Ok(data) = serde_json::to_string_pretty(&list) {
            let _ = std::fs::write(d.join("bad.json"), data);
        }
    }
}

fn write_inflight(s: &State) {
    if let Some(d) = &s.dir {
        let list: Vec<&String> = s.inflight.keys().collect();
        if let Ok(data) = serde_json::to_string(&list) {
            let _ = std::fs::write(d.join("inflight.json"), data);
        }
    }
}

/// Whether the file crashed the decoder library before.
pub fn is_bad(path: &str) -> bool {
    st().bad.contains(path)
}

/// Dropping this says the library is done with the file.
pub struct Mark(String);

/// Records that the library starts work on `path`.
pub fn mark(path: &str) -> Mark {
    let mut s = st();
    *s.inflight.entry(path.to_string()).or_insert(0) += 1;
    write_inflight(&s);
    Mark(path.to_string())
}

impl Drop for Mark {
    fn drop(&mut self) {
        let mut s = st();
        if let Some(n) = s.inflight.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                s.inflight.remove(&self.0);
            }
        }
        write_inflight(&s);
    }
}

/// Runs `f` on a thread that survives its own panics (they are logged).
pub fn spawn(what: &'static str, f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name(what.into())
        .spawn(move || guard(what, f));
}

/// Runs `f`, logging a panic instead of letting it unwind further.
pub fn guard<T>(what: &str, f: impl FnOnce() -> T) -> Option<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(v) => Some(v),
        Err(_) => {
            logf(format_args!("panic in {what}"));
            None
        }
    }
}
