//! The executor-agnostic conformance suite (`id_effect::testing::conformance`) on the tokio
//! executor. `id_effect_wasm`'s browser tests run the same suite on `WasmExecutor`.
#![cfg(feature = "tokio")]

use std::sync::Arc;

use id_effect::testing::conformance;
use id_effect::{Runtime, TokioExecutor};

fn runtime() -> Runtime {
  Runtime::from_executor(Arc::new(TokioExecutor::current().expect("inside tokio")))
}

#[tokio::test(flavor = "multi_thread")]
async fn tokio_multi_thread_conforms() {
  conformance::assert_conforms(&runtime()).await;
}

#[tokio::test(flavor = "current_thread")]
async fn tokio_current_thread_conforms() {
  conformance::assert_conforms(&runtime()).await;
}
