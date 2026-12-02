//! Running an effect from inside a transport's future.
//!
//! With feature `native` the effect runs as one request fiber of `id_effect_axum`'s global
//! executor, on the ambient tokio runtime (the 0.13.0 behaviour). Without it, it runs on the
//! process-wide [`Runtime`](id_effect::Runtime) the program installed (`id_effect_wasm::install`
//! in the browser); with none installed the call dies with the reason.

use std::future::Future;

use id_effect::{Effect, Exit, HNil};

/// Run `eff` to its exit.
pub(crate) fn run_effect<A, E>(eff: Effect<A, E, HNil>) -> impl Future<Output = Exit<A, E>> + Send
where
  A: Send + 'static,
  E: Send + 'static,
{
  #[cfg(feature = "native")]
  {
    id_effect_axum::EffectExecutor::global().run_effect(eff)
  }
  #[cfg(not(feature = "native"))]
  {
    async move {
      match id_effect::Runtime::try_global() {
        Ok(rt) => rt.run(eff).await,
        Err(e) => Exit::die(e.to_string()),
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn effects_run_to_their_exit() {
    let exit = run_effect(id_effect::succeed::<i64, (), HNil>(2)).await;
    assert!(matches!(exit, Exit::Success(2)));
  }
}
