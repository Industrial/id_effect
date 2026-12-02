//! `id_effect_tokio::install()` fills id_effect's process-wide runtime slot (ADR 0017 §1).
//! Its own test binary, because the slot is per process.

use std::time::Duration;

use id_effect::{Exit, HNil, Runtime, sleep};
use id_effect_tokio::{AlreadyInstalled, install};

#[test]
fn install_sets_the_global_runtime_once() {
  assert_eq!(install(), Ok(()));
  assert_eq!(install(), Err(AlreadyInstalled));
  assert!(format!("{:?}", Runtime::global()).contains("owns_tokio_runtime: true"));
  let exit = sleep::<(), HNil>(Duration::from_millis(1))
    .map(|()| 9_u8)
    .block_on();
  assert_eq!(exit, Exit::Success(9));
}
