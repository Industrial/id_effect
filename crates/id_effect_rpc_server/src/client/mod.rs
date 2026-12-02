//! The Rust RPC client (`id_effect_rpc_client::client`, re-exported), and the calls to a
//! service's mesh endpoint ([`mesh`], feature `mesh`), which need the server's registry.

pub use id_effect_rpc_client::client::*;

// r12-e12-2-mesh-rpc: calls to a mesh endpoint (feature `mesh`).
#[cfg(feature = "mesh")]
pub mod mesh;
