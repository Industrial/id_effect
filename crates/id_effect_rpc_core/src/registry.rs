//! The limits every registration shares: valid procedure tags and the default caps of client
//! streams. The registry itself (`Procedure`, `RpcGroup`) is the server's
//! (`id_effect_rpc_server::registry`).
//!
//! ```rust
//! use id_effect_rpc_core::registry::{MAX_TAG_LEN, is_valid_tag};
//!
//! assert!(is_valid_tag("Greeter.greet"));
//! assert!(!is_valid_tag("Greeter greet"));
//! assert!(!is_valid_tag(&"a".repeat(MAX_TAG_LEN + 1)));
//! ```

/// The longest procedure tag.
pub const MAX_TAG_LEN: usize = 128;

/// Default cap on the items of one client stream call.
pub const DEFAULT_MAX_STREAM_ITEMS: u64 = 10_000;

/// Default cap on the bytes of one client stream call (4 MiB).
pub const DEFAULT_MAX_STREAM_BYTES: u64 = 4 * 1024 * 1024;

/// Whether `tag` is a valid procedure tag: 1 to [`MAX_TAG_LEN`] characters of
/// `[A-Za-z0-9_.-]` (`"<Service>.<procedure>"` by convention).
pub fn is_valid_tag(tag: &str) -> bool {
  !tag.is_empty()
    && tag.len() <= MAX_TAG_LEN
    && tag
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn tags_are_short_and_plain() {
    assert!(is_valid_tag("A.b-c_1"));
    assert!(!is_valid_tag(""));
    assert!(!is_valid_tag("a/b"));
    assert!(is_valid_tag(&"a".repeat(MAX_TAG_LEN)));
    assert!(!is_valid_tag(&"a".repeat(MAX_TAG_LEN + 1)));
  }
}
