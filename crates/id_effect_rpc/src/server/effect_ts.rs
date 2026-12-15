//! Effect TS 4.2.1 unbatched JSON requests and terminal replies.

use std::fmt;

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use serde_json::{Number, json};

use crate::codec::StrictValue;
use crate::registry::is_valid_tag;
use crate::wire::WireExit;

/// Whether a JSON object's top-level `_tag` selects Effect TS. A malformed native request
/// must not reach the legacy decoder. Unrelated extra fields belong to the legacy format.
pub(crate) fn is_effect_ts_request(bytes: &[u8]) -> bool {
  const FIELD: &[u8] = b"\"_tag\"";
  // Escapes can spell the discriminator even when the literal field is absent.
  if !bytes.windows(FIELD.len()).any(|part| part == FIELD) && !bytes.contains(&b'\\') {
    return false;
  }
  serde_json::from_slice::<RequestMarker>(bytes).is_ok_and(|marker| marker.0)
}

struct RequestMarker(bool);

#[derive(Deserialize)]
#[serde(field_identifier)]
enum EnvelopeField {
  #[serde(rename = "_tag")]
  Tag,
  #[serde(other)]
  Other,
}

impl<'de> Deserialize<'de> for RequestMarker {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    struct Probe;

    impl<'de> Visitor<'de> for Probe {
      type Value = RequestMarker;

      fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an RPC envelope object")
      }

      fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<RequestMarker, M::Error> {
        let mut native = false;
        while let Some(field) = map.next_key::<EnvelopeField>()? {
          if matches!(field, EnvelopeField::Tag) {
            let raw: &RawValue = map.next_value()?;
            // Preserve a Request marker even if another _tag follows it. The native decoder
            // rejects the duplicate rather than letting it become a legacy WireCall.
            native |= serde_json::from_str::<String>(raw.get()).is_ok_and(|tag| tag == "Request");
          } else {
            map.next_value::<IgnoredAny>()?;
          }
        }
        Ok(RequestMarker(native))
      }
    }

    deserializer.deserialize_map(Probe)
  }
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum RequestId {
  Number(Number),
  String(String),
}

#[derive(Deserialize)]
enum RequestTag {
  Request,
}

#[derive(Deserialize)]
pub(super) struct Request {
  #[serde(rename = "_tag")]
  _kind: RequestTag,
  pub(super) id: RequestId,
  tag: String,
  pub(super) payload: StrictValue,
  // Effect's per-call headers cannot supply or override the real HTTP request headers.
  #[serde(rename = "headers")]
  _headers: Vec<(String, String)>,
  #[serde(default)]
  discard: bool,
  #[serde(default, rename = "isNotification")]
  is_notification: bool,
}

impl Request {
  pub(super) fn decode(bytes: &[u8]) -> Result<Self, &'static str> {
    let request: Self =
      serde_json::from_slice(bytes).map_err(|_| "malformed Effect TS RPC request")?;
    if request.discard || request.is_notification {
      return Err("the Effect TS RPC endpoint requires one request with a reply");
    }
    Ok(request)
  }

  pub(super) fn procedure(&self) -> Result<(&str, u32), &'static str> {
    const INVALID: &str =
      "the Effect TS RPC tag must end with a positive decimal version, e.g. Service.method@1";
    let (tag, suffix) = self.tag.rsplit_once('@').ok_or(INVALID)?;
    if !is_valid_tag(tag) || suffix.starts_with('0') || !suffix.bytes().all(|b| b.is_ascii_digit())
    {
      return Err(INVALID);
    }
    let version = suffix.parse::<u32>().map_err(|_| INVALID)?;
    Ok((tag, version))
  }
}

pub(super) fn encode_reply(id: RequestId, exit: WireExit) -> Vec<u8> {
  let exit = match exit {
    WireExit::Success { value } => json!({ "_tag": "Success", "value": value }),
    WireExit::Failure { error } => {
      json!({ "_tag": "Failure", "cause": [{ "_tag": "Fail", "error": error }] })
    }
  };
  // Effect's HTTP JSON transport accepts an array of messages, including a single exit.
  serde_json::to_vec(&[json!({ "_tag": "Exit", "requestId": id, "exit": exit })])
    .unwrap_or_default()
}
