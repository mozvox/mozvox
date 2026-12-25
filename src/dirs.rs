//! Where the app keeps its files: XDG folders on Linux, AppData on Windows.

use std::path::PathBuf;

pub fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// An absolute folder from an environment variable.
fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// `~/.config/mozvox` (`%APPDATA%\mozvox`): the settings and the themes.
pub fn config_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        env_dir("APPDATA").or_else(|| Some(home()?.join("AppData").join("Roaming")))?
    } else {
        env_dir("XDG_CONFIG_HOME").or_else(|| Some(home()?.join(".config")))?
    };
    Some(base.join("mozvox"))
}

/// `~/.local/share/mozvox` (`%LOCALAPPDATA%\mozvox`): the library, favorites, playlists and
/// history.
pub fn data_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        env_dir("LOCALAPPDATA").or_else(|| Some(home()?.join("AppData").join("Local")))?
    } else {
        env_dir("XDG_DATA_HOME").or_else(|| Some(home()?.join(".local").join("share")))?
    };
    Some(base.join("mozvox"))
}

/// The XDG data home itself (for desktop entries and icons).
pub fn data_home() -> Option<PathBuf> {
    data_dir().and_then(|d| d.parent().map(|p| p.to_path_buf()))
}

/// Deletes what the app keeps (library, playlists, favorites, history, queue,
/// settings), except the lock and socket of the running instance, the logs and
/// the user's themes.
pub fn wipe() -> std::io::Result<()> {
    let keep = |dir: &std::path::Path, n: &str| {
        let in_data = Some(dir) == data_dir().as_deref();
        n == "logs"
            || n == "themes"
            || (in_data && matches!(n, "mozvox.lock" | "mozvox.sock" | "crash.log"))
    };
    let mut first = None;
    for dir in [data_dir(), config_dir()].into_iter().flatten() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            if keep(&dir, &e.file_name().to_string_lossy()) {
                continue;
            }
            let p = e.path();
            let r = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            if let Err(err) = r {
                first.get_or_insert(err);
            }
        }
    }
    first.map_or(Ok(()), Err)
}
