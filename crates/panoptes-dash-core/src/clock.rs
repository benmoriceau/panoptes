//! The one wall clock of the core crate.
//!
//! Everything that stamps or compares times in milliseconds since the Unix epoch reads it
//! through [`now_ms`], or through a [`Clock`] when tests need to fix the time.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// The current time in milliseconds since the Unix epoch.
///
/// A system clock set before 1970 reads as `0`; one beyond `u64::MAX` ms saturates.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// A source of the current time, injectable where tests need determinism.
pub trait Clock: Send + Sync + fmt::Debug {
    /// The current time in milliseconds since the Unix epoch.
    fn now_ms(&self) -> u64;
}

/// The real wall clock: [`now_ms`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        now_ms()
    }
}

/// A clock that always reads the same time, for tests and replays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedClock(pub u64);

impl Clock for FixedClock {
    fn now_ms(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_reads_a_time_after_2020() {
        // 2020-01-01T00:00:00Z: any real clock is past it.
        assert!(SystemClock.now_ms() > 1_577_836_800_000);
    }

    #[test]
    fn fixed_clock_reads_its_time() {
        let clock: &dyn Clock = &FixedClock(42);
        assert_eq!(clock.now_ms(), 42);
    }
}
