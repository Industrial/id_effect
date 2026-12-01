//! `Runtime` (an executor, optionally owning its tokio runtime) and its run edges: `run` (async),
//! `try_block_on` / `block_on` (park the calling thread on a real waker), `block_on_future`, and
//! `BlockOnInAsync`.
//!
//! # The process-wide runtime
//!
//! [`Runtime::global`] is the runtime behind [`Effect::block_on`](crate::Effect::block_on). It is
//! whatever [`Runtime::install`] put in the process-wide slot. With the slot empty (ADR 0017 §1):
//!
//! - native with the `tokio` feature (a default feature): the default tokio runtime
//!   ([`Runtime::new`]) starts on first use, as in 0.13.0;
//! - native without it: there is no runtime, and a blocking edge that needs one returns a
//!   [`NoRuntimeInstalled`] defect (install one with `id_effect_tokio::install()` or
//!   [`Runtime::install`]);
//! - wasm32: a browser thread cannot park, so a blocking edge that needs a fiber returns a
//!   [`BlockOnUnsupported`] defect; `.await` [`Runtime::run`] on the runtime that
//!   `id_effect_wasm::install()` installs.
//!
//! In every case an effect that settles without a fiber (`succeed`, `sync`, `map`/`flat_map`
//! chains over them) still completes at the blocking edge, with no runtime at all.
//!
//! # The blocking edge
//!
//! The root fiber of a blocking run is driven **on the calling thread**: the edge polls the
//! effect's runloop with a [`Waker`] built from [`std::task::Wake`] over [`Thread::unpark`], and
//! parks the thread between wake-ups. A sleeping or suspended effect costs no CPU (no busy poll
//! and no yield spin, unlike the 0.6 run edge).
//!
//! Parking an executor thread can deadlock (the `request_resolver.rs:102` bug class), so the
//! blocking edges refuse to run inside an async context and return [`BlockOnInAsync`] instead.
//! "Async context" is detected conservatively: inside a tokio task **or** anywhere a tokio
//! runtime context is entered (`#[tokio::main]`/`#[tokio::test]` bodies, `Runtime::enter` guards,
//! and tokio's blocking-pool threads). From those places, `.await` [`Runtime::run`] instead (on a
//! blocking-pool thread: `Handle::block_on(rt.run(eff))`).
//!
//! # Children
//!
//! The edges run the root on a fresh root [`FiberContext`] through
//! [`Effect::run_fiber`](crate::Effect::run_fiber): when the root's own program finishes,
//! its live children are interrupted and awaited before the exit is returned (structured
//! concurrency). [`Runtime::fork`] starts a daemon root fiber and returns its handle.

use std::fmt;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use crate::capability::HNil;
use crate::failure::{Cause, Defect, Exit};
use crate::kernel::{
  Effect, Node, cause_from_panic, hnil_env, settle_instr, to_exit, unerase_exit,
};
#[cfg(all(feature = "tokio", not(target_family = "wasm")))]
use crate::runtime::TokioExecutor;
use crate::runtime::{Executor, FiberContext, FiberHandle};

/// A blocking edge (`try_block_on`, `block_on_future`) was called inside an async context, where
/// parking the thread could block an executor thread and deadlock. Use `Runtime::run(..).await`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockOnInAsync;

/// No process-wide runtime is installed, and none can start by itself: this build has no
/// `tokio` feature (see [`Runtime::global`]). Reported as a defect by the blocking edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRuntimeInstalled;

impl fmt::Display for NoRuntimeInstalled {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(
      "id_effect: no runtime installed; call `id_effect_tokio::install()` (or \
       `Runtime::install(..)`) at the program edge, or enable id_effect's `tokio` feature",
    )
  }
}

impl std::error::Error for NoRuntimeInstalled {}

/// A blocking edge needed a fiber on a target whose threads cannot park (wasm32): `.await`
/// [`Runtime::run`] instead. Reported as a defect by the blocking edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockOnUnsupported;

impl fmt::Display for BlockOnUnsupported {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(
      "id_effect: block_on cannot run a fiber on this target (a wasm32 thread cannot park); \
       use `Runtime::run(..).await` on the runtime `id_effect_wasm::install()` installs",
    )
  }
}

impl std::error::Error for BlockOnUnsupported {}

/// [`Runtime::install`] was called after the process-wide runtime was already set (by an earlier
/// `install`, or by the `tokio` feature's lazy default on first use of [`Runtime::global`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlreadyInstalled;

impl fmt::Display for AlreadyInstalled {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(
      "id_effect: a process-wide runtime is already installed; install once, at the program \
       edge, before the first blocking edge",
    )
  }
}

impl std::error::Error for AlreadyInstalled {}

/// The process-wide runtime slot behind [`Runtime::global`] and [`Runtime::install`].
static GLOBAL: OnceLock<Runtime> = OnceLock::new();

/// The defect a blocking edge reports when it needs a fiber and no runtime can run one.
fn no_runtime_defect<A, E>(why: impl fmt::Display) -> Exit<A, E> {
  Exit::Failure(Cause::Die(Defect::new(why.to_string())))
}

impl fmt::Display for BlockOnInAsync {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(
      "id_effect: block_on called inside an async context (tokio task or runtime context); \
       use `Runtime::run(..).await` instead",
    )
  }
}

impl std::error::Error for BlockOnInAsync {}

/// Wakes a parked thread.
struct Park(Thread);

impl Wake for Park {
  fn wake(self: Arc<Self>) {
    self.0.unpark();
  }

  fn wake_by_ref(self: &Arc<Self>) {
    self.0.unpark();
  }
}

/// `true` inside a tokio task or an entered tokio runtime context (see the module docs).
///
/// Without the `tokio` backend this crate cannot see a tokio context, so it reports `false`; a
/// program that runs tokio through another crate should `.await` [`Runtime::run`] there anyway.
pub(crate) fn in_async_context() -> bool {
  #[cfg(all(feature = "tokio", not(target_family = "wasm")))]
  {
    ::tokio::task::try_id().is_some() || ::tokio::runtime::Handle::try_current().is_ok()
  }
  #[cfg(not(all(feature = "tokio", not(target_family = "wasm"))))]
  {
    false
  }
}

/// Polls `fut` on the calling thread, parking between wake-ups (a real waker, no spin).
///
/// A spurious unpark only causes one extra poll. Callers check [`in_async_context`] first.
pub(crate) fn park_on<F: Future>(fut: F) -> F::Output {
  let waker = Waker::from(Arc::new(Park(thread::current())));
  let mut cx = Context::from_waker(&waker);
  let mut fut = std::pin::pin!(fut);
  loop {
    if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
      return v;
    }
    thread::park();
  }
}

/// Settles the fiber-free prefix of an effect without a fiber, runloop or executor (`Pure`, `Sync`
/// closures, and `map`/`flat_map`/`Fold` frames over them: see `settle_instr`); returns the rest
/// of the program once it reaches a step that needs a fiber.
///
/// A panic in a step becomes `Die` (as in the runloop).
fn settle<A, E>(eff: Effect<A, E, HNil>) -> Result<Exit<A, E>, Effect<A, E, HNil>>
where
  A: Send + 'static,
  E: Send + 'static,
{
  let mut node = match eff.node {
    Node::Pure(r) => return Ok(to_exit(r)),
    node => node,
  };
  let out = catch_unwind(AssertUnwindSafe(move || {
    loop {
      match node {
        Node::Pure(r) => return Ok(r),
        Node::Sync(f, _) => node = f(&HNil).node,
        Node::Op(i) => return Err(i),
      }
    }
  }));
  let instr = match out {
    Ok(Ok(r)) => return Ok(to_exit(r)),
    Ok(Err(i)) => i,
    Err(payload) => return Ok(Exit::Failure(cause_from_panic(payload))),
  };
  match settle_instr(instr, hnil_env()) {
    Ok(exit) => Ok(to_exit(unerase_exit::<A, E>(exit))),
    Err(rest) => Err(Effect::from_instr(rest)),
  }
}

/// Runs `eff` as a root fiber on `exec`, on the polling task (no task is spawned).
fn drive_root<A, E>(
  exec: Arc<dyn Executor>,
  eff: Effect<A, E, HNil>,
) -> impl Future<Output = Exit<A, E>> + Send + 'static
where
  A: Send + 'static,
  E: Send + 'static,
{
  // `run_fiber` interrupts and awaits the root's live children before its exit is returned.
  eff.run_fiber(FiberContext::new_root(exec))
}

/// Drops the owned tokio runtime without blocking (dropping a tokio runtime inside an async
/// context panics, and its default shutdown waits on tasks).
#[cfg(all(feature = "tokio", not(target_family = "wasm")))]
struct OwnedTokio(Option<::tokio::runtime::Runtime>);

#[cfg(all(feature = "tokio", not(target_family = "wasm")))]
impl Drop for OwnedTokio {
  fn drop(&mut self) {
    if let Some(rt) = self.0.take() {
      rt.shutdown_background();
    }
  }
}

/// An [`Executor`] plus the run edges. Cloning is cheap; clones share the executor and, for
/// [`Runtime::new`], the owned tokio runtime (shut down without blocking when the last clone
/// drops).
#[derive(Clone)]
pub struct Runtime {
  exec: Arc<dyn Executor>,
  /// What the runtime owns and keeps alive (the tokio runtime of [`Runtime::new`]); `None` for
  /// [`Runtime::from_executor`].
  owned: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl fmt::Debug for Runtime {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("Runtime")
      .field("owns_tokio_runtime", &self.owned.is_some())
      .finish_non_exhaustive()
  }
}

impl Runtime {
  /// A runtime that owns a new multi-thread tokio runtime (all drivers enabled: time, plus I/O
  /// for reqwest, `tokio::process` and sockets) and runs fibers on its [`TokioExecutor`].
  ///
  /// # Errors
  ///
  /// If the tokio runtime cannot be built (for example, worker threads cannot be spawned).
  #[cfg(all(feature = "tokio", not(target_family = "wasm")))]
  pub fn new() -> std::io::Result<Self> {
    let rt = ::tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .thread_name("id-effect-next")
      .build()?;
    Ok(Self {
      exec: Arc::new(TokioExecutor::new(rt.handle().clone())),
      owned: Some(Arc::new(OwnedTokio(Some(rt)))),
    })
  }

  /// A runtime over an existing executor (a [`TokioExecutor`] on an ambient runtime, a
  /// [`TestExecutor`](crate::TestExecutor), …). It owns nothing.
  ///
  /// With a `TestExecutor`, the blocking edges only finish effects that need no executor work
  /// (nothing drives the executor while the thread is parked); drive it with
  /// `run_until_stalled`/`advance` and poll [`run`](Self::run) instead.
  pub fn from_executor(exec: Arc<dyn Executor>) -> Self {
    Self { exec, owned: None }
  }

  /// The process-wide runtime (never dropped): the one [`install`](Self::install) set, or, with
  /// the `tokio` feature on native, the default tokio runtime started on first use. This is the
  /// runtime behind [`Effect::block_on`](crate::Effect::block_on). See the
  /// [module docs](self#the-process-wide-runtime).
  ///
  /// # Panics
  ///
  /// With the `tokio` feature, on first use, if the default tokio runtime cannot be started.
  /// Without it, if no runtime is installed ([`try_global`](Self::try_global) returns the error
  /// instead).
  pub fn global() -> &'static Runtime {
    Self::try_global().unwrap_or_else(|e| panic!("{e}"))
  }

  /// [`global`](Self::global), with "no runtime installed" as an error value.
  ///
  /// # Errors
  ///
  /// [`NoRuntimeInstalled`] when nothing was installed and this build cannot start a default
  /// runtime (no `tokio` feature, or wasm32).
  pub fn try_global() -> Result<&'static Runtime, NoRuntimeInstalled> {
    #[cfg(all(feature = "tokio", not(target_family = "wasm")))]
    {
      Ok(
        GLOBAL.get_or_init(|| {
          Runtime::new().expect("id_effect: cannot start the default tokio runtime")
        }),
      )
    }
    #[cfg(not(all(feature = "tokio", not(target_family = "wasm"))))]
    {
      GLOBAL.get().ok_or(NoRuntimeInstalled)
    }
  }

  /// Sets the process-wide runtime behind [`global`](Self::global) and
  /// [`Effect::block_on`](crate::Effect::block_on). Call it once, at the program edge
  /// (`id_effect_tokio::install()` and `id_effect_wasm::install()` call it for you).
  ///
  /// # Errors
  ///
  /// [`AlreadyInstalled`] if a runtime is already set: by an earlier `install`, or by the
  /// `tokio` feature's lazy default once anything used [`global`](Self::global). `rt` is dropped.
  pub fn install(rt: Runtime) -> Result<(), AlreadyInstalled> {
    GLOBAL.set(rt).map_err(|_| AlreadyInstalled)
  }

  /// The blocking edge over the process-wide runtime: settles a fiber-free effect with no runtime
  /// at all, and otherwise runs it on [`global`](Self::global) (see the
  /// [module docs](self#the-process-wide-runtime) for what happens when there is none).
  ///
  /// # Errors
  ///
  /// [`BlockOnInAsync`] when called inside an async context; nothing is run.
  pub(crate) fn try_block_on_global<A, E>(
    eff: Effect<A, E, HNil>,
  ) -> Result<Exit<A, E>, BlockOnInAsync>
  where
    A: Send + 'static,
    E: Send + 'static,
  {
    if in_async_context() {
      return Err(BlockOnInAsync);
    }
    let eff = match settle(eff) {
      Ok(exit) => return Ok(exit),
      Err(eff) => eff,
    };
    if cfg!(target_family = "wasm") {
      return Ok(no_runtime_defect(BlockOnUnsupported));
    }
    Ok(match Self::try_global() {
      Ok(rt) => park_on(drive_root(Arc::clone(&rt.exec), eff)),
      Err(e) => no_runtime_defect(e),
    })
  }

  /// The executor fibers run on.
  pub fn executor(&self) -> &Arc<dyn Executor> {
    &self.exec
  }

  /// The async edge: runs `eff` as a root fiber, driven by whoever polls the returned future
  /// (no task is spawned). The future is `Send + 'static`, so it can also be spawned.
  ///
  /// A `Pure` effect completes without creating a fiber or touching the executor.
  pub fn run<A, E>(
    &self,
    eff: Effect<A, E, HNil>,
  ) -> impl Future<Output = Exit<A, E>> + Send + 'static
  where
    A: Send + 'static,
    E: Send + 'static,
  {
    let exec = Arc::clone(&self.exec);
    async move {
      match eff.node {
        Node::Pure(r) => to_exit(r),
        node => drive_root(exec, Effect { node }).await,
      }
    }
  }

  /// The blocking edge: runs `eff` as a root fiber on the calling thread, parking it between
  /// wake-ups (see the module docs).
  ///
  /// Fused synchronous effects (`succeed`, `sync`, `map`/`flat_map` chains over them) settle
  /// inline, without a fiber, a runloop or the executor.
  ///
  /// # Errors
  ///
  /// [`BlockOnInAsync`] when called inside an async context; nothing is run.
  pub fn try_block_on<A, E>(&self, eff: Effect<A, E, HNil>) -> Result<Exit<A, E>, BlockOnInAsync>
  where
    A: Send + 'static,
    E: Send + 'static,
  {
    if in_async_context() {
      return Err(BlockOnInAsync);
    }
    Ok(match settle(eff) {
      Ok(exit) => exit,
      // A wasm32 thread cannot park: the fiber would never be polled again.
      Err(_) if cfg!(target_family = "wasm") => no_runtime_defect(BlockOnUnsupported),
      Err(eff) => park_on(drive_root(Arc::clone(&self.exec), eff)),
    })
  }

  /// [`try_block_on`](Self::try_block_on), with [`BlockOnInAsync`] reported as a defect
  /// (`Exit::Failure(Cause::Die(..))`) instead of a separate error.
  #[allow(
    clippy::disallowed_methods,
    reason = "G-nb: the blocking edge itself, delegating to `try_block_on`"
  )]
  pub fn block_on<A, E>(&self, eff: Effect<A, E, HNil>) -> Exit<A, E>
  where
    A: Send + 'static,
    E: Send + 'static,
  {
    self
      .try_block_on(eff)
      .unwrap_or_else(|e| Exit::Failure(Cause::Die(Defect::new(e.to_string()))))
  }

  /// Spawns `eff` as a daemon root fiber (no parent) on this runtime's executor and returns
  /// its handle; join it with `handle.join_future()` (async) or the `join` effect.
  pub fn fork<A, E>(&self, eff: Effect<A, E, HNil>) -> FiberHandle<A, E>
  where
    A: Send + 'static,
    E: Send + 'static,
  {
    eff.fork_root(Arc::clone(&self.exec))
  }

  /// Blocks the calling thread on an arbitrary future with the parking waker (test, bench and
  /// bridge edge). Executor-independent: the future must be woken by whatever it waits on.
  ///
  /// # Errors
  ///
  /// [`BlockOnInAsync`] when called inside an async context, and always on wasm32 (the browser's
  /// event loop is the async context there); `fut` is dropped unpolled.
  pub fn block_on_future<F: Future>(&self, fut: F) -> Result<F::Output, BlockOnInAsync> {
    if in_async_context() || cfg!(target_family = "wasm") {
      return Err(BlockOnInAsync);
    }
    Ok(park_on(fut))
  }
}
