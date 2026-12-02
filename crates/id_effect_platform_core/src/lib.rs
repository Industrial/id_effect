//! **Portable platform ports** for `id_effect` (ADR 0017 §6): the traits and types an
//! application programs against, with no runtime, socket or OS dependency, so the same code
//! builds for native targets and for the browser (`wasm32-unknown-unknown`).
//!
//! - [`http`] holds the [`HttpClient`] port, its request, response and
//!   streaming body types, the [`HttpClientService`] capability with
//!   its layer ([`provide_http_client`]) and the
//!   [`execute`] / [`execute_stream`] accessors, and the
//!   outbound [`SsrfPolicy`] ([`http::ssrf`]).
//! - [`error`] holds [`HttpError`].
//! - [`clock`] holds the [`Clock`] port and [`SystemClock`].
//! - [`random`] holds the [`Random`] port (random bytes from the host).
//! - [`uri`] holds `http::Uri` helpers.
//!
//! The implementations live in sibling crates: `id_effect_platform` (native: reqwest, the DNS
//! side of the SSRF guard, the OS random source), which also re-exports this crate at its 0.13.0
//! paths, and `id_effect_platform_web` (browser: `fetch`, `crypto.getRandomValues`).
//!
//! ## Features
//!
//! - `reqwest` (off by default) — adds `HttpError::Reqwest`, the variant `id_effect_platform`'s
//!   reqwest client fails with. `id_effect_platform` turns it on.
//!
//! ## Example (an HTTP test double)
//!
//! ```rust
//! use id_effect::{Effect, Exit, fail, succeed};
//! use id_effect_platform_core::error::HttpError;
//! use id_effect_platform_core::http::{
//!   HttpClient, HttpClientEnv, HttpRequest, HttpResponse, StreamingHttpResponse, execute,
//!   provide_http_client,
//! };
//!
//! struct Canned;
//!
//! impl HttpClient for Canned {
//!   fn execute(&self, req: HttpRequest) -> Effect<HttpResponse, HttpError> {
//!     succeed(HttpResponse { status: 200, headers: vec![], body: req.url.into_bytes() })
//!   }
//!
//!   fn execute_stream(&self, _req: HttpRequest) -> Effect<StreamingHttpResponse, HttpError> {
//!     fail(HttpError::InvalidRequest("no streaming in this double".into()))
//!   }
//! }
//!
//! let program = execute::<HttpClientEnv, _>(HttpRequest::get("https://example.com/hi"))
//!   .provide_layer(provide_http_client(Canned));
//! let Exit::Success(res) = program.block_on() else { panic!("request failed") };
//! assert_eq!(res.status, 200);
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod clock;
pub mod error;
pub mod http;
pub mod random;
pub mod uri;

pub use clock::{Clock, ClockService, SystemClock};
pub use error::HttpError;
pub use http::{
  HttpBody, HttpBodySource, HttpClient, HttpClientEnv, HttpClientService, HttpMethod, HttpRequest,
  HttpResponse, IpCidr, SsrfBlocked, SsrfPolicy, StreamingHttpResponse, execute, execute_stream,
  http_client_env, provide_http_client, response_body_stream,
};
pub use random::{Random, RandomError, RandomService};
