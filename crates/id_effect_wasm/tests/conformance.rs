//! The executor-agnostic conformance suite on `WasmExecutor`, in a real browser:
//! `cargo test -p id_effect_wasm --target wasm32-unknown-unknown` with `CHROMEDRIVER=chromedriver`
//! or `GECKODRIVER=geckodriver` (the runner is set in `.cargo/config.toml`).
#![cfg(target_arch = "wasm32")]

use std::time::Duration;

use id_effect::testing::conformance;
use id_effect::{AlreadyInstalled, Cause, Effect, Exit, Never, Runtime, sleep, succeed};
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen_test]
async fn sleep_waits_on_the_executor_clock() {
  assert_eq!(
    conformance::sleep_waits_on_the_executor_clock(&id_effect_wasm::runtime()).await,
    Ok(())
  );
}

#[wasm_bindgen_test]
async fn fork_and_join() {
  assert_eq!(
    conformance::fork_and_join(&id_effect_wasm::runtime()).await,
    Ok(())
  );
}

#[wasm_bindgen_test]
async fn interruption_runs_finalizers() {
  assert_eq!(
    conformance::interruption_runs_finalizers(&id_effect_wasm::runtime()).await,
    Ok(())
  );
}

#[wasm_bindgen_test]
async fn finalizers_run_after_success_and_failure() {
  assert_eq!(
    conformance::finalizers_run_after_success_and_failure(&id_effect_wasm::runtime()).await,
    Ok(())
  );
}

#[wasm_bindgen_test]
async fn race_interrupts_the_loser() {
  assert_eq!(
    conformance::race_interrupts_the_loser(&id_effect_wasm::runtime()).await,
    Ok(())
  );
}

#[wasm_bindgen_test]
async fn timeout_cuts_slow_effects_and_keeps_fast_ones() {
  assert_eq!(
    conformance::timeout_cuts_slow_effects_and_keeps_fast_ones(&id_effect_wasm::runtime()).await,
    Ok(())
  );
}

#[wasm_bindgen_test]
async fn install_sets_the_global_runtime_and_block_on_is_a_typed_defect() {
  // The tests of this binary share one wasm instance, so only this test installs.
  assert_eq!(id_effect_wasm::install(), Ok(()));
  assert_eq!(id_effect_wasm::install(), Err(AlreadyInstalled));
  let eff: Effect<u8, Never> = sleep(Duration::from_millis(5)).map(|()| 3);
  assert_eq!(Runtime::global().run(eff).await, Exit::Success(3));
  // A fiber-free effect still settles at the blocking edge; one that needs a fiber cannot.
  assert_eq!(succeed::<u8, Never, _>(1).block_on(), Exit::Success(1));
  match sleep::<Never, _>(Duration::from_millis(1)).block_on() {
    Exit::Failure(Cause::Die(d)) => assert!(d.message().contains("block_on"), "{d}"),
    other => panic!("expected a BlockOnUnsupported defect, got {other:?}"),
  }
}
