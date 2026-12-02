//! The client half of what `#[rpc::service]` generates against (ADR 0014 D11, design note §1).
//!
//! For `trait Greeter` the attribute emits `GreeterClient<T>`, the Rust client, generic over the
//! [`RpcTransport`] it calls through: [`HttpTransport`] (queries and mutations over `POST /rpc`,
//! through the `HttpClientService` port, so it runs wherever an `HttpClient` does: reqwest on
//! native, `fetch` in the browser) or the server's in-process `LocalTransport`
//! (`id_effect_rpc_server::service`). Each method returns an effect whose error is a
//! [`RpcCallError`] of the procedure's typed error.
//!
//! Everything of the contract half ([`types`], [`RpcSchema`], [`RpcErrorDecode`],
//! [`RpcService`], …) is re-exported from `id_effect_rpc_core::service`.
//!
//! ```rust
//! use id_effect_rpc_client::service::{BoxFuture, RpcTransport, TransportCall, TransportError};
//! use id_effect_rpc_client::wire::WireExit;
//!
//! // A transport only has to carry unary calls; the stream kinds answer `Unsupported`.
//! #[derive(Clone)]
//! struct Echo;
//!
//! impl RpcTransport for Echo {
//!   fn unary(&self, call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>> {
//!     Box::pin(async move { Ok(WireExit::Success { value: call.payload }) })
//!   }
//! }
//! # let _ = Echo;
//! ```

use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;

use futures_util::StreamExt as _;
use id_effect::{Effect, Stream, fail, from_async, succeed};
use serde_json::Value;
use tokio::sync::mpsc;

pub use id_effect_rpc_core::service::*;

use crate::Problem;
use crate::contract::ProcedureKind;
use crate::handler::WireSchema;
use crate::kinds::SubscriptionItem;
use crate::wire::{Cursor, Frame, FrameKind, INITIAL_CREDITS, InputIssue, RpcFailure, WireExit};

// ---------------------------------------------------------------------------------------------
// Call errors
// ---------------------------------------------------------------------------------------------

/// Why a generated client call failed.
#[derive(Debug, thiserror::Error)]
pub enum RpcCallError<E> {
  /// The procedure failed with a member of its error union.
  #[error("the procedure failed with a typed error")]
  Typed(E),
  /// A reserved failure (`InternalError`, `InvalidInput`, `DeadlineExceeded`, …).
  #[error("rpc failure {0:?}")]
  Failure(RpcFailure),
  /// A failure that is neither reserved nor a member of the union (a newer server).
  #[error("rpc error outside the procedure's union: {0}")]
  Unexpected(Value),
  /// The output (or a stream item) did not decode.
  #[error("rpc output does not decode ({} issues)", .0.len())]
  Decode(Vec<InputIssue>),
  /// The input did not encode.
  #[error("rpc input does not encode: {0}")]
  Encode(String),
  /// The call did not reach the procedure.
  #[error(transparent)]
  Transport(#[from] TransportError),
}

impl<E> RpcCallError<E> {
  /// The typed error, if the procedure failed with one.
  pub fn typed(&self) -> Option<&E> {
    match self {
      Self::Typed(e) => Some(e),
      _ => None,
    }
  }

  /// The reserved failure, if it is one.
  pub fn failure(&self) -> Option<&RpcFailure> {
    match self {
      Self::Failure(f) => Some(f),
      _ => None,
    }
  }
}

fn call_error<E: RpcErrorDecode>(error: Value) -> RpcCallError<E> {
  let reserved = error
    .get("_tag")
    .and_then(Value::as_str)
    .is_some_and(RpcFailure::is_reserved);
  if reserved {
    return match serde_json::from_value(error.clone()) {
      Ok(failure) => RpcCallError::Failure(failure),
      Err(_) => RpcCallError::Unexpected(error),
    };
  }
  match E::from_wire(&error) {
    Some(e) => RpcCallError::Typed(e),
    None => RpcCallError::Unexpected(error),
  }
}

fn exit_output<O: 'static, E: RpcErrorDecode>(
  exit: WireExit,
  output: &WireSchema<O>,
) -> Result<O, RpcCallError<E>> {
  match exit {
    WireExit::Success { value } => output.decode(&value).map_err(RpcCallError::Decode),
    WireExit::Failure { error } => Err(call_error(error)),
  }
}

// ---------------------------------------------------------------------------------------------
// Transports
// ---------------------------------------------------------------------------------------------

/// A boxed `Send` future.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
/// The frames of a running stream call: `item`… then one `exit`.
pub type FrameStream = Pin<Box<dyn futures_util::Stream<Item = Frame> + Send + 'static>>;
/// The encoded items a client sends; the sender closing ends the input.
pub type ItemReceiver = mpsc::Receiver<Value>;

/// One call as a transport sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct TransportCall {
  /// `"<Service>.<procedure>"`.
  pub tag: String,
  /// The service version.
  pub version: u32,
  /// The procedure's kind.
  pub kind: ProcedureKind,
  /// The encoded input (`null` for client streams and two-way streams).
  pub payload: Value,
}

/// Why a transport did not deliver a call.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
  /// The server refused the call before running it (unknown procedure 404, guard 401/403, …).
  #[error("refused with status {status}")]
  Refused {
    /// The HTTP status of the refusal.
    status: u16,
    /// The Problem body, when the transport has one.
    problem: Option<Box<Problem>>,
  },
  /// This transport does not carry calls of this kind.
  #[error("this transport does not carry {0} calls")]
  Unsupported(ProcedureKind),
  /// The connection failed.
  #[error("transport: {0}")]
  Io(String),
  /// The peer answered something that is not the RPC protocol.
  #[error("protocol: {0}")]
  Protocol(String),
}

fn unsupported<T: Send + 'static>(kind: ProcedureKind) -> BoxFuture<Result<T, TransportError>> {
  Box::pin(std::future::ready(Err(TransportError::Unsupported(kind))))
}

/// How a generated client reaches a server. Only [`RpcTransport::unary`] is required; the
/// stream kinds answer [`TransportError::Unsupported`] unless a transport carries them.
pub trait RpcTransport: Clone + Send + Sync + 'static {
  /// A query or mutation.
  fn unary(&self, call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>>;

  /// [`unary`](Self::unary) as an effect of the calling fiber (what the generated client runs).
  /// The default awaits `unary`; `HttpTransport` (feature `client`) overrides it so that the
  /// calls a program makes in the same tick join one batch window and go out as one request.
  fn unary_effect<R: Send + Sync + 'static>(
    &self,
    call: TransportCall,
  ) -> Effect<WireExit, TransportError, R> {
    let this = self.clone();
    from_async(move || this.unary(call))
  }

  /// A server stream.
  fn server_stream(&self, call: TransportCall) -> BoxFuture<Result<FrameStream, TransportError>> {
    unsupported(call.kind)
  }

  /// A client stream fed from `items`.
  fn client_stream(
    &self,
    call: TransportCall,
    items: ItemReceiver,
  ) -> BoxFuture<Result<WireExit, TransportError>> {
    drop(items);
    unsupported(call.kind)
  }

  /// A two-way stream fed from `items`.
  fn bidi(
    &self,
    call: TransportCall,
    items: ItemReceiver,
  ) -> BoxFuture<Result<FrameStream, TransportError>> {
    drop(items);
    unsupported(call.kind)
  }

  /// A subscription resuming after `after`.
  fn subscribe(
    &self,
    call: TransportCall,
    after: Option<Cursor>,
  ) -> BoxFuture<Result<FrameStream, TransportError>> {
    let _ = after;
    unsupported(call.kind)
  }
}

#[cfg(feature = "transport-web")]
pub(crate) use http_transport::decode_body;
pub use http_transport::{HttpHeaderError, HttpTransport};

mod http_transport {
  use crate::Problem;
  use id_effect::{Effect, Exit};
  use id_effect_config::{Secret, SecretString};
  use id_effect_platform_core::http::HttpClientService;

  use super::{BoxFuture, RpcTransport, TransportCall, TransportError};
  use crate::client::http::ExtraHeaders;
  use crate::client::{RPC_HEADER, RpcClient};
  use crate::wire::{WireCall, WireExit, WireResult};

  /// Headers an [`HttpTransport`] never lets a caller set: the CSRF header every `POST /rpc`
  /// carries (`x-rpc: 1`, ADR 0013 R9), the media type, and the framing and routing headers
  /// the HTTP client owns.
  const RESERVED: [&str; 6] = [
    RPC_HEADER,
    "content-type",
    "content-length",
    "transfer-encoding",
    "host",
    "connection",
  ];

  /// Why [`HttpTransport::with_header`] or [`HttpTransport::with_bearer`] refused a header.
  /// Values never appear in the error (they may be credentials).
  #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
  #[non_exhaustive]
  pub enum HttpHeaderError {
    /// The name is not an HTTP header name (RFC 9110 token).
    #[error("invalid http header name {0:?}")]
    InvalidName(String),
    /// The value holds a byte a header value cannot (a control character such as CR or LF,
    /// or a non-ASCII byte), or a bearer token is empty.
    #[error("invalid value for http header {name:?}")]
    InvalidValue {
      /// The (lower-case) header name.
      name: String,
    },
    /// The header is the transport's own: `x-rpc` (the CSRF rule), `content-type`, or a framing
    /// header (`content-length`, `transfer-encoding`, `host`, `connection`).
    #[error("http header {0:?} is reserved by the rpc transport")]
    Reserved(String),
  }

  /// A header value's bytes: visible ASCII, space and tab (what `http::HeaderValue::from_str`
  /// accepts), so no CR, LF or NUL can split the request.
  fn valid_value(value: &str) -> bool {
    value
      .bytes()
      .all(|b| b == b'\t' || (b' '..=b'~').contains(&b))
  }

  /// The lower-case form of a header name that is valid and not reserved.
  fn header_name(name: &str) -> Result<String, HttpHeaderError> {
    let parsed = http::HeaderName::from_bytes(name.as_bytes())
      .map_err(|_| HttpHeaderError::InvalidName(name.to_owned()))?;
    let name = parsed.as_str();
    if RESERVED.contains(&name) {
      return Err(HttpHeaderError::Reserved(name.to_owned()));
    }
    Ok(name.to_owned())
  }

  /// Queries and mutations over `POST /rpc` (the [`WireCall`] envelope, `v` = the service
  /// version) through id_effect_platform's HTTP client. The calls a generated client makes in
  /// the same tick go out as one batch request, by the rules of
  /// [`RpcClient::call`](crate::client::RpcClient::call) (at most
  /// [`CLIENT_BATCH_MAX_CALLS`](crate::client::http::CLIENT_BATCH_MAX_CALLS) calls and
  /// [`CLIENT_BATCH_MAX_BYTES`](crate::client::http::CLIENT_BATCH_MAX_BYTES) bytes; a call alone
  /// is a plain envelope); [`RpcTransport::unary`] sends one at once, on its own. The stream
  /// kinds go over the WebSocket and SSE transports.
  ///
  /// [`with_header`](Self::with_header) and [`with_bearer`](Self::with_bearer) add headers to
  /// every request (validated; `x-rpc` and `content-type` stay the transport's own, so the CSRF
  /// rule holds). `Debug` shows header names only.
  ///
  /// ```
  /// use id_effect_config::Secret;
  /// use id_effect_platform_core::http::HttpClientService;
  /// use id_effect_rpc_client::client::RpcClient;
  /// use id_effect_rpc_client::service::{HttpHeaderError, HttpTransport};
  ///
  /// # fn transport(http: HttpClientService) -> Result<HttpTransport, HttpHeaderError> {
  /// let transport = HttpTransport::new(RpcClient::new("https://api.example.com"), http)
  ///   .with_header("x-tenant", "acme")?
  ///   .with_bearer(Secret::new("s3cr3t".to_owned()))?;
  /// assert!(!format!("{transport:?}").contains("s3cr3t"));
  /// # Ok(transport)
  /// # }
  /// ```
  #[derive(Clone)]
  pub struct HttpTransport {
    client: RpcClient,
    http: HttpClientService,
    headers: ExtraHeaders,
  }

  impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
      f.debug_struct("HttpTransport")
        .field("url", &self.client.config().url())
        .field("headers", &self.headers.names())
        .finish_non_exhaustive()
    }
  }

  impl HttpTransport {
    /// Call the server `client` names through `http`.
    pub fn new(client: RpcClient, http: HttpClientService) -> Self {
      Self {
        client,
        http,
        headers: ExtraHeaders::default(),
      }
    }

    /// This transport with the header `name: value` on every request (replacing an earlier
    /// value of `name`; names are case-insensitive).
    ///
    /// # Errors
    ///
    /// [`HttpHeaderError::InvalidName`] when `name` is not a header name,
    /// [`HttpHeaderError::Reserved`] for `x-rpc`, `content-type` and the framing headers, and
    /// [`HttpHeaderError::InvalidValue`] when `value` holds a control character (CR, LF, …) or
    /// a non-ASCII byte.
    pub fn with_header(
      self,
      name: impl AsRef<str>,
      value: impl Into<String>,
    ) -> Result<Self, HttpHeaderError> {
      let name = header_name(name.as_ref())?;
      let value = value.into();
      if !valid_value(&value) {
        return Err(HttpHeaderError::InvalidValue { name });
      }
      let headers = self.headers.with_plain(name, value);
      Ok(Self { headers, ..self })
    }

    /// This transport with `authorization: Bearer <secret>` on every request. The token stays a
    /// [`Secret`] (zeroized on drop; `Debug` of the transport shows only the header name).
    ///
    /// # Errors
    ///
    /// [`HttpHeaderError::InvalidValue`] when the token is empty or holds a byte a header value
    /// cannot.
    pub fn with_bearer(self, secret: SecretString) -> Result<Self, HttpHeaderError> {
      let token = secret.expose();
      if token.is_empty() || !valid_value(token) {
        return Err(HttpHeaderError::InvalidValue {
          name: "authorization".to_owned(),
        });
      }
      let mut value = String::with_capacity(7 + token.len());
      value.push_str("Bearer ");
      value.push_str(token);
      let headers = self
        .headers
        .with_secret("authorization".to_owned(), Secret::new(value));
      Ok(Self { headers, ..self })
    }
  }

  pub(crate) fn decode_body(status: u16, body: &[u8]) -> Result<WireExit, TransportError> {
    if let Ok(result) = serde_json::from_slice::<WireResult>(body) {
      return Ok(result.exit);
    }
    if let Ok(problem) = serde_json::from_slice::<Problem>(body) {
      return Err(TransportError::Refused {
        status: problem.status.as_u16(),
        problem: Some(Box::new(problem)),
      });
    }
    if status == 200 {
      return Err(TransportError::Protocol(
        "a 200 response that is not an rpc result".to_owned(),
      ));
    }
    // A guard's own refusal (or a proxy's) without a Problem body.
    Err(TransportError::Refused {
      status,
      problem: None,
    })
  }

  impl RpcTransport for HttpTransport {
    fn unary_effect<R: Send + Sync + 'static>(
      &self,
      call: TransportCall,
    ) -> Effect<WireExit, TransportError, R> {
      self.client.call_value(
        &self.http,
        &self.headers,
        call.tag,
        call.version,
        call.payload,
      )
    }

    fn unary(&self, call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>> {
      let wire = WireCall::new(call.tag, call.payload).with_version(call.version);
      // A tag and a `serde_json::Value` always serialize.
      let body = serde_json::to_vec(&wire).unwrap_or_default();
      let req = self.headers.post(self.client.config().url(), body);
      let http = self.http.clone();
      Box::pin(async move {
        let exit = crate::run::run_effect(http.execute(req)).await;
        match exit {
          Exit::Success(resp) => decode_body(resp.status, &resp.body),
          Exit::Failure(cause) => Err(TransportError::Io(
            cause
              .fail_option()
              .map_or_else(|| "the http client failed".to_owned(), |e| e.to_string()),
          )),
        }
      })
    }
  }
}

// ---------------------------------------------------------------------------------------------
// Client calls (what the generated client methods call)
// ---------------------------------------------------------------------------------------------

/// The credit window of a two-way stream's input (items sent before the server grants more).
const WINDOW: usize = INITIAL_CREDITS as usize;

fn transport_call(tag: &str, version: u32, kind: ProcedureKind, payload: Value) -> TransportCall {
  TransportCall {
    tag: tag.to_owned(),
    version,
    kind,
    payload,
  }
}

/// A query or mutation.
pub fn call_unary<T, I, O, E, R>(
  transport: &T,
  kind: ProcedureKind,
  tag: &str,
  version: u32,
  input: I,
  input_schema: WireSchema<I>,
  output: WireSchema<O>,
) -> Effect<O, RpcCallError<E>, R>
where
  T: RpcTransport,
  I: 'static,
  O: Send + 'static,
  E: RpcErrorDecode + Send + 'static,
  R: Send + Sync + 'static,
{
  let payload = match input_schema.encode(input) {
    Ok(v) => v,
    Err(why) => return fail(RpcCallError::Encode(why)),
  };
  let call = transport_call(tag, version, kind, payload);
  transport
    .unary_effect(call)
    .map_err(RpcCallError::Transport)
    .flat_map(move |exit| match exit_output(exit, &output) {
      Ok(o) => succeed(o),
      Err(e) => fail(e),
    })
}

/// The decoded items of `frames` with their cursors; the `exit` frame ends the stream or fails
/// it with the call's error.
fn typed_items<O, E, R>(
  frames: FrameStream,
  item: WireSchema<O>,
) -> Stream<(Option<Cursor>, O), RpcCallError<E>, R>
where
  O: Send + 'static,
  E: RpcErrorDecode + Send + 'static,
  R: Send + Sync + 'static,
{
  Stream::unfold_effect(Some(frames), move |state: Option<FrameStream>| {
    let item = item.clone();
    from_async(move || async move {
      let Some(mut frames) = state else {
        return Ok(None);
      };
      loop {
        let Some(frame) = frames.next().await else {
          return Err(RpcCallError::Transport(TransportError::Protocol(
            "the stream ended without an exit frame".to_owned(),
          )));
        };
        let payload = frame.payload.unwrap_or(Value::Null);
        match frame.kind {
          FrameKind::Item => {
            let value = item.decode(&payload).map_err(RpcCallError::Decode)?;
            return Ok(Some(((frame.cursor, value), Some(frames))));
          }
          FrameKind::Exit => {
            let exit: WireExit = serde_json::from_value(payload)
              .map_err(|e| RpcCallError::Transport(TransportError::Protocol(e.to_string())))?;
            return match exit {
              WireExit::Success { .. } => Ok(None),
              WireExit::Failure { error } => Err(call_error(error)),
            };
          }
          _ => {}
        }
      }
    })
  })
}

/// A server stream.
#[allow(clippy::type_complexity)]
pub fn call_server_stream<T, I, O, E, R>(
  transport: &T,
  tag: &str,
  version: u32,
  input: I,
  input_schema: WireSchema<I>,
  item: WireSchema<O>,
) -> Effect<Stream<O, RpcCallError<E>, R>, RpcCallError<E>, R>
where
  T: RpcTransport,
  I: 'static,
  O: Send + 'static,
  E: RpcErrorDecode + Send + 'static,
  R: Send + Sync + 'static,
{
  let payload = match input_schema.encode(input) {
    Ok(v) => v,
    Err(why) => return fail(RpcCallError::Encode(why)),
  };
  let call = transport_call(tag, version, ProcedureKind::ServerStream, payload);
  let transport = transport.clone();
  from_async(move || async move {
    let frames = transport.server_stream(call).await?;
    Ok(typed_items(frames, item).map_serial(|(_, value)| value))
  })
}

/// A client stream sending `items`.
pub fn call_client_stream<T, I, O, E, R>(
  transport: &T,
  tag: &str,
  version: u32,
  items: Vec<I>,
  item_schema: WireSchema<I>,
  output: WireSchema<O>,
) -> Effect<O, RpcCallError<E>, R>
where
  T: RpcTransport,
  I: 'static,
  O: Send + 'static,
  E: RpcErrorDecode + Send + 'static,
  R: Send + Sync + 'static,
{
  let (tx, rx) = mpsc::channel(items.len().max(1));
  for item in items {
    match item_schema.encode(item) {
      // The channel holds every item.
      Ok(v) => drop(tx.try_send(v)),
      Err(why) => return fail(RpcCallError::Encode(why)),
    }
  }
  drop(tx);
  let call = transport_call(tag, version, ProcedureKind::ClientStream, Value::Null);
  let transport = transport.clone();
  from_async(move || async move {
    let exit = transport.client_stream(call, rx).await?;
    exit_output(exit, &output)
  })
}

/// The client's half of a two-way stream: send items with [`BidiSender::send`], drop it to
/// end the input. Up to 32 items wait unread while the output stream is not being pulled.
pub struct BidiSender<I, E> {
  tx: mpsc::Sender<Value>,
  schema: WireSchema<I>,
  error: PhantomData<fn() -> E>,
}

impl<I, E> std::fmt::Debug for BidiSender<I, E> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("BidiSender")
      .field("closed", &self.tx.is_closed())
      .finish()
  }
}

impl<I: 'static, E: Send + 'static> BidiSender<I, E> {
  /// Send one item.
  pub fn send<R: Send + Sync + 'static>(&self, item: I) -> Effect<(), RpcCallError<E>, R> {
    let value = match self.schema.encode(item) {
      Ok(v) => v,
      Err(why) => return fail(RpcCallError::Encode(why)),
    };
    let tx = self.tx.clone();
    from_async(move || async move {
      tx.send(value).await.map_err(|_| {
        RpcCallError::Transport(TransportError::Io(
          "the two-way stream is closed".to_owned(),
        ))
      })
    })
  }
}

/// A two-way stream: the sender of the client's items and the stream of the server's.
#[allow(clippy::type_complexity)]
pub fn call_bidi<T, I, O, E, R>(
  transport: &T,
  tag: &str,
  version: u32,
  input_schema: WireSchema<I>,
  output: WireSchema<O>,
) -> Effect<(BidiSender<I, E>, Stream<O, RpcCallError<E>, R>), RpcCallError<E>, R>
where
  T: RpcTransport,
  I: Send + 'static,
  O: Send + 'static,
  E: RpcErrorDecode + Send + 'static,
  R: Send + Sync + 'static,
{
  let call = transport_call(tag, version, ProcedureKind::Bidi, Value::Null);
  let transport = transport.clone();
  from_async(move || async move {
    let (tx, rx) = mpsc::channel(WINDOW);
    let frames = transport.bidi(call, rx).await?;
    let sender = BidiSender {
      tx,
      schema: input_schema,
      error: PhantomData,
    };
    Ok((
      sender,
      typed_items(frames, output).map_serial(|(_, value)| value),
    ))
  })
}

/// A subscription resuming after `after`; every item carries the cursor to resume after it.
#[allow(clippy::type_complexity)]
pub fn call_subscribe<T, I, O, E, R>(
  transport: &T,
  tag: &str,
  version: u32,
  input: I,
  after: Option<Cursor>,
  input_schema: WireSchema<I>,
  item: WireSchema<O>,
) -> Effect<Stream<SubscriptionItem<O>, RpcCallError<E>, R>, RpcCallError<E>, R>
where
  T: RpcTransport,
  I: 'static,
  O: Send + 'static,
  E: RpcErrorDecode + Send + 'static,
  R: Send + Sync + 'static,
{
  let payload = match input_schema.encode(input) {
    Ok(v) => v,
    Err(why) => return fail(RpcCallError::Encode(why)),
  };
  let call = transport_call(tag, version, ProcedureKind::Subscription, payload);
  let transport = transport.clone();
  from_async(move || async move {
    let frames = transport.subscribe(call, after).await?;
    Ok(typed_items(frames, item).map_serial(|(cursor, value)| SubscriptionItem { cursor, value }))
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::RpcError;
  use id_effect::Never;
  use serde_json::json;

  #[test]
  fn call_errors_sort_reserved_typed_and_unknown_failures() {
    let reserved: RpcCallError<RpcError> = call_error(json!({"_tag": "DeadlineExceeded"}));
    assert_eq!(reserved.failure(), Some(&RpcFailure::DeadlineExceeded));
    assert!(reserved.typed().is_none());
    let malformed: RpcCallError<RpcError> = call_error(json!({"_tag": "InternalError"}));
    assert!(matches!(malformed, RpcCallError::Unexpected(_)));
    let typed: RpcCallError<RpcError> = call_error(json!({"_tag": "NotFound", "message": "m"}));
    assert!(typed.typed().is_some());
    assert!(typed.failure().is_none());
    let other: RpcCallError<RpcError> = call_error(json!({"_tag": "Newer"}));
    assert!(other.to_string().contains("Newer"));
    let out: Result<i64, RpcCallError<Never>> =
      exit_output(WireExit::Success { value: json!("x") }, &types::i64());
    assert!(matches!(out, Err(RpcCallError::Decode(ref i)) if i.len() == 1));
    for e in [
      RpcCallError::<Never>::Encode("e".into()),
      RpcCallError::Transport(TransportError::Unsupported(ProcedureKind::Bidi)),
      RpcCallError::Transport(TransportError::Io("down".into())),
      RpcCallError::Transport(TransportError::Protocol("p".into())),
      RpcCallError::Transport(TransportError::Refused {
        status: 403,
        problem: None,
      }),
      RpcCallError::Typed(RpcError::not_found("x"))
        .typed()
        .map(|_| RpcCallError::Decode(vec![]))
        .unwrap(),
      RpcCallError::Failure(RpcFailure::Cancelled),
    ] {
      assert!(!e.to_string().is_empty());
    }
  }

  #[tokio::test]
  async fn transports_default_to_unsupported_kinds() {
    #[derive(Clone)]
    struct UnaryOnly;
    impl RpcTransport for UnaryOnly {
      fn unary(&self, _call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>> {
        Box::pin(async { Ok(WireExit::Success { value: Value::Null }) })
      }
    }
    let call = |kind| transport_call("A.b", 1, kind, Value::Null);
    let t = UnaryOnly;
    assert!(t.unary(call(ProcedureKind::Query)).await.is_ok());
    let (_tx, rx) = mpsc::channel(1);
    assert!(matches!(
      t.client_stream(call(ProcedureKind::ClientStream), rx).await,
      Err(TransportError::Unsupported(ProcedureKind::ClientStream))
    ));
    assert!(
      t.server_stream(call(ProcedureKind::ServerStream))
        .await
        .is_err()
    );
    let (_tx, rx) = mpsc::channel(1);
    assert!(t.bidi(call(ProcedureKind::Bidi), rx).await.is_err());
    assert!(
      t.subscribe(call(ProcedureKind::Subscription), None)
        .await
        .is_err()
    );
  }

  #[test]
  fn http_bodies_decode_as_results_problems_or_protocol_errors() {
    use super::http_transport::decode_body;
    let ok = decode_body(200, br#"{"tag":"A.b","exit":{"_tag":"Success","value":1}}"#).unwrap();
    assert_eq!(ok, WireExit::Success { value: json!(1) });
    let refused = decode_body(404, br#"{"status":404,"title":"Not Found"}"#).unwrap_err();
    assert!(matches!(
      refused,
      TransportError::Refused {
        status: 404,
        problem: Some(_)
      }
    ));
    let other = decode_body(502, b"gateway").unwrap_err();
    assert!(matches!(
      other,
      TransportError::Refused {
        status: 502,
        problem: None
      }
    ));
    let garbage = decode_body(200, b"gateway").unwrap_err();
    assert!(matches!(garbage, TransportError::Protocol(_)));
  }
}
