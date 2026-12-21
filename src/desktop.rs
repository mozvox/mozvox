//! Integrates mozvox with Linux desktops (XDG): a desktop entry for
//! launchers, "Open with" and now-playing widgets, the icon, and file types
//! for formats the system does not know. It never changes the user's default
//! applications.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::dirs;

/// The desktop entry name (mozvox.desktop); MPRIS reports it as DesktopEntry
/// and it matches the window class.
pub const ID: &str = "mozvox";

/// Covers supported extensions that have no shared-mime-info type (V2M and
/// most tracker formats).
const CUSTOM_MIME: &str = "audio/x-mozvox-module";

/// The shared-mime-info types for tracker formats (and MP3) and the
/// extensions they cover. mozvox only lists them as types it opens; it never
/// claims their extensions.
const KNOWN_MIMES: &[(&str, &[&str])] = &[
    ("audio/mpeg", &["mp3"]),
    ("audio/mp2", &["mp2"]),
    ("audio/mp4", &["m4a", "m4b", "mp4"]),
    ("audio/aac", &["aac"]),
    ("audio/x-caf", &["caf"]),
    ("audio/ogg", &["ogg", "oga"]),
    ("audio/x-vorbis+ogg", &[]),
    ("audio/x-opus+ogg", &["opus"]),
    ("audio/x-ms-wma", &["wma", "asf"]),
    ("audio/flac", &["flac"]),
    ("audio/x-wav", &["wav", "wave"]),
    ("audio/x-w64", &["w64"]),
    ("audio/x-aiff", &["aif", "aiff", "aifc"]),
    ("audio/x-ape", &["ape"]),
    ("audio/x-wavpack", &["wv"]),
    ("audio/x-matroska", &["mka"]),
    ("audio/webm", &["webm"]),
    (
        "audio/x-mod",
        &["mod", "ult", "uni", "m15", "mtm", "669", "med"],
    ),
    ("audio/x-it", &["it"]),
    ("audio/x-s3m", &["s3m"]),
    ("audio/x-stm", &["stm"]),
    ("audio/x-xm", &["xm"]),
];

/// What `install` writes.
pub struct Files<'a> {
    /// Absolute path of the mozvox binary.
    pub exe: PathBuf,
    /// Supported file extensions, without dots.
    pub extensions: Vec<String>,
    pub icon_svg: &'a [u8],
    pub icon_png_256: &'a [u8],
}

struct File {
    path: PathBuf,
    data: Vec<u8>,
}

fn plan(f: &Files) -> Option<Vec<File>> {
    let dh = dirs::data_home()?;
    let mut known: HashSet<&str> = HashSet::new();
    let mut mimes: Vec<String> = Vec::new();
    for (m, exts) in KNOWN_MIMES {
        mimes.push((*m).into());
        known.extend(exts.iter().copied());
    }
    mimes.sort();
    let mut custom: Vec<&String> = f
        .extensions
        .iter()
        .filter(|e| !known.contains(e.as_str()))
        .collect();
    custom.sort();
    mimes.push(CUSTOM_MIME.into());
    // Folders, for "Open with mozvox" (they become playlists).
    mimes.push("inode/directory".into());
    Some(vec![
        File {
            path: dh.join("applications").join(format!("{ID}.desktop")),
            data: desktop_entry(&f.exe, &mimes).into_bytes(),
        },
        File {
            path: dh
                .join("icons/hicolor/scalable/apps")
                .join(format!("{ID}.svg")),
            data: f.icon_svg.to_vec(),
        },
        File {
            path: dh
                .join("icons/hicolor/256x256/apps")
                .join(format!("{ID}.png")),
            data: f.icon_png_256.to_vec(),
        },
        File {
            path: dh.join("mime/packages").join(format!("{ID}.xml")),
            data: mime_package(&custom).into_bytes(),
        },
    ])
}

/// Quotes a path for the Exec key (Desktop Entry Specification).
fn quote_exec(p: &str) -> String {
    let mut out = String::from("\"");
    for c in p.chars() {
        match c {
            '\\' => out.push_str("\\\\\\\\"),
            '"' => out.push_str("\\\\\""),
            '`' => out.push_str("\\\\`"),
            '$' => out.push_str("\\\\$"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn desktop_entry(exe: &Path, mimes: &[String]) -> String {
    let exe_s = exe.to_string_lossy();
    let q = quote_exec(&exe_s);
    format!(
        "[Desktop Entry]\nType=Application\nName=mozvox\nGenericName=Chiptune Player\n\
Comment=Play tracker modules and demoscene tunes\nExec={q} %F\nTryExec={exe_s}\nIcon={ID}\nTerminal=false\n\
Categories=AudioVideo;Audio;Player;\nKeywords=chiptune;tracker;module;mod;xm;s3m;it;v2m;\nMimeType={};\n\
StartupWMClass={ID}\nActions=Enqueue;\n\n[Desktop Action Enqueue]\nName=Add to Queue\nExec={q} --enqueue %F\n",
        mimes.join(";")
    )
}

fn mime_package(exts: &[&String]) -> String {
    let mut b = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n  <mime-type type=\"{CUSTOM_MIME}\">\n    <comment>Tracker module or demoscene tune</comment>\n    <generic-icon name=\"audio-x-generic\"/>\n"
    );
    for e in exts {
        // Low weight: never override a type another package defines.
        b.push_str(&format!("    <glob pattern=\"*.{e}\" weight=\"30\"/>\n"));
    }
    b.push_str("  </mime-type>\n</mime-info>\n");
    b
}

/// Writes the desktop integration files. Unchanged files are left alone, so
/// it is cheap to call at every start; it reports whether anything changed
/// (e.g. the binary moved).
pub fn install(f: &Files) -> Result<bool, String> {
    if !f.exe.is_absolute() {
        return Err("desktop: executable path must be absolute".into());
    }
    let files = plan(f).ok_or("desktop: no home folder")?;
    let (mut changed, mut mime_changed) = (false, false);
    for fl in files {
        if std::fs::read(&fl.path).is_ok_and(|old| old == fl.data) {
            continue;
        }
        if let Some(d) = fl.path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(&fl.path, &fl.data).map_err(|e| e.to_string())?;
        changed = true;
        mime_changed |= fl.path.extension().is_some_and(|e| e == "xml");
    }
    if changed {
        refresh(mime_changed);
    }
    Ok(changed)
}

/// Removes what `install` wrote.
pub fn uninstall() -> Result<(), String> {
    if cfg!(windows) {
        return Ok(());
    }
    let files = plan(&Files {
        exe: PathBuf::from("/"),
        extensions: vec![],
        icon_svg: &[],
        icon_png_256: &[],
    })
    .ok_or("desktop: no home folder")?;
    for fl in files {
        match std::fs::remove_file(&fl.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    refresh(true);
    Ok(())
}

/// Updates the desktop and MIME caches when the tools exist; both are
/// optional (desktops also watch the directories).
fn refresh(mime: bool) {
    let Some(dh) = dirs::data_home() else { return };
    let run = |name: &str, args: &[&std::ffi::OsStr]| {
        let _ = std::process::Command::new(name)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    };
    use std::ffi::OsStr;
    run(
        "update-desktop-database",
        &[dh.join("applications").as_os_str()],
    );
    if mime {
        run("update-mime-database", &[dh.join("mime").as_os_str()]);
    }
    run(
        "gtk-update-icon-cache",
        &[
            OsStr::new("-q"),
            OsStr::new("-t"),
            dh.join("icons/hicolor").as_os_str(),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_has_exec_mime_and_enqueue_action() {
        let e = desktop_entry(
            Path::new("/opt/my app/mozvox"),
            &["audio/x-xm".into(), CUSTOM_MIME.into()],
        );
        assert!(e.contains("Exec=\"/opt/my app/mozvox\" %F"), "{e}");
        assert!(e.contains("MimeType=audio/x-xm;audio/x-mozvox-module;"));
        assert!(e.contains("Exec=\"/opt/my app/mozvox\" --enqueue %F"));
        assert!(e.contains("StartupWMClass=mozvox") && e.contains("Icon=mozvox"));
    }

    #[test]
    fn exec_quoting_escapes_specials() {
        assert_eq!(quote_exec("/a$b"), "\"/a\\\\$b\"");
        assert_eq!(quote_exec("/100%"), "\"/100%%\"");
    }

    #[test]
    fn mime_package_lists_only_unknown_extensions() {
        let (a, b) = ("v2m".to_string(), "sid".to_string());
        let x = mime_package(&[&a, &b]);
        assert!(x.contains("*.v2m") && x.contains("*.sid") && x.contains("weight=\"30\""));
        assert!(!x.contains("*.xm"));
    }
}
