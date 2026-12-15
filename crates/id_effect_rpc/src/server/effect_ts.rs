//! Effect TS 4.2.1 unbatched JSON requests and terminal replies.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Number, json};

use crate::codec::StrictValue;
use crate::contract::Contract;
use crate::registry::RpcGroup;
use crate::wire::WireExit;

/// Why an Effect TS HTTP endpoint could not be configured.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EffectTsConfigError {
  /// The selected contract declares no queries or mutations.
  #[error("the Effect TS RPC contract has no queries or mutations")]
  NoUnaryProcedures,
  /// A native tag must select exactly one version.
  #[error("the Effect TS RPC contract selects `{tag}` more than once")]
  DuplicateTag {
    /// The ambiguous tag.
    tag: String,
  },
  /// A selected procedure is not registered at that version.
  #[error("the Effect TS RPC procedure `{tag}` version {version} is not registered")]
  UnknownProcedure {
    /// The selected tag.
    tag: String,
    /// The selected version.
    version: u32,
  },
  /// The selected contract and registered handler disagree about the kind or wire schemas.
  #[error("the Effect TS RPC contract for `{tag}` version {version} does not match the handler")]
  ContractMismatch {
    /// The selected tag.
    tag: String,
    /// The selected version.
    version: u32,
  },
}

#[derive(Debug)]
pub(super) struct EffectTs {
  versions: BTreeMap<String, u32>,
}

impl EffectTs {
  pub(super) fn new(group: &RpcGroup, contract: &Contract) -> Result<Self, EffectTsConfigError> {
    let mut versions = BTreeMap::new();
    for service in &contract.services {
      let version = service.version;
      for procedure in service.procedures.iter().filter(|p| p.kind.is_unary()) {
        let tag = format!("{}.{}", service.name, procedure.name);
        let Some(entry) = group.get_version(&tag, version) else {
          return Err(EffectTsConfigError::UnknownProcedure { tag, version });
        };
        let registered = entry.contract(&procedure.name);
        if registered.kind != procedure.kind
          || registered.input != procedure.input
          || registered.output != procedure.output
          || registered.error != procedure.error
        {
          return Err(EffectTsConfigError::ContractMismatch { tag, version });
        }
        if versions.insert(tag.clone(), version).is_some() {
          return Err(EffectTsConfigError::DuplicateTag { tag });
        }
      }
    }
    if versions.is_empty() {
      return Err(EffectTsConfigError::NoUnaryProcedures);
    }
    Ok(Self { versions })
  }

  pub(super) fn version(&self, tag: &str) -> Option<u32> {
    self.versions.get(tag).copied()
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
  pub(super) tag: String,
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
    if crate::batch::is_batch(bytes) {
      return Err("the Effect TS RPC endpoint does not accept batches");
    }
    let request: Self =
      serde_json::from_slice(bytes).map_err(|_| "malformed Effect TS RPC request")?;
    if request.discard || request.is_notification {
      return Err("the Effect TS RPC endpoint requires one request with a reply");
    }
    Ok(request)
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
