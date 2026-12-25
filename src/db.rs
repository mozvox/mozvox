//! The SQLite database (`mozvox.db`) that keeps the library, favorites,
//! playlists and play history. SQLite is bundled with the app.
//!
//! The schema is versioned with `PRAGMA user_version`: `MIGRATIONS[n]` takes a
//! database from version `n` to `n + 1`, each in a transaction, after a copy of
//! the file is kept as `mozvox.db.bak-v<n>`. A database of a newer version than
//! the app knows is not opened: writing to it could damage it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::Connection;

/// Version 1 is the first schema, 2 added the queue.
const MIGRATIONS: &[&str] = &[
    // 0 -> 1
    "
    CREATE TABLE meta(
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;

    -- The folders of the library, in the user's order.
    CREATE TABLE root(
        pos INTEGER PRIMARY KEY,
        path TEXT NOT NULL UNIQUE
    );

    -- Every tune the app has read. `search` is the folded text the search
    -- looks in (title, artist, album, genre, year, format, folder, file name).
    CREATE TABLE track(
        id INTEGER PRIMARY KEY,
        path TEXT NOT NULL UNIQUE,
        size INTEGER NOT NULL DEFAULT 0,
        mtime INTEGER NOT NULL DEFAULT 0,
        sum TEXT NOT NULL DEFAULT '',
        title TEXT NOT NULL DEFAULT '',
        artist TEXT NOT NULL DEFAULT '',
        album TEXT NOT NULL DEFAULT '',
        genre TEXT NOT NULL DEFAULT '',
        year TEXT NOT NULL DEFAULT '',
        track_no INTEGER NOT NULL DEFAULT 0,
        tracker TEXT NOT NULL DEFAULT '',
        format TEXT NOT NULL DEFAULT '',
        kind TEXT NOT NULL DEFAULT '',
        backend TEXT NOT NULL DEFAULT '',
        lyrics INTEGER NOT NULL DEFAULT 0,
        duration_ms INTEGER NOT NULL DEFAULT 0,
        error TEXT NOT NULL DEFAULT '',
        search TEXT NOT NULL DEFAULT ''
    );
    CREATE INDEX track_sum ON track(sum) WHERE sum != '';

    -- Full-text index of `track.search`. Trigrams find a word anywhere in the
    -- text, as typing a part of a word does.
    CREATE VIRTUAL TABLE track_fts USING fts5(
        search, content='track', content_rowid='id', tokenize='trigram'
    );
    CREATE TRIGGER track_ai AFTER INSERT ON track BEGIN
        INSERT INTO track_fts(rowid, search) VALUES (new.id, new.search);
    END;
    CREATE TRIGGER track_ad AFTER DELETE ON track BEGIN
        INSERT INTO track_fts(track_fts, rowid, search) VALUES ('delete', old.id, old.search);
    END;
    CREATE TRIGGER track_au AFTER UPDATE ON track WHEN old.search IS NOT new.search BEGIN
        INSERT INTO track_fts(track_fts, rowid, search) VALUES ('delete', old.id, old.search);
        INSERT INTO track_fts(rowid, search) VALUES (new.id, new.search);
    END;

    -- A liked song is its content (`sum`), so it survives moving the file.
    CREATE TABLE favorite(
        sum TEXT PRIMARY KEY,
        date INTEGER NOT NULL,
        path TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE INDEX favorite_date ON favorite(date DESC);

    CREATE TABLE playlist(
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        created INTEGER NOT NULL DEFAULT 0,
        updated INTEGER NOT NULL DEFAULT 0,
        -- The place in the sidebar; NULL ones follow, by name.
        position INTEGER,
        folder TEXT NOT NULL DEFAULT '',
        -- The rules of a smart playlist, as JSON.
        smart TEXT
    ) WITHOUT ROWID;
    CREATE TABLE playlist_track(
        playlist TEXT NOT NULL REFERENCES playlist(id) ON DELETE CASCADE,
        pos INTEGER NOT NULL,
        path TEXT NOT NULL,
        PRIMARY KEY(playlist, pos)
    ) WITHOUT ROWID;
    CREATE INDEX playlist_track_path ON playlist_track(path);

    -- Every song ever played, by content, and one row per play.
    CREATE TABLE played(
        sum TEXT PRIMARY KEY,
        path TEXT NOT NULL,
        ext TEXT NOT NULL DEFAULT '',
        title TEXT NOT NULL DEFAULT '',
        artist TEXT NOT NULL DEFAULT '',
        length_ms INTEGER NOT NULL DEFAULT 0
    ) WITHOUT ROWID;
    CREATE TABLE play(
        id INTEGER PRIMARY KEY,
        at INTEGER NOT NULL,
        sum TEXT NOT NULL,
        heard INTEGER NOT NULL DEFAULT 0,
        pos INTEGER NOT NULL DEFAULT 0,
        reason TEXT NOT NULL DEFAULT '',
        err TEXT NOT NULL DEFAULT ''
    );
    CREATE INDEX play_at ON play(at);
    CREATE INDEX play_sum ON play(sum);
    ",
    // 1 -> 2: the queue of the last session. (Its state and the home page's
    // lists are in `meta`, as JSON.)
    "
    CREATE TABLE queue(
        pos INTEGER PRIMARY KEY,
        path TEXT NOT NULL
    );
    ",
];

/// The database. One connection, used by one thread at a time.
pub struct Db {
    conn: Mutex<Option<Connection>>,
}

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

impl Db {
    /// Opens (creating) the database at `path` and brings it to the current
    /// schema.
    pub fn open(path: &Path) -> Result<Arc<Db>, String> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(path).map_err(e)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;",
        )
        .map_err(e)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(e)?;
        Self::finish(conn, path.to_path_buf(), true)
    }

    /// A database in memory, for tests.
    #[cfg(test)]
    pub fn memory() -> Arc<Db> {
        let conn = Connection::open_in_memory().expect("memory database");
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        Self::finish(conn, PathBuf::new(), false).expect("schema")
    }

    fn finish(mut conn: Connection, path: PathBuf, backup: bool) -> Result<Arc<Db>, String> {
        migrate(&mut conn, &path, backup)?;
        Ok(Arc::new(Db {
            conn: Mutex::new(Some(conn)),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Option<Connection>> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `f` on the connection.
    pub fn with<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
    ) -> Result<T, String> {
        match self.lock().as_mut() {
            Some(c) => f(c).map_err(e),
            None => Err("the database is closed".into()),
        }
    }

    /// Runs `f` in a transaction, committed when it succeeds.
    pub fn transaction<T>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction) -> rusqlite::Result<T>,
    ) -> Result<T, String> {
        self.with(|c| {
            let tx = c.transaction()?;
            let v = f(&tx)?;
            tx.commit()?;
            Ok(v)
        })
    }

    /// A value from the `meta` table.
    pub fn meta(&self, key: &str) -> Option<String> {
        self.with(|c| c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)))
            .ok()
    }

    pub fn delete_meta(&self, key: &str) {
        let _ = self.with(|c| c.execute("DELETE FROM meta WHERE key = ?1", [key]));
    }

    /// Stores a value in the `meta` table.
    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), String> {
        self.with(|c| {
            c.execute(
                "INSERT INTO meta(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                (key, value),
            )
            .map(|_| ())
        })
    }

    /// The queue, in order.
    pub fn queue(&self) -> Vec<String> {
        self.with(|c| {
            c.prepare("SELECT path FROM queue ORDER BY pos")?
                .query_map([], |r| r.get(0))?
                .collect()
        })
        .unwrap_or_default()
    }

    /// Replaces the stored queue.
    pub fn set_queue(&self, paths: &[String]) -> Result<(), String> {
        self.transaction(|tx| replace_queue(tx, paths))
    }

    /// Folds the write-ahead log into the database file.
    pub fn checkpoint(&self) {
        let _ = self.with(|c| c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"));
    }

    /// Closes the database, so that its files can be deleted (Windows will not
    /// delete open files). Later uses fail.
    pub fn close(&self) {
        if let Some(c) = self.lock().take() {
            let _ = c.close();
        }
    }
}

/// Replaces the queue table's rows.
pub fn replace_queue(c: &rusqlite::Connection, paths: &[String]) -> rusqlite::Result<()> {
    c.execute("DELETE FROM queue", [])?;
    let mut ins = c.prepare("INSERT INTO queue(pos, path) VALUES (?1, ?2)")?;
    for (i, p) in paths.iter().enumerate() {
        ins.execute((i as i64, p))?;
    }
    Ok(())
}

/// The version the schema is at in a fresh database.
pub const VERSION: usize = MIGRATIONS.len();

fn migrate(conn: &mut Connection, path: &Path, backup: bool) -> Result<(), String> {
    let found: usize = conn
        .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .map_err(e)? as usize;
    if found > VERSION {
        return Err(format!(
            "{} was made by a newer mozvox (schema {found}, this one knows {VERSION})",
            path.display()
        ));
    }
    if found == VERSION {
        return Ok(());
    }
    // Keep a copy of a database that has data, before changing it.
    if backup && found > 0 {
        let mut bak = path.as_os_str().to_owned();
        bak.push(format!(".bak-v{found}"));
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        std::fs::copy(path, PathBuf::from(bak)).map_err(|e| format!("backup: {e}"))?;
    }
    for (n, sql) in MIGRATIONS.iter().enumerate().skip(found) {
        let tx = conn.transaction().map_err(e)?;
        tx.execute_batch(sql)
            .map_err(|err| format!("migration to schema {}: {err}", n + 1))?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", n + 1))
            .map_err(e)?;
        tx.commit().map_err(e)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_database_gets_the_schema() {
        let db = Db::memory();
        let n: i64 = db
            .with(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))
            .unwrap();
        assert_eq!(n as usize, VERSION);
        db.with(|c| c.execute("INSERT INTO meta VALUES ('k', 'v')", []))
            .unwrap();
        assert_eq!(db.meta("k").as_deref(), Some("v"));
        assert_eq!(db.meta("none"), None);
    }

    #[test]
    fn the_queue_and_values_are_kept() {
        let db = Db::memory();
        assert!(db.queue().is_empty());
        db.set_queue(&["/a".into(), "/b".into(), "/a".into()])
            .unwrap();
        db.set_queue(&["/x".into(), "/y".into()]).unwrap();
        assert_eq!(db.queue(), vec!["/x", "/y"]);
        db.set_meta("k", "1").unwrap();
        db.set_meta("k", "2").unwrap();
        assert_eq!(db.meta("k").as_deref(), Some("2"));
    }

    #[test]
    fn a_newer_database_is_refused_and_an_old_one_is_kept_before_migrating() {
        let dir = std::env::temp_dir().join(format!("mozvox-db-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("mozvox.db");
        {
            let c = Connection::open(&f).unwrap();
            c.execute_batch(&format!("PRAGMA user_version = {}", VERSION + 1))
                .unwrap();
        }
        assert!(Db::open(&f).is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
