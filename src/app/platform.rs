//! The desktop around the window: file dialogs, the clipboard, notifications
//! and the media controls (MPRIS: media keys, playerctl, now-playing widgets).
//!
//! The dialogs and the clipboard use the tools a desktop has (zenity or
//! kdialog; xclip, xsel or wl-copy), so that nothing heavy is linked in.

#[cfg(not(windows))]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[cfg(unix)]
use crate::desktop;
use crate::{crash, dirs};

#[cfg(not(windows))]
fn which(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// A filter of a file dialog: a name and extensions (without dots).
pub struct Filter<'a> {
    pub name: &'a str,
    pub exts: &'a [&'a str],
}

fn run_dialog(mut cmd: Command) -> Vec<String> {
    let Ok(out) = cmd.stderr(Stdio::null()).output() else {
        return vec![];
    };
    if !out.status.success() {
        return vec![];
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

#[cfg(not(windows))]
/// Asks for a folder with the system's file dialog (empty when cancelled or no dialog tool exists).
pub fn pick_folder(title: &str, start: Option<&Path>) -> Option<String> {
    let start = start
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let r = if which("zenity") {
        let mut c = Command::new("zenity");
        c.args(["--file-selection", "--directory", "--title", title]);
        if !start.is_empty() {
            c.arg(format!("--filename={start}/"));
        }
        run_dialog(c)
    } else if which("kdialog") {
        let mut c = Command::new("kdialog");
        c.args([
            "--getexistingdirectory",
            if start.is_empty() { "." } else { &start },
            "--title",
            title,
        ]);
        run_dialog(c)
    } else {
        vec![]
    };
    r.into_iter().next()
}

#[cfg(not(windows))]
/// Asks for a file.
pub fn pick_file(title: &str, filter: Option<&Filter>) -> Option<String> {
    let r = if which("zenity") {
        let mut c = Command::new("zenity");
        c.args(["--file-selection", "--title", title]);
        if let Some(f) = filter {
            let pats: Vec<String> = f
                .exts
                .iter()
                .filter(|e| **e != "*")
                .flat_map(|e| [format!("*.{e}"), format!("*.{}", e.to_uppercase())])
                .collect();
            if !pats.is_empty() {
                c.arg(format!("--file-filter={} | {}", f.name, pats.join(" ")));
                c.arg("--file-filter=All files | *");
            }
        }
        run_dialog(c)
    } else if which("kdialog") {
        let mut c = Command::new("kdialog");
        c.args(["--getopenfilename", ".", "--title", title]);
        run_dialog(c)
    } else {
        vec![]
    };
    r.into_iter().next()
}

#[cfg(not(windows))]
/// Asks where to save a file.
pub fn save_file(title: &str, default: &Path, filters: &[Filter]) -> Option<String> {
    let d = default.to_string_lossy().into_owned();
    let r = if which("zenity") {
        let mut c = Command::new("zenity");
        c.args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            "--title",
            title,
            &format!("--filename={d}"),
        ]);
        for f in filters {
            let pats: Vec<String> = f.exts.iter().map(|e| format!("*.{e}")).collect();
            c.arg(format!("--file-filter={} | {}", f.name, pats.join(" ")));
        }
        run_dialog(c)
    } else if which("kdialog") {
        let mut c = Command::new("kdialog");
        c.args(["--getsavefilename", &d, "--title", title]);
        run_dialog(c)
    } else {
        vec![]
    };
    r.into_iter().next()
}

#[cfg(not(windows))]
/// Whether any dialog tool is installed.
pub fn has_dialogs() -> bool {
    which("zenity") || which("kdialog")
}

#[cfg(not(windows))]
/// Puts text on the clipboard.
pub fn copy_text(text: &str) -> bool {
    pipe_to(
        &[
            ("wl-copy", &[][..]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["-ib"]),
        ],
        text.as_bytes(),
    )
}

#[cfg(not(windows))]
/// Puts a PNG picture on the clipboard.
pub fn copy_png(data: &[u8]) -> bool {
    pipe_to(
        &[
            ("wl-copy", &["--type", "image/png"][..]),
            ("xclip", &["-selection", "clipboard", "-t", "image/png"]),
        ],
        data,
    )
}

#[cfg(not(windows))]
fn pipe_to(tools: &[(&str, &[&str])], data: &[u8]) -> bool {
    for (name, args) in tools {
        if !which(name) {
            continue;
        }
        let Ok(mut child) = Command::new(name)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut si) = child.stdin.take() {
            let _ = si.write_all(data);
        }
        // xclip stays alive to serve the selection; do not wait for it.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return true;
    }
    false
}

#[cfg(not(windows))]
/// Files on the clipboard (a copied selection in a file manager).
pub fn clipboard_files() -> Vec<String> {
    let tools: &[(&str, &[&str])] = &[
        ("wl-paste", &["--type", "text/uri-list"]),
        (
            "xclip",
            &["-selection", "clipboard", "-o", "-t", "text/uri-list"],
        ),
        (
            "xclip",
            &[
                "-selection",
                "clipboard",
                "-o",
                "-t",
                "x-special/gnome-copied-files",
            ],
        ),
    ];
    for (name, args) in tools {
        if !which(name) {
            continue;
        }
        let Ok(out) = Command::new(name)
            .args(*args)
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let files: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.trim().strip_prefix("file://").map(percent_decode))
            .collect();
        if !files.is_empty() {
            return files;
        }
    }
    vec![]
}

#[cfg(not(windows))]
/// Puts files on the clipboard, as a file manager's copy does.
pub fn copy_files(paths: &[String]) -> bool {
    let mut list = String::new();
    for p in paths {
        list.push_str("file://");
        for b in p.bytes() {
            if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
                list.push(b as char);
            } else {
                list.push_str(&format!("%{b:02X}"));
            }
        }
        list.push_str("\r\n");
    }
    pipe_to(
        &[
            ("wl-copy", &["--type", "text/uri-list"][..]),
            ("xclip", &["-selection", "clipboard", "-t", "text/uri-list"]),
        ],
        list.as_bytes(),
    )
}

#[cfg(not(windows))]
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 {
            if let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where the current cover is written for the desktop's widgets.
pub fn cover_file() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("mozvox-cover-{}", std::process::id()))
}

/// Tells the desktop what started playing.
pub fn notify(title: &str, body: &str, icon: Option<&Path>) {
    let (title, body) = (title.to_string(), body.to_string());
    let icon = icon.map(|p| p.to_string_lossy().into_owned());
    crash::spawn("notification", move || {
        let mut n = notify_rust::Notification::new();
        n.summary(&title).body(&body).appname("mozvox");
        #[cfg(unix)]
        {
            n.hint(notify_rust::Hint::SuppressSound(true))
                .hint(notify_rust::Hint::Urgency(notify_rust::Urgency::Low));
            n.icon(icon.as_deref().unwrap_or(desktop::ID));
        }
        #[cfg(windows)]
        {
            // A toast needs the id of a Start menu shortcut (the installer makes one); without
            // it Windows shows it as coming from PowerShell.
            if windows_shortcut().is_some_and(|p| p.is_file()) {
                n.app_id("mozvox");
            }
            if let Some(i) = &icon {
                n.icon(i);
            }
        }
        n.timeout(notify_rust::Timeout::Milliseconds(4000));
        let _ = n.show();
    });
}

/// What the system asks of the player.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaCmd {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    SeekTo(Duration),
    SeekBy(i64),
    Raise,
    Quit,
}

/// The Start menu shortcut the installer makes.
#[cfg(windows)]
fn windows_shortcut() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("APPDATA")?)
            .join(r"Microsoft\Windows\Start Menu\Programs\mozvox.lnk"),
    )
}

/// The media keys and the desktop's now-playing widgets (MPRIS on Linux, the system media
/// controls on Windows).
pub struct Media {
    controls: souvlaki::MediaControls,
}

impl Media {
    /// `hwnd` is the native window, which Windows wants (None elsewhere).
    pub fn start(
        hwnd: Option<*mut std::ffi::c_void>,
        on_cmd: impl Fn(MediaCmd) + Send + 'static,
    ) -> Option<Media> {
        let cfg = souvlaki::PlatformConfig {
            dbus_name: "mozvox",
            display_name: "mozvox",
            hwnd,
        };
        let mut controls = souvlaki::MediaControls::new(cfg).ok()?;
        controls
            .attach(move |e| {
                use souvlaki::{MediaControlEvent as E, SeekDirection};
                let cmd = match e {
                    E::Play => MediaCmd::Play,
                    E::Pause => MediaCmd::Pause,
                    E::Toggle => MediaCmd::Toggle,
                    E::Stop => MediaCmd::Stop,
                    E::Next => MediaCmd::Next,
                    E::Previous => MediaCmd::Previous,
                    E::SetPosition(p) => MediaCmd::SeekTo(p.0),
                    E::Seek(d) => {
                        MediaCmd::SeekBy(if d == SeekDirection::Forward { 5 } else { -5 })
                    }
                    E::SeekBy(d, by) => MediaCmd::SeekBy(if d == SeekDirection::Forward {
                        by.as_secs() as i64
                    } else {
                        -(by.as_secs() as i64)
                    }),
                    E::Raise => MediaCmd::Raise,
                    E::Quit => MediaCmd::Quit,
                    _ => return,
                };
                on_cmd(cmd);
            })
            .ok()?;
        Some(Media { controls })
    }

    pub fn set_track(
        &mut self,
        title: &str,
        artist: &str,
        album: &str,
        duration: Duration,
        cover: Option<&Path>,
    ) {
        let url = cover.map(|p| {
            let path = p.to_string_lossy().replace('\\', "/");
            format!(
                "file://{}{path}",
                if path.starts_with('/') { "" } else { "/" }
            )
        });
        let _ = self.controls.set_metadata(souvlaki::MediaMetadata {
            title: Some(title),
            artist: (!artist.is_empty()).then_some(artist),
            album: (!album.is_empty()).then_some(album),
            cover_url: url.as_deref(),
            duration: (!duration.is_zero()).then_some(duration),
        });
    }

    pub fn set_playback(&mut self, state: Option<bool>, pos: Duration) {
        use souvlaki::{MediaPlayback, MediaPosition};
        let p = Some(MediaPosition(pos));
        let _ = self.controls.set_playback(match state {
            Some(true) => MediaPlayback::Playing { progress: p },
            Some(false) => MediaPlayback::Paused { progress: p },
            None => MediaPlayback::Stopped,
        });
    }
}

/// Installs the desktop entry, icon and file types.
#[cfg(unix)]
pub fn install_desktop(
    exts: Vec<String>,
    icon_svg: &[u8],
    icon_png: &[u8],
) -> Result<bool, String> {
    // An AppImage runs from a mount that changes at every start: the entry opens the file.
    let exe = match std::env::var_os("APPIMAGE").map(PathBuf::from) {
        Some(p) if p.is_absolute() => p,
        _ => std::env::current_exe().map_err(|e| e.to_string())?,
    };
    desktop::install(&desktop::Files {
        exe,
        extensions: exts,
        icon_svg,
        icon_png_256: icon_png,
    })
}

/// The cache folder for temporary files.
pub fn cache_dir() -> PathBuf {
    if cfg!(windows) {
        return dirs::data_dir()
            .map(|d| d.join("cache"))
            .unwrap_or_else(std::env::temp_dir);
    }
    dirs::home()
        .map(|h| h.join(".cache/mozvox"))
        .unwrap_or_else(std::env::temp_dir)
}

// ---- Windows: the dialogs and the clipboard are asked of PowerShell, so that nothing is linked in ----

#[cfg(windows)]
fn powershell(script: &str, env: &[(&str, String)]) -> Option<Vec<String>> {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
        .creation_flags(0x0800_0000) // no console window
        .stdin(Stdio::null());
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c.stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim_end_matches('\r').to_string())
            .filter(|l| !l.is_empty())
            .collect()
    })
}

#[cfg(windows)]
const FORMS: &str = "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; \
    [Console]::OutputEncoding = [Text.Encoding]::UTF8; ";

#[cfg(windows)]
fn filter_text(filters: &[&Filter]) -> String {
    let mut parts: Vec<String> = filters
        .iter()
        .filter(|f| !f.exts.is_empty() && !f.exts.contains(&"*"))
        .map(|f| {
            let pats: Vec<String> = f.exts.iter().map(|e| format!("*.{e}")).collect();
            format!("{}|{}", f.name, pats.join(";"))
        })
        .collect();
    parts.push("All files|*.*".into());
    parts.join("|")
}

/// Asks for a folder with the system's file dialog (None when cancelled).
#[cfg(windows)]
pub fn pick_folder(title: &str, start: Option<&Path>) -> Option<String> {
    let script = format!(
        "{FORMS}$d = New-Object System.Windows.Forms.FolderBrowserDialog; \
         $d.Description = $env:MV_TITLE; if ($env:MV_START) {{ $d.SelectedPath = $env:MV_START }}; \
         if ($d.ShowDialog() -eq 'OK') {{ $d.SelectedPath }}"
    );
    let start = start
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    powershell(&script, &[("MV_TITLE", title.into()), ("MV_START", start)])?
        .into_iter()
        .next()
}

/// Asks for a file.
#[cfg(windows)]
pub fn pick_file(title: &str, filter: Option<&Filter>) -> Option<String> {
    let script = format!(
        "{FORMS}$d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = $env:MV_TITLE; \
         $d.Filter = $env:MV_FILTER; if ($d.ShowDialog() -eq 'OK') {{ $d.FileName }}"
    );
    let filters: Vec<&Filter> = filter.into_iter().collect();
    powershell(
        &script,
        &[
            ("MV_TITLE", title.into()),
            ("MV_FILTER", filter_text(&filters)),
        ],
    )?
    .into_iter()
    .next()
}

/// Asks where to save a file.
#[cfg(windows)]
pub fn save_file(title: &str, default: &Path, filters: &[Filter]) -> Option<String> {
    let script = format!(
        "{FORMS}$d = New-Object System.Windows.Forms.SaveFileDialog; $d.Title = $env:MV_TITLE; \
         $d.Filter = $env:MV_FILTER; $d.OverwritePrompt = $true; \
         $d.FileName = $env:MV_FILE; if ($d.ShowDialog() -eq 'OK') {{ $d.FileName }}"
    );
    let filters: Vec<&Filter> = filters.iter().collect();
    powershell(
        &script,
        &[
            ("MV_TITLE", title.into()),
            ("MV_FILTER", filter_text(&filters)),
            ("MV_FILE", default.to_string_lossy().into_owned()),
        ],
    )?
    .into_iter()
    .next()
}

/// Windows always has its dialogs.
#[cfg(windows)]
pub fn has_dialogs() -> bool {
    true
}

/// Puts text on the clipboard.
#[cfg(windows)]
pub fn copy_text(text: &str) -> bool {
    powershell(
        "Set-Clipboard -Value $env:MV_TEXT",
        &[("MV_TEXT", text.into())],
    )
    .is_some()
}

/// Puts a PNG picture on the clipboard.
#[cfg(windows)]
pub fn copy_png(data: &[u8]) -> bool {
    let file = std::env::temp_dir().join(format!("mozvox-clip-{}.png", std::process::id()));
    if std::fs::write(&file, data).is_err() {
        return false;
    }
    let ok = powershell(
        &format!(
            "{FORMS}$i = [System.Drawing.Image]::FromFile($env:MV_FILE); \
             [System.Windows.Forms.Clipboard]::SetImage($i); $i.Dispose()"
        ),
        &[("MV_FILE", file.to_string_lossy().into_owned())],
    )
    .is_some();
    let _ = std::fs::remove_file(&file);
    ok
}

/// Puts files on the clipboard, as Explorer's copy does.
#[cfg(windows)]
pub fn copy_files(paths: &[String]) -> bool {
    powershell(
        "Set-Clipboard -Path ($env:MV_FILES -split \"`n\")",
        &[("MV_FILES", paths.join("\n").into())],
    )
    .is_some()
}

/// Files on the clipboard (a copied selection in Explorer).
#[cfg(windows)]
pub fn clipboard_files() -> Vec<String> {
    powershell(
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-Clipboard -Format FileDropList | ForEach-Object { $_.FullName }",
        &[],
    )
    .unwrap_or_default()
}

#[cfg(windows)]
pub fn install_desktop(_: Vec<String>, _: &[u8], _: &[u8]) -> Result<bool, String> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[cfg(not(windows))]
    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("/a%20b/%C3%A9.xm"), "/a b/é.xm");
        assert_eq!(percent_decode("/100%"), "/100%");
    }

    #[test]
    fn cover_file_is_per_process() {
        assert!(
            cover_file()
                .to_string_lossy()
                .contains(&std::process::id().to_string())
        );
    }
}
