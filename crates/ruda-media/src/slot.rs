use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// How a slot has been used, for checking structural latency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotStats {
    pub puts: u64,
    pub takes: u64,
    /// Values overwritten before anyone took them.
    pub displaced: u64,
    /// Longest time a taken value sat in the slot.
    pub max_wait: Duration,
}

struct Inner<T> {
    value: Option<(T, Duration)>,
    closed: bool,
    stats: SlotStats,
}

/// A latest-wins single slot: the hand-off between pipeline threads.
/// A new value replaces an untaken one, so nothing ever queues. Times are
/// the pipeline clock, passed in so tests can use virtual time.
pub struct Slot<T> {
    inner: Mutex<Inner<T>>,
    ready: Condvar,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Slot<T> {
    pub fn new() -> Self {
        Slot {
            inner: Mutex::new(Inner {
                value: None,
                closed: false,
                stats: SlotStats::default(),
            }),
            ready: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner<T>> {
        // A panicking holder leaves only plain data behind.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stores `value`, returning the one it displaced.
    pub fn put(&self, value: T, now: Duration) -> Option<T> {
        let mut inner = self.lock();
        inner.stats.puts += 1;
        let old = inner.value.replace((value, now)).map(|(v, _)| v);
        if old.is_some() {
            inner.stats.displaced += 1;
        }
        self.ready.notify_one();
        old
    }

    pub fn take(&self, now: Duration) -> Option<T> {
        Self::take_locked(&mut self.lock(), now)
    }

    fn take_locked(inner: &mut Inner<T>, now: Duration) -> Option<T> {
        let (value, put_at) = inner.value.take()?;
        inner.stats.takes += 1;
        inner.stats.max_wait = inner.stats.max_wait.max(now.saturating_sub(put_at));
        Some(value)
    }

    /// Blocks until a value arrives, the slot closes or `timeout` passes.
    /// `now` reads the pipeline clock once a value is there.
    pub fn wait_take(&self, timeout: Duration, now: impl Fn() -> Duration) -> Option<T> {
        let inner = self.lock();
        let (mut inner, _) = self
            .ready
            .wait_timeout_while(inner, timeout, |i| i.value.is_none() && !i.closed)
            .unwrap_or_else(|e| e.into_inner());
        Self::take_locked(&mut inner, now())
    }

    /// Wakes every waiter; later puts are still accepted but nobody waits.
    pub fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    pub fn stats(&self) -> SlotStats {
        self.lock().stats
    }
}
