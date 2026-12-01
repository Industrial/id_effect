//! Clock types that work on every target id_effect supports (ADR 0017 §2).
//!
//! On `wasm32-unknown-unknown`, `std::time::Instant::now()` and `std::time::SystemTime::now()`
//! panic: the target has no clock syscall. These aliases resolve to [`web_time`]'s types, which
//! read `performance.now()` and `Date.now()` there.
//!
//! On every other target, `web_time` re-exports the `std::time` types, so these aliases **are**
//! `std::time::Instant` and `std::time::SystemTime`. Native code that names the `std` types, or
//! compares an [`Executor::now`](crate::Executor::now) reading with `std::time::Instant::now()`,
//! keeps compiling unchanged.
//!
//! Kernel code (and every crate marked `platform = "portable"`) names these instead of the
//! `std::time` types. The portability job (leaf e9) scans portable sources for the calls that panic
//! on wasm32, `now()` on the `std::time` types, because a clippy `disallowed-types` rule cannot
//! tell the alias from the `std` type it equals on native.

/// A monotonic clock reading: `std::time::Instant` on native, `performance.now()` on wasm32.
pub type Instant = web_time::Instant;

/// A wall-clock reading: `std::time::SystemTime` on native, `Date.now()` on wasm32.
pub type SystemTime = web_time::SystemTime;

/// The Unix epoch as a [`SystemTime`].
pub const UNIX_EPOCH: SystemTime = web_time::UNIX_EPOCH;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  #[cfg(not(target_family = "wasm"))]
  fn on_native_the_aliases_are_the_std_types() {
    let a: std::time::Instant = Instant::now();
    let b: Instant = std::time::Instant::now();
    assert!(b >= a);
    let s: std::time::SystemTime = SystemTime::now();
    assert!(s.duration_since(UNIX_EPOCH).is_ok());
  }
}
