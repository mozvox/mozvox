pub mod actions;
pub mod commands;
pub mod covers;
pub mod dialogs;
pub mod keymap;
pub mod model;
pub mod pages;
pub mod platform;
pub mod shell;
pub mod undo;

use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;

use crate::ui::*;
use shell::{Shell, post};

/// What the command line asks.
#[derive(Debug, Default, PartialEq)]
pub struct Args {
    pub files: Vec<String>,
    pub enqueue: bool,
}

/// Splits the command line into the files and the --enqueue flag, making the
/// files absolute against `dir`.
pub fn parse_args(args: &[String], dir: &std::path::Path) -> Args {
    let mut out = Args::default();
    for a in args {
        match a.as_str() {
            "--enqueue" | "-enqueue" => out.enqueue = true,
            a if a.starts_with('-') => {}
            a => {
                let p = std::path::PathBuf::from(a);
                let p = if p.is_absolute() { p } else { dir.join(p) };
                out.files.push(p.to_string_lossy().into_owned());
            }
        }
    }
    out
}

/// Opens the window and runs until it closes. `files` are opened at start.
pub fn run(args: Args, silent: bool, screenshot: Option<(String, u64)>) -> Result<(), String> {
    let ui = MainWindow::new().map_err(|e| e.to_string())?;
    let hooks = model::Hooks {
        changed: Box::new(|| post(|sh| sh.sync_now())),
        error: Box::new(|path, err| {
            post(move |sh| sh.toast(&format!("{}: {err}", crate::util::base_name(&path))))
        }),
    };
    let m = model::Model::open(hooks, silent)?;
    keymap::install(&ui);
    let sh = Shell::new(m.clone(), &ui);
    shell::install(sh.clone());
    sh.init(&ui, args, screenshot);
    ui.run().map_err(|e| e.to_string())?;
    m.close();
    Ok(())
}

impl Shell {
    /// Puts the settings in the window, wires it up and starts what runs behind it.
    pub fn init(self: &Rc<Self>, ui: &MainWindow, args: Args, screenshot: Option<(String, u64)>) {
        let s = self.m.set.get();
        let a = ui.global::<App>();
        a.set_can_convert(crate::core::has_mp3());
        a.set_rows(slint::ModelRc::from(self.rows_model.clone()));
        a.set_playlists(slint::ModelRc::from(self.playlists_model.clone()));
        a.set_lyrics(slint::ModelRc::from(self.lyrics_model.clone()));
        a.set_home_groups(slint::ModelRc::from(self.home_model.clone()));
        a.set_volume(s.volume as f32);
        a.set_volume_max(if s.volume_boost { 2.0 } else { 1.0 });
        a.set_volume_text(format!("{:.0}%", s.volume * 100.0).into());
        a.set_repeat(s.repeat.as_str().into());
        a.set_shuffle(s.shuffle);
        a.set_fx_on(s.effects.any_on());
        a.set_hide_header(s.ui.hide_header);
        a.set_lyrics_follow(s.ui.lyrics_follow);
        a.set_sidebar_collapsed(s.ui.sidebar_collapsed);
        a.set_zoom(s.ui.scale.clamp(0.5, 3.0) as f32);
        if (240.0..=640.0).contains(&s.ui.lyrics_width) {
            a.set_lyrics_rem((s.ui.lyrics_width / 16.0) as f32);
        }
        for w in &self.m.warnings {
            crate::logf!("{w}");
        }
        let _ = crate::theme::install_bundled();
        if let Err(e) = self.apply_theme(&s.ui.theme) {
            crate::logf!("{e}");
        }
        self.wire(ui);
        // The window closes through the same path as Quit.
        let sh = self.clone();
        ui.window().on_close_requested(move || {
            if !sh.quitting.get() {
                sh.quit();
            }
            slint::CloseRequestResponse::HideWindow
        });
        self.restore_geometry(ui);
        self.reload_playlists();
        self.show_counts(&a);
        // A restored session shows the list it came from.
        let restored = if args.files.is_empty() {
            self.m.restore_state()
        } else {
            None
        };
        if let Some(v) = restored {
            self.st.borrow_mut().view = v;
        }
        self.apply_view_state();
        self.refresh_list();
        self.sync_now();
        if self.m.take_restored() {
            self.reveal_soon();
        }
        if !args.files.is_empty() {
            self.open_inputs(args.files.clone(), args.enqueue);
        }
        if !s.library.folders.is_empty() {
            self.rescan();
        }
        // The ticker: the progress bar, and noticing what changed.
        let t = slint::Timer::default();
        let sh = self.clone();
        t.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(200),
            move || sh.tick(),
        );
        self.timers.borrow_mut().push(t);
        // The home playlists are worked out again every hour.
        let t = slint::Timer::default();
        let sh = self.clone();
        t.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(model::Model::HOME_EVERY as u64),
            move || sh.start_home_refresh(true),
        );
        self.timers.borrow_mut().push(t);
        self.start_tray();
        self.start_media();
        if s.ui.desktop_entry {
            self.install_desktop();
        }
        if let Some((path, ms)) = screenshot {
            let sh = self.clone();
            slint::Timer::single_shot(Duration::from_millis(ms), move || {
                if let Some(ui) = sh.ui() {
                    match ui.window().take_snapshot() {
                        Ok(buf) => {
                            let img = image::RgbaImage::from_raw(
                                buf.width(),
                                buf.height(),
                                buf.as_bytes().to_vec(),
                            );
                            if let Some(img) = img {
                                let _ = img.save(&path);
                            }
                        }
                        Err(e) => eprintln!("snapshot: {e}"),
                    }
                }
                let _ = slint::quit_event_loop();
            });
        }
    }

    fn restore_geometry(&self, ui: &MainWindow) {
        let Ok(data) = std::fs::read(self.m.data_dir().join("window.json")) else {
            return;
        };
        let Ok(g) = serde_json::from_slice::<dialogs::WindowGeometry>(&data) else {
            return;
        };
        let w = ui.window();
        if g.width >= 520.0 && g.height >= 76.0 && g.width < 10000.0 && g.height < 10000.0 {
            w.set_size(slint::LogicalSize::new(g.width as f32, g.height as f32));
            w.set_position(slint::PhysicalPosition::new(g.x.max(0), g.y.max(0)));
        }
        if g.maximized {
            w.set_maximized(true);
        }
    }
}
