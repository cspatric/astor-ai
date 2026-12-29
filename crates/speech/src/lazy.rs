use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::bail;

/// Something that takes a lot of memory: loaded when first needed, and let go
/// when nobody has used it for a while.
pub struct Lazy<T> {
    load: Box<dyn Fn() -> anyhow::Result<T> + Send + Sync>,
    kept: Mutex<Option<(Arc<T>, Instant)>>,
    /// When it could not be loaded the last time, and why.
    failed: Mutex<Option<(Instant, String)>>,
}

impl<T> Lazy<T> {
    pub fn new(load: impl Fn() -> anyhow::Result<T> + Send + Sync + 'static) -> Self {
        Self { load: Box::new(load), kept: Mutex::new(None), failed: Mutex::new(None) }
    }

    /// Blocks while loading. Whoever asks meanwhile waits for the same copy, or
    /// for the same failure.
    pub fn get(&self) -> anyhow::Result<Arc<T>> {
        let asked = Instant::now();
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let value = match kept.take() {
            Some((value, _)) => value,
            None => Arc::new(self.load_since(asked)?),
        };
        *kept = Some((value.clone(), Instant::now()));
        Ok(value)
    }

    fn load_since(&self, asked: Instant) -> anyhow::Result<T> {
        let mut failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((when, reason)) = &*failed
            && *when > asked
        {
            bail!("{reason}");
        }
        (self.load)().inspect_err(|error| *failed = Some((Instant::now(), format!("{error:#}"))))
    }

    /// Whether it is in memory, or about to be.
    pub fn is_here(&self) -> bool {
        self.kept.try_lock().map_or(true, |kept| kept.is_some())
    }

    /// Forgets this one, which stopped working, unless there is already another.
    pub fn let_go(&self, value: &Arc<T>) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.as_ref().is_some_and(|(kept, _)| Arc::ptr_eq(kept, value)) {
            *kept = None;
        }
    }

    /// Frees the memory if it has not been needed for this long.
    pub fn rest(&self, idle: Duration) {
        // Taken: someone is loading it right now.
        let Ok(mut kept) = self.kept.try_lock() else { return };
        if let Some((value, used)) = kept.as_mut() {
            if Arc::strong_count(value) > 1 {
                *used = Instant::now();
            } else if used.elapsed() >= idle {
                *kept = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        thread,
    };

    use super::*;

    #[test]
    fn loads_once_and_lets_go_only_when_unused() {
        let loads = Arc::new(AtomicUsize::new(0));
        let counter = loads.clone();
        let lazy = Lazy::new(move || Ok(counter.fetch_add(1, Ordering::Relaxed)));

        let held = lazy.get().unwrap();
        lazy.get().unwrap();
        lazy.rest(Duration::ZERO);
        lazy.get().unwrap();
        assert_eq!(loads.load(Ordering::Relaxed), 1);

        drop(held);
        lazy.rest(Duration::from_secs(60));
        lazy.get().unwrap();
        assert_eq!(loads.load(Ordering::Relaxed), 1);

        lazy.rest(Duration::ZERO);
        lazy.get().unwrap();
        assert_eq!(loads.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn what_stopped_working_is_loaded_again() {
        let lazy = Lazy::new(|| Ok(()));
        let broken = lazy.get().unwrap();
        lazy.let_go(&broken);
        let another = lazy.get().unwrap();
        assert!(!Arc::ptr_eq(&broken, &another));
        lazy.let_go(&broken);
        assert!(Arc::ptr_eq(&another, &lazy.get().unwrap()));
    }

    #[test]
    fn a_failure_is_for_everyone_who_was_waiting() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let lazy = Lazy::<()>::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            thread::sleep(Duration::from_millis(300));
            anyhow::bail!("no room")
        });
        thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| assert_eq!(lazy.get().unwrap_err().to_string(), "no room"));
            }
        });
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_failure_is_tried_again() {
        let attempts = AtomicUsize::new(0);
        let lazy = Lazy::new(move || {
            anyhow::ensure!(attempts.fetch_add(1, Ordering::Relaxed) > 0, "not yet");
            Ok(())
        });
        assert!(lazy.get().is_err());
        assert!(lazy.get().is_ok());
    }
}
