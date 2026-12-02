//! The fetch client and the random source in a dedicated Web Worker, where the global scope is
//! a `WorkerGlobalScope` rather than a `Window`. Run like `tests/browser.rs`.
#![cfg(target_arch = "wasm32")]

use id_effect::{Cause, Effect, Exit};
use id_effect_platform_web::error::HttpError;
use id_effect_platform_web::http::{HttpClient, HttpRequest};
use id_effect_platform_web::{CryptoRandom, FetchHttpClient, Random};
use wasm_bindgen::JsCast as _;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_dedicated_worker);

async fn run<A: Send + 'static>(eff: Effect<A, HttpError>) -> Result<A, HttpError> {
  match id_effect_wasm::runtime().run(eff).await {
    Exit::Success(a) => Ok(a),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(c) => panic!("unexpected cause: {c:?}"),
  }
}

#[wasm_bindgen_test]
fn the_tests_run_in_a_worker() {
  let global = js_sys::global();
  assert!(global.dyn_ref::<web_sys::WorkerGlobalScope>().is_some());
  assert!(global.dyn_ref::<web_sys::Window>().is_none());
}

#[wasm_bindgen_test]
async fn fetch_works_from_a_worker() {
  let res = run(FetchHttpClient::dangerous_unguarded().execute(HttpRequest::get("data:,worker")))
    .await
    .unwrap();
  assert_eq!((res.status, res.body), (200, b"worker".to_vec()));
  // A relative URL resolves against the worker's own location (the runner's loopback origin),
  // which the default policy refuses.
  match run(FetchHttpClient::new().execute(HttpRequest::get("/x"))).await {
    Err(HttpError::InvalidRequest(msg)) => assert!(msg.contains("loopback"), "{msg}"),
    other => panic!("expected the SSRF refusal, got {other:?}"),
  }
}

#[wasm_bindgen_test]
fn crypto_random_works_from_a_worker() {
  let mut bytes = [0u8; 64];
  CryptoRandom.fill_bytes(&mut bytes).unwrap();
  // 64 zero bytes from a working source has probability 2^-512.
  assert!(bytes.iter().any(|b| *b != 0));
}
