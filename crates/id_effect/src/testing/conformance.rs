//! The executor-agnostic conformance suite (ADR 0017, e4): what every [`Executor`] must do the
//! same way, checked through a [`Runtime`] built on it.
//!
//! Each check is an `async fn` over a runtime that returns `Err(reason)` when the executor
//! misbehaves, so the same suite runs under `#[tokio::test]` on native (`TokioExecutor`) and
//! under `wasm-bindgen-test` in a browser (`id_effect_wasm::WasmExecutor`). [`run_all`] runs them
//! in order and reports each by name. The checks use short real-time sleeps (tens of
//! milliseconds), so a [`TestExecutor`](crate::TestExecutor), whose clock only moves when the
//! test advances it, is not a target.
//!
//! Covered: sleeping on the executor clock, fork and join, interruption running finalizers,
//! finalizers after success and failure, `race` interrupting its loser, and `timeout`.
//!
//! [`Executor`]: crate::Executor

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::failure::{Cause, Exit};
use crate::kernel::{Effect, fail, sleep, succeed, sync};
use crate::runtime::Runtime;

/// What a check reports: `Ok(())`, or why the executor does not conform.
pub type CheckResult = Result<(), String>;

/// A long sleep that the checks expect to be cut short.
const FOREVER: Duration = Duration::from_secs(3600);

fn expect<T: std::fmt::Debug + PartialEq>(what: &str, got: T, want: T) -> CheckResult {
  if got == want {
    Ok(())
  } else {
    Err(format!("{what}: got {got:?}, want {want:?}"))
  }
}

fn set(flag: &Arc<AtomicBool>) -> Effect<(), crate::Never> {
  let flag = Arc::clone(flag);
  sync(move || flag.store(true, Ordering::SeqCst))
}

/// A sleep completes, and no earlier than asked on the executor clock.
pub async fn sleep_waits_on_the_executor_clock(rt: &Runtime) -> CheckResult {
  let start = rt.executor().now();
  let exit = rt
    .run(sleep::<crate::Never, _>(Duration::from_millis(20)).map(|()| 1_u8))
    .await;
  expect("sleep exit", exit, Exit::Success(1))?;
  let elapsed = rt.executor().now().duration_since(start);
  if elapsed < Duration::from_millis(20) {
    return Err(format!("a 20 ms sleep returned after {elapsed:?}"));
  }
  Ok(())
}

/// A forked fiber runs concurrently and its result is joined.
pub async fn fork_and_join(rt: &Runtime) -> CheckResult {
  let eff: Effect<u32, crate::Never> = sleep(Duration::from_millis(5))
    .map(|()| 21_u32)
    .fork()
    .flat_map(|h| h.join())
    .map(|n| n * 2);
  expect("fork/join", rt.run(eff).await, Exit::Success(42))
}

/// Interrupting a sleeping fiber ends it with `Cause::Interrupt` after its finalizer has run.
pub async fn interruption_runs_finalizers(rt: &Runtime) -> CheckResult {
  let finalized = Arc::new(AtomicBool::new(false));
  let child: Effect<(), crate::Never> = sleep(FOREVER).ensuring(set(&finalized));
  let eff: Effect<Exit<(), crate::Never>, crate::Never> = child
    .fork()
    .flat_map(|h| sleep(Duration::from_millis(10)).flat_map(move |()| h.interrupt()));
  match rt.run(eff).await {
    Exit::Success(Exit::Failure(Cause::Interrupt(_))) => {}
    other => return Err(format!("interrupted fiber: got {other:?}")),
  }
  expect(
    "finalizer ran before interrupt returned",
    finalized.load(Ordering::SeqCst),
    true,
  )
}

/// Finalizers run once, after the body, on success and on failure alike.
pub async fn finalizers_run_after_success_and_failure(rt: &Runtime) -> CheckResult {
  let log = Arc::new(Mutex::new(Vec::new()));
  let push = |l: &Arc<Mutex<Vec<&'static str>>>, s: &'static str| {
    let l = Arc::clone(l);
    sync(move || l.lock().unwrap_or_else(|e| e.into_inner()).push(s))
  };
  let ok: Effect<(), crate::Never> = sleep(Duration::from_millis(2))
    .flat_map({
      let p = push(&log, "body");
      move |()| p
    })
    .ensuring(push(&log, "finalizer"));
  expect("success exit", rt.run(ok).await, Exit::Success(()))?;
  let failing: Effect<(), &'static str> = sleep(Duration::from_millis(2))
    .flat_map(|()| fail("boom"))
    .ensuring(push(&log, "finalizer after failure"));
  expect(
    "failure exit",
    rt.run(failing).await,
    Exit::Failure(Cause::Fail("boom")),
  )?;
  let log = log.lock().unwrap_or_else(|e| e.into_inner()).clone();
  expect(
    "finalizer order",
    log,
    vec!["body", "finalizer", "finalizer after failure"],
  )
}

/// `race`: the first success wins, and the loser is interrupted and its finalizer has run by the
/// time the race returns.
pub async fn race_interrupts_the_loser(rt: &Runtime) -> CheckResult {
  let loser_finalized = Arc::new(AtomicBool::new(false));
  let slow: Effect<&'static str, crate::Never> = sleep(FOREVER)
    .map(|()| "slow")
    .ensuring(set(&loser_finalized));
  let fast: Effect<&'static str, crate::Never> = sleep(Duration::from_millis(10)).map(|()| "fast");
  expect(
    "race winner",
    rt.run(slow.race(fast)).await,
    Exit::Success("fast"),
  )?;
  expect(
    "loser finalized",
    loser_finalized.load(Ordering::SeqCst),
    true,
  )
}

/// `timeout`: `None` once the deadline passes (the effect interrupted), `Some` when it finishes
/// first.
pub async fn timeout_cuts_slow_effects_and_keeps_fast_ones(rt: &Runtime) -> CheckResult {
  let runs = Arc::new(AtomicUsize::new(0));
  let slow: Effect<u8, crate::Never> = sleep(FOREVER).map(|()| 1);
  let start = rt.executor().now();
  expect(
    "timed out",
    rt.run(slow.timeout(Duration::from_millis(20))).await,
    Exit::Success(None),
  )?;
  let elapsed = rt.executor().now().duration_since(start);
  if elapsed > Duration::from_secs(5) {
    return Err(format!("a 20 ms timeout returned after {elapsed:?}"));
  }
  let counted = Arc::clone(&runs);
  let fast: Effect<u8, crate::Never> = sleep(Duration::from_millis(2)).flat_map(move |()| {
    counted.fetch_add(1, Ordering::SeqCst);
    succeed(7)
  });
  expect(
    "in time",
    rt.run(fast.timeout(Duration::from_secs(10))).await,
    Exit::Success(Some(7)),
  )?;
  expect("fast effect ran once", runs.load(Ordering::SeqCst), 1)
}

/// Every check, by name, in order.
pub async fn run_all(rt: &Runtime) -> Vec<(&'static str, CheckResult)> {
  vec![
    (
      "sleep_waits_on_the_executor_clock",
      sleep_waits_on_the_executor_clock(rt).await,
    ),
    ("fork_and_join", fork_and_join(rt).await),
    (
      "interruption_runs_finalizers",
      interruption_runs_finalizers(rt).await,
    ),
    (
      "finalizers_run_after_success_and_failure",
      finalizers_run_after_success_and_failure(rt).await,
    ),
    (
      "race_interrupts_the_loser",
      race_interrupts_the_loser(rt).await,
    ),
    (
      "timeout_cuts_slow_effects_and_keeps_fast_ones",
      timeout_cuts_slow_effects_and_keeps_fast_ones(rt).await,
    ),
  ]
}

/// [`run_all`], failing with every non-conforming check listed.
pub async fn assert_conforms(rt: &Runtime) {
  let failures: Vec<String> = run_all(rt)
    .await
    .into_iter()
    .filter_map(|(name, r)| r.err().map(|e| format!("{name}: {e}")))
    .collect();
  assert!(
    failures.is_empty(),
    "executor does not conform:\n{}",
    failures.join("\n")
  );
}
