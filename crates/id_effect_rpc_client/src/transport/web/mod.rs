//! The browser transports of the RPC client (feature `transport-web`, ADR 0017 §6): what the
//! native client does over tokio-tungstenite and reqwest, done over the browser's own APIs, so a
//! generated `<Trait>Client<T>` runs unchanged in a `wasm32-unknown-unknown` page on
//! `id_effect_wasm`.
//!
//! | Transport | Browser API | Kinds | Resume |
//! |---|---|---|---|
//! | [`WebWsClient`] | `WebSocket` (subprotocol `idrpc.json.v1`) | all six, multiplexed | server streams and two-way streams through the session replay buffer ([`WebWsClient::reconnect`]); subscriptions from their cursor in a new call |
//! | [`EventSourceTransport`] | `EventSource` (`GET {url}/{tag}`, `text/event-stream`) | queries and mutations over `POST`, server streams, subscriptions | subscriptions: the browser's own reconnect sends `Last-Event-ID`; an explicit cursor goes over `fetch` |
//! | [`FetchTransport`] | `fetch` through the `HttpClientService` port | queries and mutations (batched), server streams as NDJSON, client streams as an NDJSON body | none (plain HTTP) |
//!
//! The WebSocket client honours the server's credit backpressure both ways: it grants credits
//! back as a call's items are read (half a window at a time) and sends a client stream's or a
//! two-way stream's items only against credits the server granted. Frames are JSON text
//! messages; the postcard codec (`idrpc.postcard.v1`) is native only for now.
//!
//! [`FetchTransport`] and the `POST` half of [`EventSourceTransport`] call through the
//! `HttpClientService` port, so in the browser they need the fetch client of
//! `id_effect_platform_web` (`FetchHttpClient`). Every transport here runs its effects on the
//! process-wide runtime: call `id_effect_wasm::install()` once at start-up.
//!
//! **WebTransport is deferred.** The server serves RPC over WebTransport sessions (feature
//! `webtransport` of `id_effect_rpc_server`), but web-sys exposes the `WebTransport` API only
//! behind `--cfg=web_sys_unstable_apis`, and Firefox and Safari do not ship it with the
//! certificate-hash pinning a development server needs. A browser client over WebTransport is
//! left to a later release; the WebSocket covers every kind meanwhile.
//!
//! ```rust,no_run
//! # async fn demo() -> Result<(), id_effect_rpc_client::RpcClientError> {
//! use id_effect_rpc_client::transport::web::{WebWsClient, WebWsConfig};
//! use serde_json::json;
//!
//! let client =
//!   WebWsClient::connect_with("wss://api.example.com/rpc/ws", WebWsConfig::new().resumable(true))
//!     .await?;
//! assert_eq!(client.call("Greeter.greet", json!("Ada")).await?, json!("Hello, Ada!"));
//! # Ok(())
//! # }
//! ```

mod fetch;
mod sse;
mod ws;

pub use fetch::FetchTransport;
pub use sse::{EventSourceCall, EventSourceTransport};
pub use ws::{Resumed, WebWsCall, WebWsClient, WebWsConfig};

use wasm_bindgen::JsValue;

use crate::service::TransportError;
use crate::transport::REJECTED_TAG;
use crate::wire::{CallId, Frame, FrameKind, WireExit};

/// The message of a thrown JS value (an `Error`'s `message`, else its string form).
fn js_message(value: &JsValue) -> String {
  js_sys::Reflect::get(value, &JsValue::from_str("message"))
    .ok()
    .and_then(|m| m.as_string())
    .or_else(|| value.as_string())
    .unwrap_or_else(|| "a JavaScript exception".to_owned())
}

/// The `exit` of a call that lost its connection: `Cancelled` (the server interrupts it too).
fn lost(id: CallId) -> Frame {
  let exit = serde_json::json!({"_tag": "Failure", "error": {"_tag": "Cancelled"}});
  Frame::new(id, FrameKind::Exit).with_payload(exit)
}

/// A unary call's exit; a `Rejected` exit (unknown procedure, a guard) is the refusal.
fn unary_exit(frame: &Frame) -> Result<WireExit, TransportError> {
  let exit = frame
    .payload
    .clone()
    .and_then(|payload| serde_json::from_value::<WireExit>(payload).ok())
    .ok_or_else(|| TransportError::Protocol("malformed exit".to_owned()))?;
  match &exit {
    WireExit::Failure { error } if error["_tag"] == REJECTED_TAG => Err(TransportError::Refused {
      status: error["status"]
        .as_u64()
        .and_then(|s| u16::try_from(s).ok())
        .unwrap_or(400),
      problem: None,
    }),
    _ => Ok(exit),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn exits_of_lost_and_rejected_calls() {
    let id = CallId::new(3).unwrap();
    let gone = lost(id);
    assert_eq!(gone.kind, FrameKind::Exit);
    assert_eq!(gone.payload.unwrap()["error"]["_tag"], "Cancelled");
    let ok = Frame::new(id, FrameKind::Exit).with_payload(json!({"_tag": "Success", "value": 2}));
    assert_eq!(
      unary_exit(&ok).unwrap(),
      WireExit::Success { value: json!(2) }
    );
    let rejected = Frame::new(id, FrameKind::Exit)
      .with_payload(json!({"_tag": "Failure", "error": {"_tag": REJECTED_TAG, "status": 403}}));
    assert!(matches!(
      unary_exit(&rejected),
      Err(TransportError::Refused { status: 403, .. })
    ));
    let malformed = Frame::new(id, FrameKind::Exit);
    assert!(matches!(
      unary_exit(&malformed),
      Err(TransportError::Protocol(_))
    ));
  }
}
