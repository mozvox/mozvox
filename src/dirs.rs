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
