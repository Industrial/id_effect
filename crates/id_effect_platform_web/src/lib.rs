//! # id_effect_platform_web
//!
//! Browser implementations of the `id_effect` platform ports (ADR 0017 §6), for
//! `wasm32-unknown-unknown` in a window or a worker:
//!
//! - [`FetchHttpClient`]: the [`HttpClient`](http::HttpClient) port over `fetch`, with the URL
//!   checks of the [`SsrfPolicy`] that need no DNS (the scheme, literal-IP hosts), a deadline per
//!   request and the body cap. [`execute_stream`](http::HttpClient::execute_stream) reads the
//!   response's `ReadableStream` chunk by chunk.
//! - [`CryptoRandom`]: the [`Random`] port over `crypto.getRandomValues`.
//! - The [`Clock`] port needs no browser type: [`SystemClock`] reads `performance.now()` and
//!   `Date.now()` there (through `id_effect::time`), and is re-exported here.
//!
//! [`provide_fetch_http_client`] is the layer for the HTTP capability. Run effects on the browser
//! executor (`id_effect_wasm`) and `.await` them: `fetch` needs the JavaScript event loop, so
//! `Effect::block_on` cannot settle a request.
//!
//! ```rust,no_run
//! use id_effect::{Exit, Runtime};
//! use id_effect_platform_web::http::{HttpClientEnv, HttpRequest, execute};
//! use id_effect_platform_web::provide_fetch_http_client;
//!
//! id_effect_wasm::install().expect("installed once");
//! wasm_bindgen_futures::spawn_local(async {
//!   let program = execute::<HttpClientEnv, _>(HttpRequest::get("https://example.com/"))
//!     .provide_layer(provide_fetch_http_client());
//!   if let Exit::Success(res) = Runtime::global().run(program).await {
//!     assert_eq!(res.status, 200);
//!   }
//! });
//! ```
//!
//! JavaScript values are `!Send` while effects are `Send`. Each JS handle and each future over
//! one is held in a `send_wrapper::SendWrapper`: the browser runs one thread, so its check never
//! fires. On other targets the crate compiles, so a workspace build stays green, but every call
//! fails there: there is no `fetch` and no `crypto` to call.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod fetch;
mod js;
mod random;

pub use fetch::{DANGEROUS_UNGUARDED_FETCH_HTTP_CLIENT, FetchHttpClient};
pub use id_effect_platform_core::clock::{Clock, SystemClock};
pub use id_effect_platform_core::random::Random;
pub use id_effect_platform_core::{error, http};
pub use random::CryptoRandom;

use id_effect::Layer;
use id_effect_platform_core::http::{HttpClientEnv, SsrfPolicy, provide_http_client};

/// The [`HttpClient`](http::HttpClient) layer over `fetch`: a [`FetchHttpClient::new`] (the default
/// [`SsrfPolicy`], a 30 s deadline).
pub fn provide_fetch_http_client<E: Send + 'static>() -> Layer<HttpClientEnv, E> {
  provide_http_client(FetchHttpClient::new())
}

/// The [`HttpClient`](http::HttpClient) layer over `fetch`, guarded by `policy`.
pub fn provide_fetch_http_client_with<E: Send + 'static>(
  policy: SsrfPolicy,
) -> Layer<HttpClientEnv, E> {
  provide_http_client(FetchHttpClient::with_policy(policy))
}
