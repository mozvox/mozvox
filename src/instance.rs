//! Keeps two mozvox from running on the same files: the library, history,
//! playlists and settings are read and written whole, and two writers would
//! lose each other's changes. A second launch hands its files to the first
//! (through a socket in the data folder), which plays or queues them.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static KEEP: Mutex<Option<File>> = Mutex::new(None);

/// Takes the lock held by the running mozvox of the data folder `dir`.
/// Returns false when another process holds it. The lock is the operating
/// system's: it goes with the process, so a crash never leaves it behind.
pub fn lock(dir: &Path) -> std::io::Result<bool> {
    std::fs::create_dir_all(dir)?;
    let mut o = OpenOptions::new();
    o.create(true).truncate(false).read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0); // nobody else may open it while this process has it
    }
    let f = match o.open(dir.join("mozvox.lock")) {
        Ok(f) => f,
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(32) => return Ok(false), // sharing violation
        Err(e) => return Err(e),
    };
    #[cfg(unix)]
    {
        let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if r != 0 {
            let e = std::io::Error::last_os_error();
            return if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
                Ok(false)
            } else {
                Err(e)
            };
        }
    }
    *KEEP.lock().unwrap_or_else(|e| e.into_inner()) = Some(f); // open until the process ends
    Ok(true)
}

fn socket_path(dir: &Path) -> PathBuf {
    dir.join("mozvox.sock")
}

/// What a second launch asks the first to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub files: Vec<String>,
    pub enqueue: bool,
}

/// Reads the requests of one connection.
fn read_request(conn: impl std::io::Read) -> Request {
    let mut files = Vec::new();
    let mut enqueue = false;
    for line in BufReader::new(conn).lines().map_while(Result::ok) {
        match line.as_str() {
            "--enqueue" => enqueue = true,
            "" => {}
            l => files.push(l.to_string()),
        }
    }
    Request { files, enqueue }
}

fn write_request(mut s: impl Write, req: &Request) -> bool {
    let mut out = String::new();
    if req.enqueue {
        out.push_str("--enqueue\n");
    }
    for f in &req.files {
        out.push_str(&f.replace('\n', " "));
        out.push('\n');
    }
    s.write_all(out.as_bytes()).is_ok()
}

/// Listens for the files later launches hand over; `handle` runs for each request.
#[cfg(unix)]
pub fn serve(dir: &Path, handle: impl Fn(Request) + Send + 'static) {
    let path = socket_path(dir);
    let _ = std::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else {
        return;
    };
    crate::crash::spawn("instance socket", move || {
        for conn in listener.incoming().flatten() {
            handle(read_request(conn));
        }
    });
}

/// Hands files to the running instance; false when none answers.
#[cfg(unix)]
pub fn send(dir: &Path, req: &Request) -> bool {
    UnixStream::connect(socket_path(dir)).is_ok_and(|s| write_request(s, req))
}

/// Windows has no Unix sockets in the standard library: the first instance listens on a local
/// port, which it writes to the file the socket would be.
#[cfg(windows)]
pub fn serve(dir: &Path, handle: impl Fn(Request) + Send + 'static) {
    let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", 0)) else {
        return;
    };
    let Ok(addr) = listener.local_addr() else {
        return;
    };
    if std::fs::write(socket_path(dir), addr.port().to_string()).is_err() {
        return;
    }
    crate::crash::spawn("instance socket", move || {
        for conn in listener.incoming().flatten() {
            handle(read_request(conn));
        }
    });
}

#[cfg(windows)]
pub fn send(dir: &Path, req: &Request) -> bool {
    let Some(port) = std::fs::read_to_string(socket_path(dir))
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
    else {
        return false;
    };
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok_and(|s| write_request(s, req))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_lock_is_refused_and_requests_arrive() {
        let dir = std::env::temp_dir().join(format!("mozvox-inst-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        assert!(lock(&dir).unwrap());
        // The lock is per open file: another open of the file in this process is refused too.
        assert!(!lock(&dir).unwrap());

        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        serve(&dir, move |r| {
            let _ = tx.lock().unwrap().send(r);
        });
        let req = Request {
            files: vec!["/a/b.xm".into(), "/c d.it".into()],
            enqueue: true,
        };
        assert!(send(&dir, &req));
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
            req
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sending_without_a_listener_fails() {
        assert!(!send(
            Path::new("/nonexistent-mozvox-dir"),
            &Request {
                files: vec![],
                enqueue: false
            }
        ));
    }
}
