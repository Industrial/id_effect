//! # id_effect_wasm
//!
//! The browser executor for [`id_effect`] (ADR 0017): [`WasmExecutor`] runs fibers as tasks on
//! the JavaScript event loop (`wasm_bindgen_futures::spawn_local`), sleeps on `setTimeout`
//! (gloo-timers), and reads the clock from `performance.now()` (through
//! [`id_effect::time::Instant`]).
//!
//! Call [`install`] once at start-up, then `.await` [`Runtime::run`] on [`Runtime::global`]. A
//! browser thread cannot park, so the blocking edges (`Effect::block_on`) only settle effects that
//! need no fiber; anything else is a `BlockOnUnsupported` defect.
//!
//! ```rust,no_run
//! use std::time::Duration;
//! use id_effect::{Effect, Never, Runtime, sleep};
//!
//! id_effect_wasm::install().expect("installed once");
//! wasm_bindgen_futures::spawn_local(async {
//!   let eff: Effect<u32, Never> = sleep(Duration::from_millis(10)).map(|()| 42);
//!   let exit = Runtime::global().run(eff).await;
//!   assert_eq!(exit, id_effect::Exit::Success(42));
//! });
//! ```
//!
//! The same executor-agnostic conformance suite as the tokio executor's
//! (`id_effect::testing::conformance`: interruption, finalizers, `race`, `timeout`) runs on it in
//! headless Chromium and Firefox (`tests/conformance.rs`).
//!
//! On other targets the crate compiles, so a workspace build stays green, but the executor needs
//! a JavaScript event loop to run anything.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::sync::Arc;
use std::time::Duration;

use id_effect::time::Instant;
use id_effect::{AlreadyInstalled, BoxFuture, Executor, LocalBoxFuture, NotLocal, Runtime};
use send_wrapper::SendWrapper;

/// Runs fibers on the browser's event loop (see the [crate docs](crate)).
#[derive(Clone, Copy, Debug, Default)]
pub struct WasmExecutor;

impl Executor for WasmExecutor {
  fn spawn(&self, fut: BoxFuture<'static, ()>) {
    wasm_bindgen_futures::spawn_local(fut);
  }

  /// Always succeeds: every future runs on the one browser thread.
  fn spawn_local(&self, fut: LocalBoxFuture<'static, ()>) -> Result<(), NotLocal> {
    wasm_bindgen_futures::spawn_local(fut);
    Ok(())
  }

  /// Runs `f` inline: the browser has no thread to give it, so it blocks the event loop while it
  /// runs. Keep blocking work short, or move it to a Web Worker.
  fn spawn_blocking(&self, f: Box<dyn FnOnce() + Send>) {
    f();
  }

  fn sleep(&self, d: Duration) -> BoxFuture<'static, ()> {
    Box::pin(SendWrapper::new(gloo_timers::future::sleep(d)))
  }

  fn now(&self) -> Instant {
    Instant::now()
  }
}

/// A [`Runtime`] on a [`WasmExecutor`].
pub fn runtime() -> Runtime {
  Runtime::from_executor(Arc::new(WasmExecutor))
}

/// Installs a [`WasmExecutor`] runtime as id_effect's process-wide runtime, the one behind
/// [`Runtime::global`]. Call it once, at start-up.
///
/// # Errors
///
/// [`AlreadyInstalled`] if a runtime was installed before.
pub fn install() -> Result<(), AlreadyInstalled> {
  Runtime::install(runtime())
}
