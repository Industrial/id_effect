//! Where effects run: the `Executor` trait and its tokio backend, fiber state and handles, fiber
//! refs, and the `Runtime` edges.
//!
//! The tokio backend ([`TokioExecutor`], [`Runtime::new`] and the lazy default behind
//! [`Runtime::global`]) is compiled only with the `tokio` feature on non-wasm targets
//! (ADR 0017 §1).

mod executor;
mod fiber;
mod fiber_context;
mod fiber_ref;
#[cfg(feature = "fiber-registry")]
mod fiber_registry;
#[allow(clippy::module_inception)]
mod runtime;
#[cfg(all(feature = "tokio", not(target_family = "wasm")))]
mod tokio;

pub use executor::*;
pub use fiber::*;
pub use fiber_context::*;
pub use fiber_ref::*;
#[cfg(feature = "fiber-registry")]
pub use fiber_registry::{FiberInfo, FiberState, fiber_dump};
pub use runtime::*;
// `self::` because the extern crate `tokio` is also in scope; inside `tokio.rs`, name the crate
// as `::tokio`.
#[cfg(all(feature = "tokio", not(target_family = "wasm")))]
pub use self::tokio::*;
