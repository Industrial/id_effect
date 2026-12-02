//! The RFC 9457 Problem a server refuses a call with
//! ([`RpcClientError::Refused`](crate::RpcClientError::Refused),
//! [`TransportError::Refused`](crate::service::TransportError::Refused)).
//!
//! With feature `native` this is `id_effect_axum::route::Problem` itself, as at 0.13.0. Without
//! it (the browser build), it is a portable copy of that type's data: the same members, the
//! same JSON, no axum.
//!
//! ```rust
//! use http::StatusCode;
//! use id_effect_rpc_client::Problem;
//!
//! let problem: Problem =
//!   serde_json::from_str(r#"{"title":"Not Found","status":404,"detail":"unknown rpc procedure"}"#)
//!     .unwrap();
//! assert_eq!(problem.status, StatusCode::NOT_FOUND);
//! assert_eq!(problem.detail.as_deref(), Some("unknown rpc procedure"));
//! ```

#[cfg(feature = "native")]
pub use id_effect_axum::route::Problem;

#[cfg(not(feature = "native"))]
pub use portable::Problem;

#[cfg(not(feature = "native"))]
mod portable {
  use http::StatusCode;
  use serde::{Deserialize, Deserializer, Serialize, Serializer};
  use serde_json::{Map, Value};

  fn serialize_status<S: Serializer>(status: &StatusCode, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u16(status.as_u16())
  }

  fn deserialize_status<'de, D: Deserializer<'de>>(d: D) -> Result<StatusCode, D::Error> {
    let code = u16::deserialize(d)?;
    StatusCode::from_u16(code).map_err(serde::de::Error::custom)
  }

  fn about_blank() -> String {
    "about:blank".to_owned()
  }

  /// An RFC 9457 problem details object (the members of `id_effect_axum::route::Problem`).
  #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
  pub struct Problem {
    /// URI reference identifying the problem type (`about:blank` by default).
    #[serde(rename = "type", default = "about_blank")]
    pub type_uri: String,
    /// Short, human-readable summary of the problem type.
    #[serde(default)]
    pub title: String,
    /// HTTP status of this occurrence (serialized as a number).
    #[serde(
      serialize_with = "serialize_status",
      deserialize_with = "deserialize_status"
    )]
    pub status: StatusCode,
    /// Explanation specific to this occurrence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// URI reference identifying this occurrence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Every input issue (`{"in", "pointer", "message"}`; omitted when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<Value>,
    /// Further extension members, serialized at the top level.
    #[serde(flatten)]
    pub extensions: Map<String, Value>,
  }

  impl Problem {
    /// `about:blank` problem for `status`, titled with its reason phrase.
    pub fn new(status: StatusCode) -> Self {
      Self {
        type_uri: about_blank(),
        title: status.canonical_reason().unwrap_or_default().to_owned(),
        status,
        detail: None,
        instance: None,
        errors: Vec::new(),
        extensions: Map::new(),
      }
    }

    /// Set the `detail`.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
      self.detail = Some(detail.into());
      self
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use http::StatusCode;

  #[test]
  fn problems_read_and_write_rfc_9457_json() {
    let problem = Problem::new(StatusCode::FORBIDDEN).with_detail("no");
    let json = serde_json::to_value(&problem).unwrap();
    assert_eq!(json["status"], 403);
    assert_eq!(json["title"], "Forbidden");
    let back: Problem = serde_json::from_value(json).unwrap();
    assert_eq!(back.status, StatusCode::FORBIDDEN);
    assert_eq!(back.detail.as_deref(), Some("no"));
    assert!(serde_json::from_str::<Problem>(r#"{"status":1000}"#).is_err());
  }
}
