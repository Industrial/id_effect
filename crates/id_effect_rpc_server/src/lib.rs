//! The native RPC server of [`id_effect`](https://docs.rs/id_effect) (ADR 0014, ADR 0017 §6): the
//! server half of `id_effect_rpc`.
//!
//! [`RpcGroup`] registers procedures (each with an access decision, without which it does not
//! register: C1); [`RpcServer`] serves them as the `/rpc` routes of an axum router, and the
//! [`transport`]s (WebSocket, server-sent events, WebTransport, the process mesh) carry the
//! stream kinds through the same [`server::dispatch`]. The contract
//! (`id_effect_rpc_core`) and the client (`id_effect_rpc_client`) are re-exported at their
//! 0.13.0 paths, so this crate is a superset of both; the `id_effect_rpc` facade re-exports it.
//!
//! ```rust
//! use std::sync::Arc;
//! use id_effect::{DynEnv, schema, succeed};
//! use id_effect_rpc_server::{Procedure, RpcGroup, RpcServer};
//!
//! let mut group = RpcGroup::new();
//! group.register(
//!   Procedure::query("Greeter.greet").public(),
//!   Arc::new(schema::string::<()>()),
//!   Arc::new(schema::string::<()>()),
//!   &["message"],
//!   |name, _env| succeed(format!("Hello, {name}!")),
//! );
//! let contract = group.service_contract("Greeter", 1);
//! assert_eq!(contract.procedures[0].name, "greet");
//! let app: axum::Router = RpcServer::new(group).mount_default().with_state(DynEnv::new());
//! # let _ = app;
//! ```
//!
//! ## Modules
//!
//! - [`registry`] — [`Procedure`] (access typestate, kind, version) and [`RpcGroup`]
//! - [`handler`] — the handler shapes of the six kinds and their erased, transport-independent
//!   form; [`kinds`] — the frames of a running call, the in-process transport (feature
//!   `test-util`)
//! - [`server`] — [`RpcServer`]: the `/rpc` routes as declared typed routes, [`server::dispatch`]
//! - [`transport`] — WebSocket (`ws`), server-sent events (`sse`), WebTransport
//!   (`webtransport`), the mesh (`mesh`); [`channels`] (feature `channels`)
//! - [`cancel`] — deadlines and cancellation; [`idempotency`] — `Idempotency-Key` replay;
//!   [`batch`] — batches; [`resume`] — resume sessions
//! - [`subscription`] — subscription sources (feature `events`: the event log)
//! - [`openapi`], [`asyncapi`], [`versioning`] — documents and edge helpers
//! - [`service`](mod@service) — `LocalTransport` and the server half of `#[rpc::service]`

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![allow(clippy::missing_panics_doc)]

// ADR 0017 §5: a native-only crate refuses wasm targets and names the portable alternative.
#[cfg(target_family = "wasm")]
compile_error!(
  "id_effect_rpc_server is native-only: it serves RPC over axum and native sockets. In the \
   browser, call the server through id_effect_rpc_client."
);

/// The README's example runs as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub use id_effect_rpc_client::*;

pub mod asyncapi;
pub mod batch;
pub mod cancel;
#[cfg(feature = "channels")]
pub mod channels;
pub mod client;
pub mod handler;
pub mod idempotency;
pub mod kinds;
pub mod openapi;
pub mod registry;
pub mod resume;
pub mod server;
pub mod service;
pub mod subscription;
pub mod transport;
pub mod versioning;
pub mod wire;

pub use registry::{Procedure, RpcGroup, RpcMethodEntry};
pub use server::{RpcPrincipal, RpcServer, layer_rpc};
