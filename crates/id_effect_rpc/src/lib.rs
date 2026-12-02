//! Typed RPC for [`id_effect`](https://docs.rs/id_effect): the first-party call surface of
//! ADR 0014 ("One call surface").
//!
//! A service is a set of tagged procedures. Each procedure has a kind (query, mutation, server
//! stream, client stream, two-way stream, subscription), input and output schemas, typed errors,
//! and an access decision — public or guarded — without which it does not register (C1). The
//! [`contract`] describes the services for generated clients and compatibility checks; the
//! [`wire`] types and [`codec`]s fix what crosses the network.
//!
//! ```rust
//! use std::sync::Arc;
//! use id_effect::{DynEnv, schema, succeed};
//! use id_effect_rpc::{Procedure, RpcGroup, RpcServer};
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
//! ## Crates
//!
//! Since 0.13.1 (ADR 0017 §6) this crate is a facade over three, and re-exports them at every
//! 0.13.0 path:
//!
//! | Crate | Class | What | Here |
//! |---|---|---|---|
//! | `id_effect_rpc_core` | portable | the contract: wire types, kinds, schemas, codecs, error unions, cursors | always |
//! | `id_effect_rpc_client` | portable | [`RpcClient`], the `RpcTransport` of generated clients | always (feature `client`: the native `Problem` and executor) |
//! | `id_effect_rpc_server` | native | registry, handlers, [`RpcServer`], transports, channels | feature `server` (default) |
//!
//! A browser build depends on `id_effect_rpc_core` and `id_effect_rpc_client` directly (or on this
//! crate with `default-features = false`); `#[rpc::service]` then emits the contract and the
//! client, and the server half only where the server is a dependency.
//!
//! ## Modules
//!
//! - [`contract`] — the serde contract model and its golden snapshot (D11)
//! - [`wire`] — call envelope, exit union, reserved failures, frames, cursors, sessions
//! - [`codec`] — the [`Codec`](codec::Codec) trait, JSON, negotiation (D13)
//! - `registry` — `Procedure` (access typestate, kind, version) and `RpcGroup`
//! - [`handler`] — the handler shapes of the six kinds and their erased, transport-independent
//!   form; [`kinds`] — [`Duplex`], [`Subscription`], the frames of a running call, the
//!   in-process transport (feature `test-util`)
//! - [`error_union`] — typed error unions `{"_tag": …}`; `cancel` — deadlines and cancellation;
//!   `idempotency` — `Idempotency-Key` replay for mutations
//! - `server` — `RpcServer`: the `/rpc` routes as declared typed routes, `server::dispatch`
//! - [`client`] — [`RpcClient`]
//! - [`protocol`], [`serialization`] — the dispatch path constant, tuple-Schema bridging
//! - [`correlation`], [`span`], `versioning`, `openapi`, [`RpcError`] — edge helpers
//!
//! `#[rpc::service]` ([`service`](macro@service), re-exported from `id_effect_rpc_macros`)
//! declares a service on a trait. The wire and contract formats are specified in the 0.12
//! design note (`.maestro/specs/releases/0.12/r12-rpc-design.md`).

#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// The README's examples run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

/// The book chapter on channels runs as a doctest.
#[cfg(all(doctest, feature = "channels"))]
#[doc = include_str!("../../id_effect/book/src/part6/ch33-09-channels-presence.md")]
struct BookChannelsDoctests;

/// The book chapter on subscriptions runs as a doctest.
#[cfg(all(doctest, feature = "events"))]
#[doc = include_str!("../../id_effect/book/src/part6/ch33-08-subscriptions.md")]
struct BookSubscriptionsDoctests;

// The server re-exports the client, which re-exports the contract, each at its 0.13.0 path; so
// the topmost crate of this build is the whole surface.
#[cfg(feature = "server")]
pub use id_effect_rpc_server::*;

#[cfg(not(feature = "server"))]
pub use id_effect_rpc_client::*;

/// `#[rpc::service]` support: the server half of a service (registration, `server`, `mount`) is
/// emitted inside this macro, which drops it when the facade is built without `server`. Not a
/// public API.
#[cfg(feature = "server")]
#[doc(hidden)]
#[macro_export]
macro_rules! __rpc_server_half {
  ($($item:tt)*) => { $($item)* };
}

/// `#[rpc::service]` support: the server half of a service is dropped, as this build of the
/// facade has no server. Not a public API.
#[cfg(not(feature = "server"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __rpc_server_half {
  ($($item:tt)*) => {};
}
