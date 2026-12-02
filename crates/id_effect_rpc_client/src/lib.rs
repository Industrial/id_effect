//! The portable RPC client of [`id_effect`](https://docs.rs/id_effect) (ADR 0014, ADR 0017 §6):
//! the client half of `id_effect_rpc`, which runs wherever an `id_effect` runtime does — natively
//! on tokio, and in the browser on `id_effect_wasm`.
//!
//! - [`client`] — [`RpcClient`]: `POST /rpc` calls and batches through the `HttpClientService`
//!   port of `id_effect_platform_core` (reqwest on native, `fetch` in the browser), server-sent
//!   events (feature `sse`), and the WebSocket client (feature `transport-native`: tokio,
//!   tungstenite and rustls, native only).
//! - [`service`](mod@service) — what a generated `#[rpc::service]` client calls through: the
//!   [`RpcTransport`](service::RpcTransport) trait, [`HttpTransport`](service::HttpTransport),
//!   [`RpcCallError`](service::RpcCallError) and the `call_*` functions.
//! - [`transport`] — the frame codec shared by the transports and, with feature `transport-web`,
//!   the browser transports (`transport::web`): the RPC WebSocket over web-sys with credit
//!   backpressure and session resume, `EventSource` streams and NDJSON streams over `fetch`.
//!   WebTransport in the browser is deferred (see `transport::web`).
//! - Everything of the contract ([`wire`], [`codec`], [`contract`], [`error_union`], …) is
//!   re-exported from `id_effect_rpc_core`, at the same paths.
//!
//! ```rust
//! use id_effect_rpc_client::client::{RpcClient, RpcClientConfig, TransportKind};
//!
//! let config = RpcClientConfig::new("https://api.example.com").with_transport(TransportKind::Sse);
//! assert_eq!(config.tag_url("Chat.room"), "https://api.example.com/rpc/Chat.room");
//! assert_eq!(RpcClient::with_config(config).transport(), TransportKind::Sse);
//! ```
//!
//! ## Features
//!
//! | Feature | What |
//! |---|---|
//! | `postcard` | the binary codec (`id_effect_rpc_core/postcard`) for the HTTP and WebSocket clients |
//! | `sse` | subscriptions and server streams over server-sent events (`client::sse`) |
//! | `native` | `id_effect_axum`'s `Problem` and request executor, as at 0.13.0 (native only) |
//! | `transport-native` | `native`, plus the WebSocket client `client::ws` (tokio-tungstenite, rustls) |
//! | `transport-web` | `sse`, plus the browser transports `transport::web` (web-sys `WebSocket`, `EventSource`, NDJSON over `fetch`) |
//!
//! With default features off (or `transport-web`) this crate compiles for
//! `wasm32-unknown-unknown`.

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![allow(clippy::missing_panics_doc)]

/// The README's example runs as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub use id_effect_rpc_core::*;

pub mod client;
pub mod problem;
mod run;
pub mod service;
pub mod transport;

pub use client::{RpcClient, RpcClientConfig, RpcClientError};
pub use problem::Problem;
