//! The process-wide runtime slot (ADR 0017 §1): `Runtime::install`, `Runtime::try_global`, and
//! what the blocking edges do with no runtime.
//!
//! Its own test binary, because the slot is per process. Run both halves:
//! `cargo test -p id_effect --test runtime_install` (default features, the lazy tokio runtime) and
//! `cargo test -p id_effect --test runtime_install --no-default-features` (no runtime at all).

use std::time::Duration;

use id_effect::{Exit, HNil, Runtime, sleep, succeed};

/// A fiber-free effect settles at the blocking edge with no runtime involved, in every build.
#[test]
fn a_fiber_free_effect_settles_without_a_runtime() {
  let exit = succeed::<u8, (), HNil>(6).map(|n| n + 1).block_on();
  assert_eq!(exit, Exit::Success(7));
}

#[cfg(feature = "tokio")]
mod with_tokio {
  use std::sync::Arc;

  use super::*;
  use id_effect::{AlreadyInstalled, TestExecutor};

  /// The lazy default starts on first use (0.13.0 behaviour), after which `install` is refused.
  #[test]
  fn the_lazy_default_runs_fibers_and_then_refuses_install() {
    let exit = sleep::<(), HNil>(Duration::from_millis(1))
      .map(|()| 3_u8)
      .block_on();
    assert_eq!(exit, Exit::Success(3));
    assert!(Runtime::try_global().is_ok());
    let other = Runtime::from_executor(Arc::new(TestExecutor::new()));
    assert_eq!(Runtime::install(other), Err(AlreadyInstalled));
  }
}

#[cfg(not(feature = "tokio"))]
mod without_tokio {
  use super::*;
  use id_effect::{Cause, NoRuntimeInstalled};

  /// No `tokio` feature and nothing installed: an effect that needs a fiber is a defect naming
  /// the installer, not a panic, and `global` reports the same through `try_global`.
  #[test]
  fn a_fiber_effect_without_a_runtime_is_a_no_runtime_installed_defect() {
    assert_eq!(Runtime::try_global().err(), Some(NoRuntimeInstalled));
    let exit = sleep::<(), HNil>(Duration::from_millis(1)).block_on();
    match exit {
      Exit::Failure(Cause::Die(d)) => {
        assert!(d.message().contains("id_effect_tokio::install()"), "{d}");
      }
      other => panic!("expected a NoRuntimeInstalled defect, got {other:?}"),
    }
  }
}
