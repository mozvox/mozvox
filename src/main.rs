//! mozvox: a music player for tracker modules, chiptunes, game music and
//! recorded audio.
//!
//! ```text
//! mozvox song.xm ~/music list.m3u8   play these (folders and playlists work)
//! mozvox --enqueue more.xm           add to the running player's queue
//! mozvox --uninstall-desktop         remove the desktop entry
//! ```

// No console window behind the app on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod builtin;
mod core;
mod crash;
mod db;
mod desktop;
mod dirs;
mod dsp;
mod engine;
mod export;
mod favorites;
mod history;
mod home;
mod id3;
mod instance;
mod library;
mod loudness;
mod lyrics;
mod player;
mod playlist;
mod queue;
mod search;
mod settings;
mod smart;
mod stats;
mod theme;
mod trackid;
mod util;

pub mod ui {
    slint::include_modules!();
}

use slint::ComponentHandle;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

/// Opens one file and exits: the child process that finds out whether the
/// file crashes the decoder library.
fn probe_file(path: &str) -> ! {
    core::limit_memory();
    if let Ok(p) = player::Player::open(Path::new(path)) {
        p.metadata();
        p.duration_ms();
        p.close();
    }
    std::process::exit(0)
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.len() == 2 && argv[0] == "--probe-file" {
        probe_file(&argv[1]);
    }
    if argv.iter().any(|a| a == "--uninstall-desktop") {
        return match desktop::uninstall() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("mozvox: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if argv.iter().any(|a| a == "--version") {
        println!("mozvox {}", env!("MOZVOX_VERSION"));
        return ExitCode::SUCCESS;
    }
    // Development helpers: a screenshot of the window after a delay, and silent audio.
    let mut screenshot = None;
    let mut silent = false;
    let mut rest = Vec::new();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--screenshot" => {
                let out = it.next().cloned().unwrap_or_else(|| "mozvox.png".into());
                let ms = it.next().and_then(|m| m.parse().ok()).unwrap_or(2500);
                screenshot = Some((out, ms));
            }
            "--silent" => silent = true,
            _ => rest.push(a.clone()),
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let args = app::parse_args(&rest, &cwd);

    core::limit_memory();
    let Some(data) = dirs::data_dir() else {
        eprintln!("mozvox: no home folder");
        return ExitCode::FAILURE;
    };
    // The files of the library, history and settings are written whole: a
    // second process on them would lose changes. A second launch hands its
    // files to the first, which plays them (or queues them with --enqueue).
    match instance::lock(&data) {
        Ok(true) => {}
        Ok(false) => {
            if !args.files.is_empty()
                && instance::send(
                    &data,
                    &instance::Request {
                        files: args.files.clone(),
                        enqueue: args.enqueue,
                    },
                )
            {
                return ExitCode::SUCCESS;
            }
            eprintln!("mozvox: already running on {}", data.display());
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("mozvox: lock: {e}");
            return ExitCode::FAILURE;
        }
    }
    // Only the first instance reads the crash records: another one's files in
    // flight are not a crash's.
    crash::init(data.clone());
    // mozvox-core is optional: without it only the built-in decoders open songs.
    if let Err(e) = core::load() {
        crash::logf(format_args!("{e}: using the built-in decoders only"));
    }
    // Files in flight when the last run died: the one that really crashes the
    // library is found in a child process and never opened again.
    crash::verify(|path| {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let Ok(mut child) = std::process::Command::new(exe)
            .args(["--probe-file", path])
            .spawn()
        else {
            return false;
        };
        let start = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(st)) => return !st.success(),
                Ok(None) if start.elapsed() > Duration::from_secs(20) => {
                    let _ = child.kill();
                    return true;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => return false,
            }
        }
    });
    instance::serve(&data, |req| {
        app::shell::post(move |sh| {
            if !req.files.is_empty() {
                sh.open_inputs(req.files, req.enqueue);
            }
            if let Some(ui) = sh.ui() {
                let _ = ui.show();
                ui.window().set_minimized(false);
            }
        });
    });
    let code = match app::run(args, silent, screenshot) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("mozvox: {e}");
            1
        }
    };
    // Everything is saved. Leave without running the decoder library's exit handlers: the
    // scanner, the loudness measurer and the cover loaders may still be inside it, and a
    // library that is torn down under a running thread crashes.
    #[cfg(unix)]
    unsafe {
        libc::_exit(code)
    }
    #[cfg(not(unix))]
    std::process::exit(code)
}
