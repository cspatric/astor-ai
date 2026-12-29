use std::time::{Duration, Instant};

use tokio::sync::Mutex;

/// An answer of somebody far away, kept for a while. Whoever asks meanwhile
/// waits for the same one.
pub struct Lately<T>(Mutex<Option<(Instant, Option<T>)>>);

const GOOD_FOR: Duration = Duration::from_mins(10);
/// A failure is remembered too, or each page would wait for it again.
const BAD_FOR: Duration = Duration::from_secs(20);

impl<T: Clone> Lately<T> {
    pub fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// `again` tells what to say when it has failed a moment ago.
    pub async fn get<E>(&self, ask: impl AsyncFnOnce() -> Result<T, E>, again: impl FnOnce() -> E) -> Result<T, E> {
        let mut known = self.0.lock().await;
        match &*known {
            Some((at, Some(value))) if at.elapsed() < GOOD_FOR => return Ok(value.clone()),
            Some((at, None)) if at.elapsed() < BAD_FOR => return Err(again()),
            _ => {}
        }
        let answer = ask().await;
        *known = Some((Instant::now(), answer.as_ref().ok().cloned()));
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn asks_once() {
        let good = Lately::new();
        for answer in [Ok(1), Err("not asked again")] {
            assert_eq!(good.get(async || answer, || "failed").await, Ok(1));
        }
        let bad = Lately::new();
        assert_eq!(bad.get(async || Err::<u8, _>("down"), || "failed").await, Err("down"));
        assert_eq!(bad.get(async || Ok(1), || "failed a moment ago").await, Err("failed a moment ago"));
    }
}
