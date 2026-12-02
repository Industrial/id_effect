//! The [`Random`] port: random bytes from the host (tokens, nonces, identifiers).
//!
//! The host implementations are `OsRandom` in `id_effect_platform` (the operating system's
//! source, through getrandom) and `CryptoRandom` in `id_effect_platform_web`
//! (`crypto.getRandomValues`). For deterministic tests, [`id_effect::Random`] implements the port
//! too: `id_effect::Random::seeded(7)` gives the same bytes on every run. It is not a
//! cryptographic generator, so never install it in production.
//!
//! Non-cryptographic randomness for schedules and jitter stays in [`id_effect::random`].

use std::fmt;
use std::sync::Arc;

/// Capability: random bytes.
pub trait Random: Send + Sync + 'static {
  /// Fills `dest` with random bytes.
  ///
  /// # Errors
  ///
  /// [`RandomError`] when the host source is unavailable.
  fn fill_bytes(&self, dest: &mut [u8]) -> Result<(), RandomError>;

  /// A random `u64` (eight bytes from [`fill_bytes`](Self::fill_bytes)).
  ///
  /// # Errors
  ///
  /// As [`fill_bytes`](Self::fill_bytes).
  fn next_u64(&self) -> Result<u64, RandomError> {
    let mut buf = [0u8; 8];
    self.fill_bytes(&mut buf)?;
    Ok(u64::from_le_bytes(buf))
  }
}

/// The host's random source failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RandomError {
  message: String,
}

impl RandomError {
  /// An error with `message` (what the host reported).
  pub fn new(message: impl Into<String>) -> Self {
    Self {
      message: message.into(),
    }
  }

  /// What the host reported.
  pub fn message(&self) -> &str {
    &self.message
  }
}

impl fmt::Display for RandomError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "random source failed: {}", self.message)
  }
}

impl std::error::Error for RandomError {}

/// Deterministic bytes from the kernel's generator (tests; not cryptographic).
impl Random for id_effect::Random {
  fn fill_bytes(&self, dest: &mut [u8]) -> Result<(), RandomError> {
    for chunk in dest.chunks_mut(8) {
      let bytes = id_effect::Random::next_u64(self).to_le_bytes();
      chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    Ok(())
  }
}

/// The [`Random`] capability: a shared handle to the installed implementation.
#[derive(Clone)]
pub struct RandomService(pub Arc<dyn Random>);

impl RandomService {
  /// Wrap `random` as the capability.
  #[inline]
  pub fn new(random: impl Random) -> Self {
    Self(Arc::new(random))
  }
}

impl std::ops::Deref for RandomService {
  type Target = dyn Random;

  fn deref(&self) -> &Self::Target {
    &*self.0
  }
}

impl std::fmt::Debug for RandomService {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_tuple("RandomService")
      .field(&"<dyn Random>")
      .finish()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn seeded_kernel_random_is_deterministic_and_fills_odd_lengths() {
    let a = RandomService::new(id_effect::Random::seeded(7));
    let b = RandomService::new(id_effect::Random::seeded(7));
    let (mut x, mut y) = ([0u8; 13], [0u8; 13]);
    a.fill_bytes(&mut x).unwrap();
    b.fill_bytes(&mut y).unwrap();
    assert_eq!(x, y);
    assert_ne!(x, [0u8; 13]);
    assert_eq!(a.next_u64().unwrap(), b.next_u64().unwrap());
    assert!(format!("{a:?}").contains("RandomService"));
  }

  struct Broken;

  impl Random for Broken {
    fn fill_bytes(&self, _dest: &mut [u8]) -> Result<(), RandomError> {
      Err(RandomError::new("no entropy"))
    }
  }

  #[test]
  fn a_failing_source_fails_next_u64() {
    let err = Broken.next_u64().unwrap_err();
    assert_eq!(err.message(), "no entropy");
    assert_eq!(err.to_string(), "random source failed: no entropy");
  }
}
