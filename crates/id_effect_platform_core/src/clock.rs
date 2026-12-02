//! The [`Clock`] port: the monotonic and the wall clock, as a capability that tests can replace.
//!
//! [`SystemClock`] reads [`id_effect::time`], which is `std::time` on native and
//! `performance.now()` / `Date.now()` on wasm32 (ADR 0017 §2), so one implementation serves both
//! targets. A fiber's sleeps and timeouts use the executor's clock (`Executor::now`), not this
//! port; use it for timestamps and deadlines in your own code.

use std::sync::Arc;

use id_effect::time::{Instant, SystemTime};

/// Capability: the current time.
pub trait Clock: Send + Sync + 'static {
  /// The monotonic clock (for measuring elapsed time).
  fn now(&self) -> Instant;

  /// The wall clock (for timestamps).
  fn system_time(&self) -> SystemTime;
}

/// The host's clocks: [`Instant::now`] and [`SystemTime::now`] of [`id_effect::time`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
  #[inline]
  fn now(&self) -> Instant {
    Instant::now()
  }

  #[inline]
  fn system_time(&self) -> SystemTime {
    SystemTime::now()
  }
}

/// The [`Clock`] capability: a shared handle to the installed implementation.
#[derive(Clone)]
pub struct ClockService(pub Arc<dyn Clock>);

impl ClockService {
  /// Wrap `clock` as the capability.
  #[inline]
  pub fn new(clock: impl Clock) -> Self {
    Self(Arc::new(clock))
  }
}

impl std::ops::Deref for ClockService {
  type Target = dyn Clock;

  fn deref(&self) -> &Self::Target {
    &*self.0
  }
}

impl std::fmt::Debug for ClockService {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_tuple("ClockService").field(&"<dyn Clock>").finish()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use id_effect::time::UNIX_EPOCH;

  #[test]
  fn system_clock_is_monotonic_and_after_the_epoch() {
    let clock = ClockService::new(SystemClock);
    let a = clock.now();
    let b = clock.now();
    assert!(b >= a);
    assert!(clock.system_time() > UNIX_EPOCH);
    assert!(format!("{clock:?}").contains("ClockService"));
  }

  struct Fixed(SystemTime);

  impl Clock for Fixed {
    fn now(&self) -> Instant {
      Instant::now()
    }

    fn system_time(&self) -> SystemTime {
      self.0
    }
  }

  #[test]
  fn a_test_clock_replaces_the_wall_clock() {
    let clock = ClockService::new(Fixed(UNIX_EPOCH));
    assert_eq!(clock.system_time(), UNIX_EPOCH);
  }
}
