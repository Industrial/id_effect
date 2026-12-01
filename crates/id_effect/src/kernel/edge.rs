//! Convenience run edges over `Runtime::global()`: `Effect::block_on` and
//! `Effect::try_block_on`.

use super::effect::Effect;
use crate::capability::HNil;
use crate::failure::{Cause, Defect, Exit};
use crate::runtime::{BlockOnInAsync, Runtime};

#[allow(
  clippy::disallowed_methods,
  reason = "G-nb: the convenience blocking edges themselves, delegating to `Runtime`"
)]
impl<A: Send + 'static, E: Send + 'static> Effect<A, E, HNil> {
  /// Runs this effect on the process-wide runtime ([`Runtime::global`]), parking the calling
  /// thread until it completes: a convenience for `Runtime::global().block_on(self)`.
  ///
  /// An effect that settles without a fiber (`succeed`, `sync`, and `map`/`flat_map` chains over
  /// them) completes with no runtime at all. Otherwise the exit is a `Die` defect when:
  ///
  /// - called inside an async context (a tokio task or runtime context): the
  ///   [`BlockOnInAsync`] message; use [`Runtime::run`]`(..).await` there, or
  ///   [`try_block_on`](Self::try_block_on) to get the error as a value;
  /// - no runtime is installed and this build cannot start one (no `tokio` feature):
  ///   [`NoRuntimeInstalled`](crate::NoRuntimeInstalled);
  /// - on wasm32, where a thread cannot park: [`BlockOnUnsupported`](crate::BlockOnUnsupported).
  pub fn block_on(self) -> Exit<A, E> {
    self
      .try_block_on()
      .unwrap_or_else(|e| Exit::Failure(Cause::Die(Defect::new(e.to_string()))))
  }

  /// [`block_on`](Self::block_on), with the async-context refusal as an error value.
  ///
  /// # Errors
  ///
  /// [`BlockOnInAsync`] when called inside an async context; nothing is run.
  pub fn try_block_on(self) -> Result<Exit<A, E>, BlockOnInAsync> {
    Runtime::try_block_on_global(self)
  }
}
