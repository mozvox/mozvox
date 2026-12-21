//! The songs the user liked, in favorites.json:
//!
//! `[{"checksum":"3f0c9a1b2d4e5f60","date":1790000000,"path":"/m/a.xm"}, …]`
//!
//! A song is its content (see `trackid`), so liking survives moving or
//! renaming the file: `relocate` updates the path when the song is found
//! elsewhere.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Favorite {
    pub checksum: String,
    /// When it was liked, Unix seconds.
    pub date: i64,
    /// Latest known location.
    pub path: String,
}

struct Inner {
    /// Newest first.
    favs: Vec<Favorite>,
    rev: u64,
}

/// Safe for concurrent use.
pub struct Store {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl Store {
    /// Loads the favorites at `path`; a missing file has none.
    pub fn open(path: &Path) -> Result<Store, String> {
        let mut favs: Vec<Favorite> = Vec::new();
        match std::fs::read(path) {
            Ok(data) => {
                favs = serde_json::from_slice(&data).map_err(|e| format!("favorites.json: {e}"))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        favs.sort_by(|a, b| b.date.cmp(&a.date));
        Ok(Store {
            path: path.to_path_buf(),
            inner: Mutex::new(Inner { favs, rev: 0 }),
        })
    }

    fn g(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes with every change.
    pub fn revision(&self) -> u64 {
        self.g().rev
    }

    /// Whether the song with this checksum is liked.
    pub fn has(&self, sum: &str) -> bool {
        !sum.is_empty() && self.g().favs.iter().any(|f| f.checksum == sum)
    }

    /// The favorites, most recently liked first.
    pub fn list(&self) -> Vec<Favorite> {
        self.g().favs.clone()
    }

    /// Likes (`on`) or unlikes a song and saves.
    pub fn set(&self, sum: &str, path: &str, on: bool) -> Result<(), String> {
        if sum.is_empty() {
            return Err("favorites: unknown song".into());
        }
        let mut g = self.g();
        let i = g.favs.iter().position(|f| f.checksum == sum);
        match (on, i) {
            (true, None) => g.favs.insert(
                0,
                Favorite {
                    checksum: sum.into(),
                    date: crate::util::unix_now(),
                    path: path.into(),
                },
            ),
            (false, Some(i)) => {
                g.favs.remove(i);
            }
            _ => return Ok(()),
        }
        g.rev += 1;
        self.save(&g)
    }

    /// Records that a liked song now lives at `path`, and saves if that
    /// changed anything. Returns whether it did.
    pub fn relocate(&self, sum: &str, path: &str) -> Result<bool, String> {
        let mut g = self.g();
        let Some(i) = g.favs.iter().position(|f| f.checksum == sum) else {
            return Ok(false);
        };
        if g.favs[i].path == path || path.is_empty() {
            return Ok(false);
        }
        g.favs[i].path = path.into();
        g.rev += 1;
        self.save(&g).map(|_| true)
    }

    fn save(&self, g: &Inner) -> Result<(), String> {
        let mut data = serde_json::to_vec_pretty(&g.favs).map_err(|e| e.to_string())?;
        data.push(b'\n');
        crate::util::write_atomic(&self.path, &data).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mozvox-fav-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        d.join("favorites.json")
    }

    #[test]
    fn like_unlike_and_persist() {
        let p = tmp("a");
        let s = Store::open(&p).unwrap();
        assert!(!s.has("abc"));
        s.set("abc", "/m/a.xm", true).unwrap();
        s.set("def", "/m/b.xm", true).unwrap();
        assert!(s.has("abc") && s.has("def"));
        s.set("abc", "/m/a.xm", false).unwrap();
        let s2 = Store::open(&p).unwrap();
        assert!(!s2.has("abc") && s2.has("def"));
        assert!(s.set("", "x", true).is_err());
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
    }

    #[test]
    fn relocate_updates_the_path() {
        let p = tmp("b");
        let s = Store::open(&p).unwrap();
        s.set("abc", "/old", true).unwrap();
        assert!(s.relocate("abc", "/new").unwrap());
        assert!(!s.relocate("abc", "/new").unwrap());
        assert_eq!(s.list()[0].path, "/new");
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
    }
}
