//! [`HttpError`], the failure of every [`HttpClient`](crate::http::HttpClient) call.

use std::fmt;

/// HTTP client / transport failures.
///
/// The `Reqwest` variant exists only with the `reqwest` feature (which `id_effect_platform`
/// turns on). Code that must also build without it matches with a wildcard arm. A transport
/// without its own variant (HTTP/3, the browser's `fetch`) reports its failures as
/// [`InvalidRequest`](Self::InvalidRequest) with a prefix naming it (`http3:`, `fetch:`).
#[derive(Debug)]
pub enum HttpError {
  /// Underlying [`reqwest::Error`] (feature `reqwest`).
  #[cfg(feature = "reqwest")]
  Reqwest(reqwest::Error),
  /// Response exceeded configured maximum body size.
  BodyTooLarge {
    /// Observed byte length.
    len: usize,
    /// Configured cap.
    max: usize,
  },
  /// URL or header could not be applied to the transport.
  InvalidRequest(String),
}

impl fmt::Display for HttpError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      #[cfg(feature = "reqwest")]
      HttpError::Reqwest(e) => write!(f, "http request failed: {e}"),
      HttpError::BodyTooLarge { len, max } => {
        write!(f, "http response body too large: {len} bytes (max {max})")
      }
      HttpError::InvalidRequest(s) => write!(f, "invalid http request: {s}"),
    }
  }
}

impl std::error::Error for HttpError {
  fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
    match self {
      #[cfg(feature = "reqwest")]
      HttpError::Reqwest(e) => Some(e),
      _ => None,
    }
  }
}

#[cfg(feature = "reqwest")]
impl From<reqwest::Error> for HttpError {
  fn from(value: reqwest::Error) -> Self {
    HttpError::Reqwest(value)
  }
}

impl Clone for HttpError {
  /// A `Reqwest` error (not `Clone`) becomes `InvalidRequest` with its message.
  fn clone(&self) -> Self {
    match self {
      #[cfg(feature = "reqwest")]
      HttpError::Reqwest(e) => HttpError::InvalidRequest(e.to_string()),
      HttpError::BodyTooLarge { len, max } => HttpError::BodyTooLarge {
        len: *len,
        max: *max,
      },
      HttpError::InvalidRequest(s) => HttpError::InvalidRequest(s.clone()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn body_too_large_displays_len_and_max() {
    let e = HttpError::BodyTooLarge { len: 100, max: 10 };
    let s = e.to_string();
    assert!(s.contains("100"));
    assert!(s.contains("10"));
  }

  #[test]
  fn body_too_large_source_is_none() {
    let e = HttpError::BodyTooLarge { len: 1, max: 0 };
    assert!(std::error::Error::source(&e).is_none());
  }

  #[test]
  fn invalid_request_displays_message() {
    let e = HttpError::InvalidRequest("missing host".into());
    assert!(e.to_string().contains("missing host"));
    assert!(std::error::Error::source(&e).is_none());
  }

  #[test]
  fn clone_keeps_the_variant() {
    let e = HttpError::BodyTooLarge { len: 2, max: 1 }.clone();
    assert!(matches!(e, HttpError::BodyTooLarge { len: 2, max: 1 }));
    let e = HttpError::InvalidRequest("x".into()).clone();
    assert!(matches!(e, HttpError::InvalidRequest(ref m) if m == "x"));
  }
}
