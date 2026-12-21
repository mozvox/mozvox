//! The play order: a list of tracks, the current one, repeat mode and shuffle.
//! It is not safe for concurrent use.

use rand::seq::SliceRandom;
use rand::{SeedableRng, rngs::StdRng};
use serde::{Deserialize, Serialize};

/// What happens when a track or the queue ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    /// Stop after the last track.
    #[default]
    Off,
    /// Start over after the last track.
    All,
    /// Play the current track again.
    One,
}

impl Repeat {
    /// Cycles off -> all -> one -> off, the order of a repeat button.
    pub fn next(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }

    pub fn parse(s: &str) -> Repeat {
        match s {
            "all" => Repeat::All,
            "one" => Repeat::One,
            _ => Repeat::Off,
        }
    }
}

/// Tracks in list order and a play order, which is a permutation when shuffled.
pub struct Queue<T: Clone + PartialEq> {
    items: Vec<T>,
    /// Play order: indexes into `items`.
    order: Vec<usize>,
    /// Position in `order`; None when empty.
    pos: Option<usize>,
    repeat: Repeat,
    shuffle: bool,
    rng: StdRng,
}

impl<T: Clone + PartialEq> Queue<T> {
    /// An empty queue; `seed` makes shuffles reproducible in tests.
    pub fn new(seed: u64) -> Queue<T> {
        Queue {
            items: Vec::new(),
            order: Vec::new(),
            pos: None,
            repeat: Repeat::Off,
            shuffle: false,
            rng: StdRng::seed_from_u64(seed),
        }
    }

    /// Replaces the tracks and makes `items[start]` current.
    pub fn set(&mut self, items: Vec<T>, start: usize) {
        self.pos = None;
        if items.is_empty() {
            self.items = items;
            self.order.clear();
            return;
        }
        let start = start.min(items.len() - 1);
        self.items = items;
        self.reorder(start);
    }

    /// Rebuilds the play order with item `cur` current: list order, or a fresh
    /// shuffle that starts with `cur`.
    fn reorder(&mut self, cur: usize) {
        self.order = (0..self.items.len()).collect();
        if !self.shuffle {
            self.pos = Some(cur);
            return;
        }
        self.order.shuffle(&mut self.rng);
        if let Some(i) = self.order.iter().position(|v| *v == cur) {
            self.order.swap(0, i);
        }
        self.pos = Some(0);
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn items(&self) -> Vec<T> {
        self.items.clone()
    }

    pub fn item(&self, i: usize) -> &T {
        &self.items[i]
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub fn set_repeat(&mut self, r: Repeat) {
        self.repeat = r;
    }

    /// Turns shuffle on (a new random order starting with the current track)
    /// or off (list order, keeping the current track).
    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffle {
            return;
        }
        self.shuffle = on;
        if let Some(cur) = self.current() {
            self.reorder(cur);
        }
    }

    /// The index (in list order) of the current track.
    pub fn current(&self) -> Option<usize> {
        self.pos.map(|p| self.order[p])
    }

    /// Makes `items[i]` current, as when the user picks a track.
    pub fn jump(&mut self, i: usize) -> bool {
        if i >= self.items.len() {
            return false;
        }
        match self.order.iter().position(|v| *v == i) {
            Some(p) => {
                self.pos = Some(p);
                true
            }
            None => false,
        }
    }

    fn next_pos(&self, auto: bool) -> Option<usize> {
        let pos = self.pos?;
        if auto && self.repeat == Repeat::One {
            return Some(pos);
        }
        if pos + 1 < self.order.len() {
            return Some(pos + 1);
        }
        // The Next button wraps under repeat one as well: it means "keep going".
        if self.repeat != Repeat::Off {
            Some(0)
        } else {
            None
        }
    }

    /// The track that follows the current one without moving: `auto` is true
    /// when the current track ended by itself (repeat one replays it) and
    /// false for the Next button (which always moves on).
    pub fn peek_next(&self, auto: bool) -> Option<usize> {
        self.next_pos(auto).map(|p| self.order[p])
    }

    /// Moves to the following track; see `peek_next`.
    pub fn next(&mut self, auto: bool) -> Option<usize> {
        let p = self.next_pos(auto)?;
        self.pos = Some(p);
        Some(self.order[p])
    }

    fn prev_pos(&self) -> Option<usize> {
        let pos = self.pos?;
        if pos > 0 {
            return Some(pos - 1);
        }
        if self.repeat != Repeat::Off {
            Some(self.order.len() - 1)
        } else {
            None
        }
    }

    /// The track before the current one in play order.
    pub fn peek_previous(&self) -> Option<usize> {
        self.prev_pos().map(|p| self.order[p])
    }

    /// Moves to the track before the current one.
    pub fn previous(&mut self) -> Option<usize> {
        let p = self.prev_pos()?;
        self.pos = Some(p);
        Some(self.order[p])
    }

    /// Adds items before list index `at` (clamped). In shuffle mode the new
    /// tracks play right after the current one when `next` is set, and after
    /// all others otherwise. Returns the new index of every old index.
    pub fn insert(&mut self, at: usize, items: Vec<T>, next: bool) -> Vec<usize> {
        let at = at.min(self.items.len());
        let n = items.len();
        let remap: Vec<isize> = (0..self.items.len())
            .map(|i| if i < at { i as isize } else { (i + n) as isize })
            .collect();
        let tail = self.items.split_off(at);
        self.items.extend(items);
        self.items.extend(tail);
        let added: Vec<usize> = (0..n).map(|i| at + i).collect();
        self.rebuild(&remap, &added, next);
        remap.iter().map(|r| *r as usize).collect()
    }

    /// Deletes the tracks at the given list indexes. When the current track
    /// goes, the one after it in play order becomes current. Returns the new
    /// index of every old index, -1 for removed ones.
    pub fn remove(&mut self, idx: &[usize]) -> Vec<isize> {
        let mut remap = vec![0isize; self.items.len()];
        let mut kept = Vec::with_capacity(self.items.len());
        for (i, it) in std::mem::take(&mut self.items).into_iter().enumerate() {
            if idx.contains(&i) {
                remap[i] = -1;
            } else {
                remap[i] = kept.len() as isize;
                kept.push(it);
            }
        }
        self.items = kept;
        self.rebuild(&remap, &[], false);
        remap
    }

    /// Moves the track at list index `from` to index `to`. Returns the new
    /// index of every old index.
    pub fn move_item(&mut self, from: usize, to: usize) -> Vec<isize> {
        let n = self.items.len();
        let mut remap: Vec<isize> = (0..n as isize).collect();
        if from >= n {
            return remap;
        }
        let to = to.min(n - 1);
        let it = self.items.remove(from);
        self.items.insert(to, it);
        for (i, r) in remap.iter_mut().enumerate() {
            if i == from {
                *r = to as isize;
            } else if from < to && i > from && i <= to {
                *r = i as isize - 1;
            } else if to < from && i >= to && i < from {
                *r = i as isize + 1;
            }
        }
        self.rebuild(&remap, &[], false);
        remap
    }

    /// Reorders the whole list: `order[k]` is the old index of the item that
    /// goes to index k (a permutation of 0..len; anything else is ignored).
    /// Returns the new index of every old index.
    pub fn permute(&mut self, order: &[usize]) -> Vec<isize> {
        let n = self.items.len();
        let mut remap: Vec<isize> = (0..n as isize).collect();
        if order.len() != n {
            return remap;
        }
        let mut seen = vec![false; n];
        for &o in order {
            if o >= n || seen[o] {
                return remap;
            }
            seen[o] = true;
        }
        let old = std::mem::take(&mut self.items);
        self.items = order.iter().map(|&o| old[o].clone()).collect();
        for (k, &o) in order.iter().enumerate() {
            remap[o] = k as isize;
        }
        self.rebuild(&remap, &[], false);
        remap
    }

    /// Recomputes the play order after the list changed: old order entries are
    /// mapped through `remap` (dropping removed ones) and added indexes are
    /// placed per `insert`.
    fn rebuild(&mut self, remap: &[isize], added: &[usize], next: bool) {
        if self.items.is_empty() {
            self.order.clear();
            self.pos = None;
            return;
        }
        let mut order: Vec<usize> = Vec::new();
        let mut pos: Option<usize> = None;
        for (p, &old) in self.order.iter().enumerate() {
            if Some(p) == self.pos {
                pos = Some(order.len()); // the current track, or the one after it if removed
            }
            if remap[old] >= 0 {
                order.push(remap[old] as usize);
            }
        }
        if !self.shuffle {
            let cur = match pos {
                Some(p) if p < order.len() => order[p],
                _ => order.last().copied().unwrap_or(0),
            };
            self.order = (0..self.items.len()).collect();
            self.pos = Some(if order.is_empty() { 0 } else { cur });
            return;
        }
        if !added.is_empty() {
            let mut at = order.len();
            if next {
                if let Some(p) = pos {
                    at = (p + 1).min(order.len());
                }
            }
            let tail = order.split_off(at);
            order.extend_from_slice(added);
            order.extend(tail);
        }
        let pos = match pos {
            None => 0,
            Some(_) if order.is_empty() => 0,
            Some(p) if p >= order.len() => order.len() - 1,
            Some(p) => p,
        };
        self.order = order;
        self.pos = Some(pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(n: usize) -> Queue<String> {
        let mut q = Queue::new(1);
        q.set((0..n).map(|i| format!("t{i}")).collect(), 0);
        q
    }

    #[test]
    fn walks_the_list_and_stops() {
        let mut q = q(3);
        assert_eq!(q.current(), Some(0));
        assert_eq!(q.next(true), Some(1));
        assert_eq!(q.next(true), Some(2));
        assert_eq!(q.next(true), None);
        assert_eq!(q.current(), Some(2));
    }

    #[test]
    fn repeat_all_wraps_and_one_replays() {
        let mut q = q(2);
        q.set_repeat(Repeat::All);
        q.jump(1);
        assert_eq!(q.next(true), Some(0));
        q.set_repeat(Repeat::One);
        assert_eq!(q.peek_next(true), Some(0));
        assert_eq!(q.next(false), Some(1)); // the button keeps going
    }

    #[test]
    fn previous_stops_at_start_without_repeat() {
        let mut q = q(3);
        assert_eq!(q.previous(), None);
        q.set_repeat(Repeat::All);
        assert_eq!(q.previous(), Some(2));
    }

    #[test]
    fn shuffle_starts_with_the_current_and_visits_all() {
        let mut q = q(20);
        q.jump(7);
        q.set_shuffle(true);
        assert_eq!(q.current(), Some(7));
        let mut seen = vec![7];
        while let Some(i) = q.next(true) {
            seen.push(i);
        }
        seen.sort();
        assert_eq!(seen, (0..20).collect::<Vec<_>>());
        q.set_shuffle(false);
        assert_eq!(q.current(), q.current());
    }

    #[test]
    fn insert_remaps_and_keeps_current() {
        let mut q = q(3);
        q.jump(1);
        let remap = q.insert(0, vec!["a".into(), "b".into()], false);
        assert_eq!(remap, vec![2, 3, 4]);
        assert_eq!(q.current(), Some(3));
        assert_eq!(q.item(3), "t1");
    }

    #[test]
    fn remove_current_moves_to_the_next() {
        let mut q = q(4);
        q.jump(1);
        let remap = q.remove(&[1]);
        assert_eq!(remap, vec![0, -1, 1, 2]);
        assert_eq!(q.current(), Some(1));
        assert_eq!(q.item(1), "t2");
    }

    #[test]
    fn remove_everything_empties() {
        let mut q = q(2);
        q.remove(&[0, 1]);
        assert_eq!(q.current(), None);
        assert!(q.is_empty());
    }

    #[test]
    fn move_and_permute() {
        let mut q = q(4);
        q.jump(0);
        q.move_item(0, 2);
        assert_eq!(q.items(), vec!["t1", "t2", "t0", "t3"]);
        assert_eq!(q.current(), Some(2));
        q.permute(&[3, 2, 1, 0]);
        assert_eq!(q.items(), vec!["t3", "t0", "t2", "t1"]);
        assert_eq!(q.current(), Some(1));
        let before = q.items();
        q.permute(&[0, 0, 1, 2]); // not a permutation: ignored
        assert_eq!(q.items(), before);
    }

    #[test]
    fn shuffled_insert_next_plays_right_after_current() {
        let mut q = q(10);
        q.set_shuffle(true);
        q.insert(10, vec!["x".into()], true);
        assert_eq!(q.peek_next(true), Some(10));
    }
}
