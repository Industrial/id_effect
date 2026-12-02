//! [`WakeSignal`]: "something changed, look again" for pollers. It does not carry data, and it
//! does not replace polling: a poller waits on the signal *or* its poll interval, whichever comes
//! first, and polling stays the correctness backstop.
//!
//! The generation counter closes the race between a poll that found nothing and the wait that
//! follows it. Read [`generation`](WakeSignal::generation) before the poll, and
//! [`wait_since`](WakeSignal::wait_since) that generation after it. A notification that lands
//! in between completes the wait at once instead of being lost.
//!
//! ```
//! use id_effect::{Exit, HNil, WakeSignal};
//!
//! let signal = WakeSignal::new();
//! let seen = signal.generation();
//! signal.notify(); // between the poll and the wait
//! let waited = signal.wait_since::<HNil>(seen);
//! assert_eq!(waited.block_on(), Exit::Success(()));
//! ```

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::deferred::Deferred;
use crate::failure::Never;
use crate::kernel::{Effect, succeed};

/// A broadcast wake-up for pollers (see the [module docs](self)). Clones share the signal.
#[derive(Clone, Default)]
pub struct WakeSignal {
  inner: Arc<Mutex<WakeState>>,
}

#[derive(Default)]
struct WakeState {
  generation: u64,
  waiters: Deferred<(), Never>,
}

impl fmt::Debug for WakeSignal {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("WakeSignal")
      .field("generation", &self.generation())
      .finish()
  }
}

impl WakeSignal {
  /// A signal nobody waits on yet.
  pub fn new() -> Self {
    Self::default()
  }

  fn state(&self) -> MutexGuard<'_, WakeState> {
    self.inner.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// Wakes every current waiter and bumps the generation.
  pub fn notify(&self) {
    let woken = {
      let mut st = self.state();
      st.generation = st.generation.wrapping_add(1);
      std::mem::take(&mut st.waiters)
    };
    woken.try_succeed(());
  }

  /// How many notifications so far. Read it before the poll whose emptiness a later
  /// [`wait_since`](Self::wait_since) waits out.
  pub fn generation(&self) -> u64 {
    self.state().generation
  }

  /// Completes at the first notification after generation `seen`, at once if there was one
  /// already.
  pub fn wait_since<R: Send + Sync + 'static>(&self, seen: u64) -> Effect<(), Never, R> {
    let st = self.state();
    if st.generation != seen {
      return succeed(());
    }
    let waiters = st.waiters.clone();
    drop(st);
    waiters.wait()
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use super::*;
  use crate::{HNil, TestExecutor, sleep};

  #[test]
  fn a_wait_completes_on_the_next_notification_only() {
    let exec = TestExecutor::new();
    let signal = WakeSignal::new();
    let seen = signal.generation();
    let h = signal
      .wait_since::<HNil>(seen)
      .fork_root(Arc::new(exec.clone()));
    exec.run_until_stalled();
    assert!(!h.is_done());
    signal.notify();
    exec.run_until_stalled();
    assert!(h.is_done());
    assert_eq!(signal.generation(), seen + 1);
  }

  #[test]
  fn racing_the_poll_interval() {
    let exec = TestExecutor::new();
    let signal = WakeSignal::new();
    let quiet = sleep::<Never, HNil>(Duration::from_secs(10))
      .race(signal.wait_since(signal.generation()))
      .fork_root(Arc::new(exec.clone()));
    exec.advance(Duration::from_secs(10));
    assert!(quiet.is_done(), "the poll interval still ends the wait");
    let woken = sleep::<Never, HNil>(Duration::from_secs(10))
      .race(signal.wait_since(signal.generation()))
      .fork_root(Arc::new(exec.clone()));
    exec.run_until_stalled();
    signal.notify();
    exec.run_until_stalled();
    assert!(woken.is_done(), "a notification ends it early");
  }
}
