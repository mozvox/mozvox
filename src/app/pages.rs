//! The home page, the statistics page, and the glue to the desktop (tray,
//! media keys, notifications, the desktop entry).

use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Model as _, ModelRc, VecModel};

use super::covers::{self, Job};
use super::model::{self, PL_PREFIX, PRESET_PREFIX};
use super::platform::{self, Media, MediaCmd};
use super::shell::{Now, Shell};
use crate::stats;
use crate::ui::*;
use crate::util;

/// The tracks whose pictures can fill a card's grid: the first of the playlist,
/// those of other folders (other albums) before the rest.
pub fn thumb_candidates(paths: &[String]) -> Vec<String> {
    const TOP: usize = 48;
    let paths = &paths[..paths.len().min(TOP * 2)];
    let (mut first, mut rest) = (Vec::new(), Vec::new());
    let mut seen = std::collections::HashSet::new();
    for p in paths {
        if seen.insert(util::dir_name(p)) {
            first.push(p.clone());
        } else {
            rest.push(p.clone());
        }
    }
    first.extend(rest);
    first.truncate(paths.len().min(TOP));
    first
}

/// A length of listening: "2.5 h" or "40 min".
pub fn hours(d: Duration) -> String {
    if d >= Duration::from_secs(3600) {
        format!("{:.1} h", d.as_secs_f64() / 3600.0)
    } else {
        format!("{} min", d.as_secs() / 60)
    }
}

/// The span of a statistics period: Week, Month, Year, All time.
pub fn period_range(i: i32, now: i64) -> (i64, i64) {
    let day = util::local_day_start(now);
    let to = util::local_day_start(day + 86400 + 7200);
    let back = |n: i64| util::local_day_start(day - n * 86400 + 7200);
    match i {
        0 => (back(6), to),
        1 => (back(29), to),
        2 => (back(364), to),
        _ => (0, to),
    }
}

impl Shell {
    // ---- the home page ----

    /// Works the home playlists out again when it is due, and shows them.
    pub fn start_home_refresh(self: &Rc<Self>, force: bool) {
        let started = self.m.refresh_home_if_due(
            force,
            Arc::new(|| super::shell::post(|sh| sh.refresh_home_ui())),
            Arc::new(|| {
                super::shell::post(|sh| {
                    if let Some(ui) = sh.ui() {
                        ui.global::<App>().set_home_busy(false);
                    }
                    sh.refresh_home_ui();
                })
            }),
        );
        if started {
            if let Some(ui) = self.ui() {
                ui.global::<App>().set_home_busy(true);
            }
        }
    }

    /// Shows the home page's playlists, in groups.
    pub fn refresh_home_ui(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        self.m.init_home();
        a.set_home_has_stats(!self.m.stats.is_empty());
        let cards = self.m.home_cards();
        let loader = self.loader();
        let mut st = self.st.borrow_mut();
        // The search box of the bar narrows the playlists down by their names.
        let query = st.query.trim().to_lowercase();
        let mut groups: Vec<(String, Vec<HomeCard>)> = Vec::new();
        for c in cards.iter().filter(|c| {
            (!c.ready || !c.paths.is_empty())
                && (query.is_empty() || c.list.name.to_lowercase().contains(&query))
        }) {
            let cand = thumb_candidates(&c.paths);
            let key = covers::grid_key(&c.list.name, &cand);
            let (mut has, mut none) = (false, false);
            let mut thumb = slint::Image::default();
            if c.ready {
                if let Some(i) = st.thumbs.get(&key) {
                    has = true;
                    thumb = i.clone();
                } else if st.grid_none.contains(&key) {
                    none = true;
                } else if st.cover_asked.insert(key.clone()) {
                    loader.push(Job::Grid {
                        name: c.list.name.clone(),
                        key: key.clone(),
                        paths: cand,
                    });
                }
            }
            let card = HomeCard {
                id: c.list.id.as_str().into(),
                name: c.list.name.as_str().into(),
                desc: c.list.desc.as_str().into(),
                status: if c.ready {
                    format!(
                        "{} {}",
                        c.paths.len(),
                        util::plural(c.paths.len(), "track", "tracks")
                    )
                } else {
                    "Preparing…".into()
                }
                .into(),
                ready: c.ready,
                has_thumb: has,
                no_thumb: none,
                thumb,
            };
            match groups.last_mut() {
                Some((g, v)) if *g == c.list.group => v.push(card),
                _ => groups.push((c.list.group.clone(), vec![card])),
            }
        }
        drop(st);
        self.apply_home(groups);
        a.set_home_groups(ModelRc::from(self.home_model.clone()));
    }

    /// Puts the groups in the page. When the same groups hold the same cards (a card only
    /// became ready, or got its picture) they are updated in place, so that the page keeps
    /// its scroll position while it is being refreshed.
    fn apply_home(&self, groups: Vec<(String, Vec<HomeCard>)>) {
        let same_shape = {
            let have = self.home_cards.borrow();
            have.len() == groups.len()
                && self
                    .home_model
                    .iter()
                    .zip(&groups)
                    .all(|(g, (name, _))| g.name.as_str() == name)
                && have.iter().zip(&groups).all(|(m, (_, cards))| {
                    m.row_count() == cards.len() && m.iter().zip(cards).all(|(a, b)| a.id == b.id)
                })
        };
        if same_shape {
            let have = self.home_cards.borrow();
            for (m, (_, cards)) in have.iter().zip(groups) {
                for (i, card) in cards.into_iter().enumerate() {
                    if m.row_data(i).as_ref() != Some(&card) {
                        m.set_row_data(i, card);
                    }
                }
            }
            return;
        }
        let mut models = Vec::new();
        let mut out = Vec::new();
        for (name, cards) in groups {
            let m = Rc::new(VecModel::from(cards));
            out.push(HomeGroup {
                name: name.into(),
                cards: ModelRc::from(m.clone()),
            });
            models.push(m);
        }
        *self.home_cards.borrow_mut() = models;
        self.home_model.set_vec(out);
    }

    /// Plays a home card's playlist.
    pub fn play_card(self: &Rc<Self>, id: &str) {
        let paths = self
            .m
            .home_cards()
            .into_iter()
            .find(|c| c.list.id == id)
            .map(|c| c.paths)
            .unwrap_or_default();
        self.play_paths(&format!("{PRESET_PREFIX}{id}"), paths, 0);
    }

    // ---- statistics ----

    pub fn refresh_stats(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let a = ui.global::<App>();
        let (from, to) = period_range(a.get_stats_period(), util::unix_now());
        let r = self.m.stats.report(from, to, 10);
        a.set_stat_listened(hours(r.listened).into());
        a.set_stat_plays(r.plays.to_string().into());
        a.set_stat_tracks(r.tracks.to_string().into());
        a.set_stat_skip_rate(format!("{:.0}%", r.skip_rate() * 100.0).into());
        let top = r
            .buckets
            .iter()
            .map(|b| b.listened)
            .max()
            .unwrap_or_default();
        let days: Vec<BarItem> = r
            .buckets
            .iter()
            .map(|b| {
                let (y, m, d, ..) = util::local_civil(b.start);
                let label = if r.monthly {
                    format!("{} {y}", util::month_name(m))
                } else {
                    format!("{} {d}", util::month_name(m))
                };
                BarItem {
                    frac: if top.is_zero() {
                        0.0
                    } else {
                        (b.listened.as_secs_f64() / top.as_secs_f64()) as f32
                    },
                    tip: format!("{label}: {}", hours(b.listened)).into(),
                }
            })
            .collect();
        a.set_stat_days(ModelRc::new(VecModel::from(days)));
        let top_h = r.hours.iter().copied().max().unwrap_or_default();
        let hrs: Vec<BarItem> = r
            .hours
            .iter()
            .enumerate()
            .map(|(h, d)| BarItem {
                frac: if top_h.is_zero() {
                    0.0
                } else {
                    (d.as_secs_f64() / top_h.as_secs_f64()) as f32
                },
                tip: format!("{h:02}:00 to {:02}:00: {}", (h + 1) % 24, hours(*d)).into(),
            })
            .collect();
        a.set_stat_hours(ModelRc::new(VecModel::from(hrs)));
        let best = r
            .hours
            .iter()
            .enumerate()
            .max_by_key(|(_, d)| **d)
            .filter(|(_, d)| !d.is_zero());
        a.set_stat_best_hour(
            best.map(|(h, _)| format!("Most active: {h:02}:00"))
                .unwrap_or_default()
                .into(),
        );
        let rank = |v: &[stats::Ranked],
                    trailing: &dyn Fn(&stats::Ranked) -> String|
         -> ModelRc<RankItem> {
            ModelRc::new(VecModel::from(
                v.iter()
                    .map(|x| RankItem {
                        path: x.path.as_str().into(),
                        name: (if !x.title.is_empty() {
                            x.title.clone()
                        } else if !x.path.is_empty() {
                            util::base_name(&x.path)
                        } else {
                            x.key.clone()
                        })
                        .into(),
                        trailing: trailing(x).into(),
                    })
                    .collect::<Vec<_>>(),
            ))
        };
        a.set_stat_top_tracks(rank(&r.top_tracks, &|x| format!("{} plays", x.plays)));
        a.set_stat_most_skipped(rank(&r.most_skipped, &|x| format!("{} skips", x.skips)));
        a.set_stat_formats(rank(&r.top_formats, &|x| hours(x.listened)));
    }

    // ---- the tray ----

    pub fn start_tray(self: &Rc<Self>) {
        let tray = match Tray::new() {
            Ok(t) => t,
            Err(e) => {
                crate::logf!("tray: {e}");
                return;
            }
        };
        let sh = self.clone();
        tray.on_show_window(move || {
            if let Some(ui) = sh.ui() {
                let _ = ui.show();
                ui.window().set_minimized(false);
            }
        });
        let sh = self.clone();
        tray.on_toggle(move || sh.m.eng.toggle());
        let sh = self.clone();
        tray.on_next(move || sh.m.eng.next());
        let sh = self.clone();
        tray.on_previous(move || sh.m.eng.previous());
        let sh = self.clone();
        tray.on_quit(move || sh.quit());
        tray.set_shown(self.m.set.get().ui.tray);
        *self.tray.borrow_mut() = Some(tray);
    }

    pub fn set_tray_shown(&self, on: bool) {
        if let Some(t) = self.tray.borrow().as_ref() {
            t.set_shown(on);
        }
    }

    pub fn set_tray_tip(&self, text: &str) {
        if let Some(t) = self.tray.borrow().as_ref() {
            t.set_tip(text.into());
        }
    }

    // ---- media keys ----

    pub fn start_media(self: &Rc<Self>) {
        self.start_media_try(0);
    }

    /// Windows hangs the media controls on the native window, which may not exist yet: it is
    /// asked for again a moment later, a few times.
    fn start_media_try(self: &Rc<Self>, attempt: u32) {
        let hwnd = self.native_window();
        if cfg!(windows) && hwnd.is_none() && attempt < 20 {
            let sh = self.clone();
            slint::Timer::single_shot(Duration::from_millis(500), move || {
                sh.start_media_try(attempt + 1)
            });
            return;
        }
        let media = Media::start(hwnd, |cmd| {
            super::shell::post(move |sh| sh.media_command(cmd));
        });
        if media.is_none() {
            crate::logf!("media controls are not available on this desktop");
        }
        *self.media.borrow_mut() = media;
    }

    #[cfg(windows)]
    fn native_window(&self) -> Option<*mut std::ffi::c_void> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let ui = self.ui()?;
        let handle = ui.window().window_handle();
        match handle.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut std::ffi::c_void),
            _ => None,
        }
    }

    #[cfg(not(windows))]
    fn native_window(&self) -> Option<*mut std::ffi::c_void> {
        None
    }

    fn media_command(self: &Rc<Self>, cmd: MediaCmd) {
        match cmd {
            MediaCmd::Play => self.m.eng.play(),
            MediaCmd::Pause => self.m.eng.pause(),
            MediaCmd::Toggle => self.m.eng.toggle(),
            MediaCmd::Stop => self.m.eng.stop(),
            MediaCmd::Next => self.m.eng.next(),
            MediaCmd::Previous => self.m.eng.previous(),
            MediaCmd::SeekTo(d) => self.seek_to(d.as_secs_f64()),
            MediaCmd::SeekBy(s) => self.seek_by(s as f64),
            MediaCmd::Raise => {
                if let Some(ui) = self.ui() {
                    let _ = ui.show();
                    ui.window().set_minimized(false);
                }
            }
            MediaCmd::Quit => self.quit(),
        }
    }

    /// Tells the desktop's media widgets what is playing.
    pub fn update_media(&self, now: &Now) {
        let key = format!(
            "{}|{}|{}",
            now.path,
            now.idx,
            now.cover_raw.as_ref().map(|c| c.len()).unwrap_or(0)
        );
        let mut guard = self.media.borrow_mut();
        let Some(mc) = guard.as_mut() else { return };
        if self.st.borrow().last_media != key {
            let cover = now.cover_raw.as_ref().map(|_| platform::cover_file());
            mc.set_track(
                &now.title,
                &now.artist,
                &now.album,
                now.duration,
                cover.as_deref(),
            );
            self.st.borrow_mut().last_media = key;
        }
        let state = Some(self.m.eng.playing());
        mc.set_playback(state, self.m.eng.position());
        self.st.borrow_mut().last_playing = state;
    }

    pub fn media_clear(&self) {
        if let Some(mc) = self.media.borrow_mut().as_mut() {
            mc.set_playback(None, Duration::ZERO);
        }
        self.st.borrow_mut().last_media.clear();
        self.st.borrow_mut().last_playing = None;
    }

    pub fn media_seeked(&self, sec: f64) {
        if let Some(mc) = self.media.borrow_mut().as_mut() {
            mc.set_playback(Some(self.m.eng.playing()), Duration::from_secs_f64(sec));
        }
    }

    // ---- notifications ----

    /// Tells the desktop what started playing while the window is in the background.
    pub fn notify_track(&self, n: &Now) {
        if !self.m.set.get().ui.notifications {
            return;
        }
        let key = format!("{}{}", n.path, n.idx);
        if self.m.last_notified() == key {
            return;
        }
        self.m.set_last_notified(key);
        let active = self
            .ui()
            .map(|u| u.global::<App>().get_window_active())
            .unwrap_or(true);
        if active {
            return;
        }
        let body = model::subtitle(&n.artist, &n.album);
        let cover = n.cover_raw.as_ref().map(|raw| {
            let p = platform::cover_file();
            let _ = std::fs::write(&p, &**raw);
            p
        });
        platform::notify(&n.title, &body, cover.as_deref());
    }

    // ---- the desktop entry ----

    pub fn install_desktop(&self) {
        let mut exts: Vec<String> = crate::player::extensions().iter().cloned().collect();
        exts.sort();
        crate::crash::spawn("desktop entry", move || {
            let _ = platform::install_desktop(
                exts,
                include_bytes!("../../assets/mozvox.svg"),
                include_bytes!("../../assets/mozvox-256.png"),
            );
        });
    }
}

use std::sync::Arc;

#[allow(dead_code)]
fn unused() {
    let _ = PL_PREFIX;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_prefer_other_folders() {
        let p: Vec<String> = ["/a/1", "/a/2", "/b/1", "/a/3", "/c/1"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            thumb_candidates(&p),
            vec!["/a/1", "/b/1", "/c/1", "/a/2", "/a/3"]
        );
        assert!(thumb_candidates(&[]).is_empty());
    }

    #[test]
    fn hours_text() {
        assert_eq!(hours(Duration::from_secs(5400)), "1.5 h");
        assert_eq!(hours(Duration::from_secs(600)), "10 min");
    }

    #[test]
    fn periods_end_tomorrow() {
        let now = 1_700_000_000;
        let (from, to) = period_range(0, now);
        assert!(to > now && to - now <= 86400 + 3600);
        let days = (to - from) as f64 / 86400.0;
        assert!((days - 7.0).abs() < 0.1, "{days}");
        assert_eq!(period_range(3, now).0, 0);
    }
}
