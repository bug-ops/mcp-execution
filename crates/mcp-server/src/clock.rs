//! Injectable clock abstraction for session expiry.
//!
//! Production code uses [`SystemClock`], a zero-cost wrapper around
//! [`Timestamp::now`](jiff::Timestamp::now). Tests can inject a fake clock to
//! deterministically exercise expiry boundaries instead of rewinding
//! [`PendingGeneration::expires_at`](crate::types::PendingGeneration::expires_at)
//! after construction.

use jiff::Timestamp;
use std::fmt::Debug;

/// Provides the current time for session expiry calculations.
///
/// Implementors must be [`Send`] + [`Sync`] so they can be shared across
/// async tasks via `Arc<dyn Clock>`.
///
/// # Examples
///
/// ```
/// use mcp_execution_server::clock::{Clock, SystemClock};
///
/// let clock = SystemClock;
/// assert!(clock.now().as_second() > 0);
/// ```
pub trait Clock: Send + Sync + Debug {
    /// Returns the current time.
    fn now(&self) -> Timestamp;
}

/// Real-time [`Clock`] backed by [`Timestamp::now`].
///
/// This is the default clock used in production.
///
/// # Examples
///
/// ```
/// use mcp_execution_server::clock::{Clock, SystemClock};
///
/// let clock = SystemClock;
/// assert!(clock.now().as_second() > 0);
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

#[cfg(test)]
pub use test_support::TestClock;

#[cfg(test)]
mod test_support {
    use super::Clock;
    use jiff::{SignedDuration, Timestamp};
    use std::sync::{Arc, Mutex};

    /// Fake clock for tests: holds a mutable timestamp that can be advanced
    /// or set directly, so expiry boundaries can be exercised deterministically
    /// without rewinding `expires_at` after construction.
    ///
    /// Cloning shares the underlying timestamp (`Arc<Mutex<_>>`), so a clone
    /// handed to a `StateManager` or `PendingGeneration` observes the same
    /// advances as the original.
    #[derive(Debug, Clone)]
    pub struct TestClock(Arc<Mutex<Timestamp>>);

    impl TestClock {
        /// Creates a fake clock fixed at `now`.
        #[must_use]
        pub fn new(now: Timestamp) -> Self {
            Self(Arc::new(Mutex::new(now)))
        }

        /// Sets the clock to an arbitrary point in time.
        ///
        /// # Panics
        ///
        /// Panics if the internal mutex is poisoned.
        pub fn set(&self, now: Timestamp) {
            *self.0.lock().unwrap() = now;
        }

        /// Advances the clock forward by `duration`.
        ///
        /// # Panics
        ///
        /// Panics if the internal mutex is poisoned.
        pub fn advance(&self, duration: SignedDuration) {
            let mut guard = self.0.lock().unwrap();
            *guard += duration;
        }
    }

    impl Clock for TestClock {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap()
        }
    }
}
