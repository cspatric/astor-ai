//! Whose turn it is to search. An engine takes many questions in a row for those
//! of a robot, and stops answering. So each search goes to a few of them, the ones
//! that have been left alone the longest, and one that fails gets time to forget.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// How long an engine rests after it fails. It doubles each time that it fails
/// again, up to the longest.
const REST: Duration = Duration::from_mins(1);
const LONGEST_REST: Duration = Duration::from_mins(30);
/// When all of them rest, whoever asks still gets one of them to try, but not for
/// each of many questions at once.
const BREATH: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beat {
    Web,
    News,
}

pub struct Roster(Mutex<Vec<Engine>>);

struct Engine {
    name: String,
    beat: Beat,
    asked: Option<Instant>,
    /// In a row, up to now.
    failures: u32,
    rests_until: Option<Instant>,
}

impl Roster {
    pub fn new(engines: impl IntoIterator<Item = (String, Beat)>) -> Self {
        let engine = |(name, beat)| Engine { name, beat, asked: None, failures: 0, rests_until: None };
        Self(Mutex::new(engines.into_iter().map(engine).collect()))
    }

    pub fn is_empty(&self) -> bool {
        self.engines().is_empty()
    }

    /// Up to `most` engines whose turn it is, without those that were `passed` over.
    pub fn turn(&self, beat: Beat, most: usize, passed: &[String], now: Instant) -> Vec<String> {
        let mut engines = self.engines();
        let mut free: Vec<_> =
            engines.iter_mut().filter(|engine| engine.beat == beat && !passed.contains(&engine.name)).collect();
        if free.iter().any(|engine| engine.is_rested(now)) {
            free.retain(|engine| engine.is_rested(now));
            free.sort_by_key(|engine| engine.asked);
            free.truncate(most);
        } else {
            free.retain(|engine| engine.asked.is_none_or(|asked| now.duration_since(asked) >= BREATH));
            free.sort_by_key(|engine| engine.rests_until);
            free.truncate(1);
        }
        let take = |engine: &mut Engine| {
            engine.asked = Some(now);
            engine.name.clone()
        };
        free.into_iter().map(take).collect()
    }

    /// How it went for those that were asked, by the names of those that failed.
    pub fn note(&self, asked: &[String], failed: &HashMap<String, String>, now: Instant) {
        for engine in self.engines().iter_mut().filter(|engine| asked.contains(&engine.name)) {
            if failed.contains_key(&engine.name) {
                let rest = REST.saturating_mul(2_u32.saturating_pow(engine.failures)).min(LONGEST_REST);
                engine.failures += 1;
                engine.rests_until = Some(now + rest);
            } else {
                (engine.failures, engine.rests_until) = (0, None);
            }
        }
    }

    fn engines(&self) -> MutexGuard<'_, Vec<Engine>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Engine {
    fn is_rested(&self, now: Instant) -> bool {
        self.rests_until.is_none_or(|until| until <= now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn roster(web: &[&str]) -> Roster {
        let web = web.iter().map(|name| ((*name).to_owned(), Beat::Web));
        Roster::new(web.chain([("today".to_owned(), Beat::News)]))
    }

    fn failing(names: &[&str]) -> HashMap<String, String> {
        names.iter().map(|name| ((*name).to_owned(), "CAPTCHA".to_owned())).collect()
    }

    #[test]
    fn everybody_gets_a_turn_before_anybody_gets_another() {
        let (roster, start) = (roster(&["a", "b", "c", "d", "e"]), Instant::now());
        let turns: Vec<_> = (0..5).map(|n| roster.turn(Beat::Web, 2, &[], start + n * SECOND).join("")).collect();
        assert_eq!(turns, ["ab", "cd", "ea", "bc", "da"]);
        assert_eq!(roster.turn(Beat::News, 2, &[], start), ["today"]);
        assert_eq!(roster.turn(Beat::Web, 9, &["a".into(), "c".into()], start + 9 * SECOND).concat(), "ebd");
    }

    #[test]
    fn who_fails_rests_for_longer_each_time() {
        let (roster, start) = (roster(&["a", "b"]), Instant::now());
        let mut now = start;
        for rest in [60, 120, 240, 480, 960, 1800, 1800] {
            assert!(roster.turn(Beat::Web, 2, &[], now).contains(&"a".to_owned()));
            roster.note(&["a".into(), "b".into()], &failing(&["a"]), now);
            assert_eq!(roster.turn(Beat::Web, 2, &[], now + (rest - 1) * SECOND), ["b"]);
            now += rest * SECOND;
        }
        roster.note(&["a".into()], &failing(&[]), now);
        roster.note(&["a".into()], &failing(&["a"]), now);
        assert!(roster.turn(Beat::Web, 2, &[], now + 60 * SECOND).contains(&"a".to_owned()), "it had answered since");
    }

    #[test]
    fn when_all_of_them_rest_one_is_tried_now_and_then() {
        let (roster, start) = (roster(&["a", "b"]), Instant::now());
        let both = roster.turn(Beat::Web, 2, &[], start);
        roster.note(&both, &failing(&["a", "b"]), start);
        roster.note(&["a".into()], &failing(&["a"]), start);
        let turn = |seconds| roster.turn(Beat::Web, 2, &[], start + seconds * SECOND);
        assert_eq!((turn(5), turn(19)), (vec![], vec![]));
        assert_eq!(turn(20), ["b"], "the one that has less left to rest");
        assert_eq!((turn(21), turn(22)), (vec!["a".to_owned()], vec![]));
        assert_eq!(turn(60), ["b"], "it has rested");
    }
}
