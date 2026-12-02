//! What every frame transport shares, re-exported from `id_effect_rpc_core::transport` at the
//! same paths: the frame codec ([`frame::decode`], [`frame::encode`]) and the failure tag of a
//! call refused before it ran ([`REJECTED_TAG`]).
//!
//! With feature `transport-web`, `web` holds the browser transports: the RPC WebSocket over
//! web-sys, `EventSource` streams and NDJSON streams over `fetch`.

pub use id_effect_rpc_core::transport::*;

#[cfg(feature = "transport-web")]
pub mod web;
