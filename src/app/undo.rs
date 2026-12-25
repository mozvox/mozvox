//! What Ctrl+Z takes back: changes to playlists (their songs, name, rules,
//! creation and deletion) and likes. Each change is kept as the state before
//! it, and undoing one makes the inverse change that redo takes.

use crate::playlist::Playlist;

/// A state to go back to.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// A playlist as it was; None if it did not exist.
    Playlist {
        id: String,
        before: Option<Playlist>,
    },
    /// Likes as they were: (checksum, path, liked).
    Likes(Vec<(String, String, bool)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// What was done, as "added 3 songs to “Mix”".
    pub what: String,
    pub change: Change,
}

const LIMIT: usize = 100;

#[derive(Default)]
pub struct Undo {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
}

impl Undo {
    /// Records a new change; what could be redone is gone.
    pub fn push(&mut self, e: Entry) {
        self.redo.clear();
        self.undo.push(e);
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
    }

    pub fn pop_undo(&mut self) -> Option<Entry> {
        self.undo.pop()
    }

    pub fn pop_redo(&mut self) -> Option<Entry> {
        self.redo.pop()
    }

    /// Keeps the inverse of an undone change, to redo it.
    pub fn keep_for_redo(&mut self, e: Entry) {
        self.redo.push(e);
    }

    /// Keeps the inverse of a redone change, to undo it again.
    pub fn keep_for_undo(&mut self, e: Entry) {
        self.undo.push(e);
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(what: &str) -> Entry {
        Entry {
            what: what.into(),
            change: Change::Likes(vec![]),
        }
    }

    #[test]
    fn a_new_change_drops_the_redo_stack() {
        let mut u = Undo::default();
        u.push(entry("a"));
        u.push(entry("b"));
        let b = u.pop_undo().unwrap();
        u.keep_for_redo(b);
        assert!(u.pop_redo().is_some());
        let b = entry("b");
        u.keep_for_redo(b);
        u.push(entry("c"));
        assert!(u.pop_redo().is_none());
        assert_eq!(u.pop_undo().unwrap().what, "c");
        assert_eq!(u.pop_undo().unwrap().what, "a");
        assert!(u.pop_undo().is_none());
    }

    #[test]
    fn the_history_is_limited() {
        let mut u = Undo::default();
        for i in 0..LIMIT + 5 {
            u.push(entry(&i.to_string()));
        }
        let mut n = 0;
        while u.pop_undo().is_some() {
            n += 1;
        }
        assert_eq!(n, LIMIT);
    }
}
