//! The [`Random`] port (from `id_effect_platform_core::random`) and its native implementation,
//! [`OsRandom`].

pub use id_effect_platform_core::random::{Random, RandomError, RandomService};

/// Random bytes from the operating system's cryptographic source (`getrandom`).
#[derive(Clone, Copy, Debug, Default)]
pub struct OsRandom;

impl Random for OsRandom {
  /// Fills `dest` from the OS source.
  ///
  /// # Errors
  ///
  /// [`RandomError`] when the OS source fails.
  fn fill_bytes(&self, dest: &mut [u8]) -> Result<(), RandomError> {
    getrandom::fill(dest).map_err(|e| RandomError::new(e.to_string()))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn os_random_fills_and_draws() {
    let random = RandomService::new(OsRandom);
    let mut buf = [0u8; 64];
    random.fill_bytes(&mut buf).unwrap();
    // 64 zero bytes from a working source has probability 2^-512.
    assert_ne!(buf, [0u8; 64]);
    assert_ne!(random.next_u64().unwrap(), random.next_u64().unwrap());
  }
}
