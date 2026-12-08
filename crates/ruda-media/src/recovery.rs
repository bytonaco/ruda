use std::collections::VecDeque;
use std::time::Duration;

/// Recreations a codec gets before its failure is final.
pub const RECOVERY_ATTEMPTS: usize = 3;
/// The window those attempts must fall in to count against each other.
pub const RECOVERY_WINDOW: Duration = Duration::from_secs(10);

/// How often an encoder or decoder may be recreated: up to
/// [`RECOVERY_ATTEMPTS`] in [`RECOVERY_WINDOW`]. Sans-IO: the caller
/// passes the time.
#[derive(Clone, Debug, Default)]
pub struct RecoveryBudget {
    attempts: VecDeque<Duration>,
}

impl RecoveryBudget {
    pub fn new() -> Self {
        Self::default()
    }

    /// Spends one attempt at `now`. False when the budget is used up: the
    /// failure is final.
    pub fn attempt(&mut self, now: Duration) -> bool {
        while self
            .attempts
            .front()
            .is_some_and(|at| now >= *at + RECOVERY_WINDOW)
        {
            self.attempts.pop_front();
        }
        if self.attempts.len() >= RECOVERY_ATTEMPTS {
            return false;
        }
        self.attempts.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn three_attempts_in_ten_seconds_then_final() {
        let mut b = RecoveryBudget::new();
        assert!(b.attempt(s(0)));
        assert!(b.attempt(s(3)));
        assert!(b.attempt(s(9)));
        assert!(!b.attempt(s(9)));
    }

    #[test]
    fn attempts_age_out_of_the_window() {
        let mut b = RecoveryBudget::new();
        for t in [0, 1, 2] {
            assert!(b.attempt(s(t)));
        }
        assert!(!b.attempt(s(9)));
        // The first attempt is 10 s old.
        assert!(b.attempt(s(10)));
        assert!(!b.attempt(s(10)));
    }
}
