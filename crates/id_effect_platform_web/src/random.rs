//! [`CryptoRandom`]: the [`Random`] port over `crypto.getRandomValues`.

use id_effect_platform_core::random::{Random, RandomError};

use crate::js::{self, Global};

/// The most bytes one `getRandomValues` call may fill (the Web Crypto limit).
const MAX_CALL_BYTES: usize = 65_536;

/// Random bytes from the browser's cryptographic source, `crypto.getRandomValues` (a window or a
/// worker).
#[derive(Clone, Copy, Debug, Default)]
pub struct CryptoRandom;

impl Random for CryptoRandom {
  /// Fills `dest`, 64 KiB per call to `getRandomValues`.
  ///
  /// # Errors
  ///
  /// [`RandomError`] outside a browser, or when `crypto` is unavailable.
  fn fill_bytes(&self, dest: &mut [u8]) -> Result<(), RandomError> {
    let crypto = Global::get()
      .map_err(RandomError::new)?
      .crypto()
      .map_err(|e| RandomError::new(js::message(&e)))?;
    for chunk in dest.chunks_mut(MAX_CALL_BYTES) {
      crypto
        .get_random_values_with_u8_array(chunk)
        .map_err(|e| RandomError::new(js::message(&e)))?;
    }
    Ok(())
  }
}
