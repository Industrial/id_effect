//! The executor-agnostic conformance suite on `WasmExecutor`, in a real browser:
//! `cargo test -p id_effect_wasm --target wasm32-unknown-unknown` with `CHROMEDRIVER=chromedriver`
//! or `GECKODRIVER=geckodriver` (the runner is set in `.cargo/config.toml`).
#![cfg(target_arch = "wasm32")]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use id_effect::testing::conformance;
use id_effect::{
  AlreadyInstalled, Cause, Effect, Executor, Exit, LocalEffect, Never, Runtime, sleep, succeed,
};
use id_effect_wasm::WasmExecutor;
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
async fn a_local_effect_runs_on_the_browser_thread_with_non_send_state() {
  // `spawn_local` always has a worker here: the one browser thread runs every fiber.
  let exec: Arc<dyn Executor> = Arc::new(WasmExecutor);
  let count = Rc::new(Cell::new(0_u8));
  let c2 = Rc::clone(&count);
  let local = LocalEffect::<(), Never>::sleep(Duration::from_millis(5)).map(move |()| {
    c2.set(c2.get() + 1);
    40
  });
  let send: Effect<u8, Never> = local.run_on_local(&exec).expect("a local worker");
  assert_eq!(
    id_effect_wasm::runtime().run(send.map(|n| n + 2)).await,
    Exit::Success(42)
  );
  assert_eq!(count.get(), 1);
}

#[wasm_bindgen_test]
async fn dropping_a_local_effect_interrupts_its_worker() {
  let exec: Arc<dyn Executor> = Arc::new(WasmExecutor);
  let finalized = Rc::new(Cell::new(false));
  let f2 = Rc::clone(&finalized);
  let local = LocalEffect::<(), Never>::sleep(Duration::from_secs(3600))
    .ensuring(LocalEffect::sync(move || f2.set(true)));
  let send = local.run_on_local(&exec).expect("a local worker");
  // Let the worker start and suspend on its timer, then drop the only handle to it.
  gloo_timers::future::sleep(Duration::from_millis(5)).await;
  assert!(!finalized.get());
  drop(send);
  for _ in 0..50 {
    if finalized.get() {
      break;
    }
    gloo_timers::future::sleep(Duration::from_millis(2)).await;
  }
  assert!(finalized.get(), "the interrupted worker ran its finalizer");
}

#[wasm_bindgen_test]
fn spawn_blocking_runs_the_closure_inline() {
  // No thread to hand it to: the closure has run by the time `spawn_blocking` returns.
  let ran = Arc::new(AtomicBool::new(false));
  let r2 = Arc::clone(&ran);
  WasmExecutor.spawn_blocking(Box::new(move || r2.store(true, Ordering::SeqCst)));
  assert!(ran.load(Ordering::SeqCst));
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
