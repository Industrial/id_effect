//! The wire types (`id_effect_rpc_core::wire`, re-exported), and the batch decoder of the
//! server ([`decode_batch`], [`BatchError`]), at the path 0.13.0 had them.

pub use id_effect_rpc_core::wire::*;

pub use crate::batch::{BatchError, decode_batch};
