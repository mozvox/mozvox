//! The songs the user liked, in the database's `favorite` table.
//!
//! A song is its content (see `trackid`), so liking survives moving or
//! renaming the file: `relocate` updates the path when the song is found
//! elsewhere.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::db::Db;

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
    sums: HashSet<String>,
    rev: u64,
}

/// Safe for concurrent use.
pub struct Store {
    db: Arc<Db>,
    inner: Mutex<Inner>,
}

impl Store {
    /// Loads the favorites from the database.
    pub fn open(db: Arc<Db>) -> Result<Store, String> {
        let favs: Vec<Favorite> = db.with(|c| {
            c.prepare("SELECT sum, date, path FROM favorite ORDER BY date DESC, sum")?
                .query_map([], |r| {
                    Ok(Favorite {
                        checksum: r.get(0)?,
                        date: r.get(1)?,
                        path: r.get(2)?,
                    })
                })?
                .collect()
        })?;
        let sums = favs.iter().map(|f| f.checksum.clone()).collect();
        Ok(Store {
            db,
            inner: Mutex::new(Inner { favs, sums, rev: 0 }),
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
        !sum.is_empty() && self.g().sums.contains(sum)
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
        let liked = g.sums.contains(sum);
        match (on, liked) {
            (true, false) => {
                let date = crate::util::unix_now();
                self.db.with(|c| {
                    c.execute(
                        "INSERT INTO favorite(sum, date, path) VALUES (?1, ?2, ?3)",
                        (sum, date, path),
                    )
                })?;
                g.favs.insert(
                    0,
                    Favorite {
                        checksum: sum.into(),
                        date,
                        path: path.into(),
                    },
                );
                g.sums.insert(sum.into());
            }
            (false, true) => {
                self.db
                    .with(|c| c.execute("DELETE FROM favorite WHERE sum = ?1", [sum]))?;
                g.favs.retain(|f| f.checksum != sum);
                g.sums.remove(sum);
            }
            _ => return Ok(()),
        }
        g.rev += 1;
        Ok(())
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
        self.db
            .with(|c| c.execute("UPDATE favorite SET path = ?2 WHERE sum = ?1", (sum, path)))?;
        g.favs[i].path = path.into();
        g.rev += 1;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_unlike_and_persist() {
        let db = Db::memory();
        let s = Store::open(db.clone()).unwrap();
        assert!(!s.has("abc"));
        s.set("abc", "/m/a.xm", true).unwrap();
        s.set("def", "/m/b.xm", true).unwrap();
        assert!(s.has("abc") && s.has("def"));
        s.set("abc", "/m/a.xm", false).unwrap();
        let s2 = Store::open(db).unwrap();
        assert!(!s2.has("abc") && s2.has("def"));
        assert!(s.set("", "x", true).is_err());
    }

    #[test]
    fn relocate_updates_the_path() {
        let db = Db::memory();
        let s = Store::open(db.clone()).unwrap();
        s.set("abc", "/old", true).unwrap();
        assert!(s.relocate("abc", "/new").unwrap());
        assert!(!s.relocate("abc", "/new").unwrap());
        assert_eq!(s.list()[0].path, "/new");
        assert_eq!(Store::open(db).unwrap().list()[0].path, "/new");
    }
}
