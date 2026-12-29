use std::{
    collections::VecDeque,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

/// Remembers what was seen lately, for a while and up to a size in bytes.
pub struct Recent<T> {
    entries: Mutex<VecDeque<Entry<T>>>,
    lasts: Duration,
    room: usize,
}

struct Entry<T> {
    key: String,
    since: Instant,
    size: usize,
    value: T,
}

impl<T: Clone> Recent<T> {
    pub fn new(lasts: Duration, room: usize) -> Self {
        Self { entries: Mutex::default(), lasts, room }
    }

    pub fn get(&self, key: &str) -> Option<T> {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.iter().find(|entry| entry.key == key && entry.since.elapsed() < self.lasts).map(|e| e.value.clone())
    }

    pub fn keep(&self, key: String, size: usize, value: T) {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|entry| entry.key != key && entry.since.elapsed() < self.lasts);
        // So that many small ones have a limit too.
        let size = size + key.len() + size_of::<Entry<T>>();
        entries.push_back(Entry { key, since: Instant::now(), size, value });
        while entries.iter().map(|entry| entry.size).sum::<usize>() > self.room {
            entries.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn the_oldest_makes_room_for_the_newest() {
        let recent = Recent::new(HOUR, 1000);
        for key in ["a", "b", "c"] {
            recent.keep(key.into(), 600, key);
        }
        assert_eq!((recent.get("a"), recent.get("b"), recent.get("c")), (None, None, Some("c")));
    }

    #[test]
    fn what_does_not_fit_is_not_kept() {
        let recent = Recent::new(HOUR, 1000);
        recent.keep("small".into(), 100, 1);
        recent.keep("huge".into(), 5000, 2);
        assert_eq!((recent.get("small"), recent.get("huge")), (None, None));
    }

    #[test]
    fn the_same_key_is_kept_once_and_not_forever() {
        let recent = Recent::new(HOUR, 1000);
        recent.keep("a".into(), 400, 1);
        recent.keep("a".into(), 400, 2);
        assert_eq!((recent.get("a"), recent.entries.lock().unwrap().len()), (Some(2), 1));

        let forgetful = Recent::new(Duration::ZERO, 1000);
        forgetful.keep("a".into(), 1, 1);
        assert_eq!(forgetful.get("a"), None);
    }
}
