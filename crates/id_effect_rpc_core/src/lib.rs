//! The portable contract half of [`id_effect`](https://docs.rs/id_effect)'s typed RPC (ADR 0014,
//! ADR 0017 §6): everything a client and a server share, and nothing that needs a socket.
//!
//! A service is a set of tagged procedures. Each procedure has a kind (query, mutation, server
//! stream, client stream, two-way stream, subscription), input and output schemas, typed errors,
//! and an access decision. The [`contract`] describes the services for generated clients and
//! compatibility checks; the [`wire`] types and [`codec`]s fix what crosses the network. This
//! crate compiles for `wasm32-unknown-unknown`; the server (`id_effect_rpc_server`) and the
//! client (`id_effect_rpc_client`) build on it, and the `id_effect_rpc` facade re-exports all
//! three at their 0.13.0 paths.
//!
//! ```rust
//! use id_effect_rpc_core::contract::{Contract, ProcedureAccess, ProcedureContract, ProcedureKind, ServiceContract};
//! use serde_json::json;
//!
//! let greet = ProcedureContract::new(
//!   "greet",
//!   ProcedureKind::Query,
//!   ProcedureAccess::Public {},
//!   json!({"type": "string"}),
//!   json!({"type": "string"}),
//! );
//! let contract = Contract::new().with_service(ServiceContract::new("Greeter", 1).with_procedure(greet));
//! assert_eq!(contract.services[0].procedures[0].kind, ProcedureKind::Query);
//! ```
//!
//! ## Modules
//!
//! - [`contract`] — the serde contract model and its golden snapshot (D11)
//! - [`wire`] — call envelope, exit union, reserved failures, frames, cursors, sessions
//! - [`codec`] — the [`Codec`](codec::Codec) trait, JSON, postcard (feature `postcard`),
//!   negotiation (D13)
//! - [`handler`] — [`WireSchema`]: how values cross the wire; [`kinds`] — [`Duplex`],
//!   [`Subscription`]; [`registry`] — tag rules and stream limits
//! - [`error_union`] — typed error unions `{"_tag": …}`; [`RpcError`] — the labs error
//! - [`service`](mod@service) — the contract half of `#[rpc::service]` ([`service`](macro@service))
//! - [`transport`] — the frame codec every frame transport shares
//! - [`protocol`], [`serialization`], [`correlation`], [`span`] — edge helpers
//!
//! ## Features
//!
//! | Feature | What |
//! |---|---|
//! | `postcard` | the binary codec (`codec::postcard`) |
//! | `axum` | `RpcError` answers as an axum response (the server turns it on; native only) |

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![allow(clippy::missing_panics_doc)]

/// The README's example runs as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod codec;
pub mod contract;
pub mod correlation;
mod envelope;
pub mod error;
pub mod error_union;
pub mod handler;
pub mod kinds;
pub mod protocol;
pub mod registry;
pub mod serialization;
pub mod service;
pub mod span;
pub mod transport;
pub mod wire;

pub use contract::{Contract, ProcedureAccess, ProcedureContract, ProcedureKind, ServiceContract};
pub use envelope::{RpcEnvelope, RpcErrorCode};
pub use error::RpcError;
pub use error_union::{RpcErrorStatus, RpcErrorUnion};
pub use handler::WireSchema;
pub use id_effect_rpc_macros::{RpcErrorUnion, service};
pub use kinds::{Duplex, Subscription, SubscriptionItem};
pub use protocol::RPC_DISPATCH_PATH;
