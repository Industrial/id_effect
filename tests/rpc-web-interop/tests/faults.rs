//! The failure paths of the browser transports and of the fetch client, against the native server
//! of this crate: its real procedures, and its test-only routes (`/test-only`, see
//! `rpc_web_interop::test_paths`) that drop connections, close sockets, break frames, redirect or
//! answer late on purpose. Every test checks what the caller sees: the error, the exit, the items
//! before it, and whether the client is still usable.
//!
//! Run it with `tests/rpc-web-interop/run.sh` (inside `devenv shell`), which compiles the server's
//! URL in as `ID_EFFECT_RPC_INTEROP_URL`. Without that variable every test prints why and returns.
#![cfg(target_arch = "wasm32")]

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use id_effect::{Cause, Effect, Exit, HNil, Never};
use id_effect_platform_core::error::HttpError;
use id_effect_platform_core::http::{HttpClient, HttpClientService, HttpRequest};
use id_effect_platform_web::FetchHttpClient;
use id_effect_platform_web::http::SsrfPolicy;
use id_effect_rpc_client::RpcClientError;
use id_effect_rpc_client::client::{CallEvent, RpcClient, RpcClientConfig};
use id_effect_rpc_client::codec::CodecId;
use id_effect_rpc_client::contract::ProcedureKind;
use id_effect_rpc_client::service::{
  FrameStream, RpcTransport, TransportCall, TransportError, call_unary,
};
use id_effect_rpc_client::transport::web::{
  EventSourceCall, EventSourceTransport, FetchTransport, WebWsCall, WebWsClient, WebWsConfig,
};
use id_effect_rpc_client::wire::{Frame, FrameKind, WireExit};
use rpc_web_interop::test_paths::{PREFIX, ndjson, sse, ws};
use rpc_web_interop::{COUNT, DOUBLE, FEED, GREET, SUM};
use serde_json::{Value, json};
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

/// The server's base URL, compiled in by `run.sh`.
const URL: Option<&str> = option_env!("ID_EFFECT_RPC_INTEROP_URL");

/// The base URL with the runtime installed, or `None` (the test does not run).
fn base() -> Option<&'static str> {
  // The tests of this binary share one wasm instance: the first installs.
  let _ = id_effect_wasm::install();
  if URL.is_none() {
    web_sys::console::log_1(
      &"rpc-web-interop: ID_EFFECT_RPC_INTEROP_URL is not set at build time; run tests/rpc-web-interop/run.sh"
        .into(),
    );
  }
  URL
}

/// The fetch client, allowed to call the loopback server.
fn loopback_fetch() -> FetchHttpClient {
  FetchHttpClient::with_policy(SsrfPolicy::new().allow_hosts(["127.0.0.1", "localhost"]))
}

fn http() -> HttpClientService {
  HttpClientService(Arc::new(loopback_fetch()))
}

/// An RPC client whose URLs lead to the test-only routes.
fn test_only(base: &str) -> RpcClient {
  RpcClient::new(format!("{base}{PREFIX}"))
}

/// The WebSocket URL of a scripted socket.
fn script_url(base: &str, path: &str) -> String {
  format!("{}{path}", base.replacen("http://", "ws://", 1))
}

fn ws_url(base: &str) -> String {
  RpcClientConfig::new(base).ws_url()
}

async fn run<A: Send + 'static, E: Send + std::fmt::Debug + 'static>(
  eff: Effect<A, E>,
) -> Result<A, E> {
  match id_effect_wasm::runtime().run(eff).await {
    Exit::Success(a) => Ok(a),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(c) => panic!("unexpected cause: {c:?}"),
  }
}

fn call(tag: &str, kind: ProcedureKind, payload: Value) -> TransportCall {
  TransportCall {
    tag: tag.to_owned(),
    version: 1,
    kind,
    payload,
  }
}

/// Every frame of a stream, to its end (polled past the exit).
async fn frames(stream: FrameStream) -> Vec<Frame> {
  stream.collect().await
}

/// The item values of `frames`, and the payload of the exit they end with.
fn split(frames: &[Frame]) -> (Vec<i64>, Value) {
  let (exit, items) = frames.split_last().expect("at least the exit");
  assert_eq!(exit.kind, FrameKind::Exit, "{frames:?}");
  let items = items
    .iter()
    .map(|f| {
      assert_eq!(f.kind, FrameKind::Item, "{frames:?}");
      f.payload.as_ref().and_then(Value::as_i64).expect("an i64")
    })
    .collect();
  (items, exit.payload.clone().unwrap_or_default())
}

fn transport_error(r: Result<impl std::fmt::Debug, RpcClientError>) -> String {
  match r {
    Err(RpcClientError::Transport(msg)) => msg,
    other => panic!("expected a transport error, got {other:?}"),
  }
}

/// The input of a client stream with no items: already ended.
fn no_items() -> tokio::sync::mpsc::Receiver<Value> {
  let (_ended, rx) = tokio::sync::mpsc::channel(1);
  rx
}

async fn sleep_ms(ms: u32) {
  gloo_timers::future::TimeoutFuture::new(ms).await;
}

/// The next `n` item values of a WebSocket call.
async fn take(call: &mut WebWsCall, n: usize) -> Vec<i64> {
  let mut items = Vec::with_capacity(n);
  while items.len() < n {
    match call.next().await {
      Some(CallEvent::Item { value, .. }) => items.push(value.as_i64().expect("an i64")),
      other => panic!("expected an item after {items:?}, got {other:?}"),
    }
  }
  items
}

/// The rest of a call's items, and its exit.
async fn to_exit(call: &mut WebWsCall) -> (Vec<i64>, Result<Value, RpcClientError>) {
  let mut items = Vec::new();
  loop {
    match call.next().await {
      Some(CallEvent::Item { value, .. }) => items.push(value.as_i64().expect("an i64")),
      Some(CallEvent::Exit(result)) => return (items, result),
      None => panic!("the call ended without an exit after {items:?}"),
    }
  }
}

/// Whether `call` yields nothing for `ms` milliseconds.
async fn quiet_for(call: &mut WebWsCall, ms: u32) -> bool {
  let next = Box::pin(call.next());
  let timer = Box::pin(sleep_ms(ms));
  matches!(
    futures_util::future::select(next, timer).await,
    futures_util::future::Either::Right(_)
  )
}

// -------------------------------------------------------------------------------------------
// The fetch client (id_effect_platform_web) against the test-only HTTP routes
// -------------------------------------------------------------------------------------------

#[wasm_bindgen_test]
async fn a_guarded_client_refuses_redirects_and_an_unguarded_one_follows_them() {
  let Some(base) = base() else { return };
  let url = format!("{base}{PREFIX}/redirect");
  match run(loopback_fetch().execute(HttpRequest::get(url.clone()))).await {
    Err(HttpError::InvalidRequest(msg)) => {
      assert!(
        msg.starts_with("fetch:") && msg.contains("redirect"),
        "{msg}"
      );
    }
    other => panic!("a guarded client must not follow a redirect: {other:?}"),
  }
  let followed = run(FetchHttpClient::dangerous_unguarded().execute(HttpRequest::get(url)))
    .await
    .unwrap();
  assert_eq!((followed.status, followed.body), (200, b"zzz".to_vec()));
}

#[wasm_bindgen_test]
async fn a_declared_length_over_the_cap_fails_before_the_body_is_read() {
  let Some(base) = base() else { return };
  let mut req = HttpRequest::get(format!("{base}{PREFIX}/bytes/100"));
  req.max_body_bytes = Some(10);
  // The declared length (100) is the error's, not the size of a chunk read so far.
  let err = run(loopback_fetch().execute(req.clone()))
    .await
    .unwrap_err();
  assert!(
    matches!(err, HttpError::BodyTooLarge { len: 100, max: 10 }),
    "{err:?}"
  );
  let streamed = run(loopback_fetch().execute_stream(req)).await.unwrap();
  assert_eq!(streamed.status, 200);
  let err = run(streamed.body.collect()).await.unwrap_err();
  assert!(
    matches!(err, HttpError::BodyTooLarge { len: 100, max: 10 }),
    "{err:?}"
  );
  // Under the cap the same route reads whole.
  let res = run(loopback_fetch().execute(HttpRequest::get(format!("{base}{PREFIX}/bytes/7"))))
    .await
    .unwrap();
  assert_eq!(res.body, b"zzzzzzz");
}

#[wasm_bindgen_test]
async fn a_response_without_a_body_reads_as_empty() {
  let Some(base) = base() else { return };
  let url = format!("{base}{PREFIX}/no-content");
  let res = run(loopback_fetch().execute(HttpRequest::get(url.clone())))
    .await
    .unwrap();
  assert_eq!(res.status, 204);
  assert!(res.body.is_empty());
  let streamed = run(loopback_fetch().execute_stream(HttpRequest::get(url)))
    .await
    .unwrap();
  assert_eq!(run(streamed.body.next_chunk()).await.unwrap(), None);
}

#[wasm_bindgen_test]
async fn the_deadline_aborts_a_late_answer() {
  let Some(base) = base() else { return };
  let url = format!("{base}{PREFIX}/slow");
  let client = loopback_fetch().with_timeout(Duration::from_millis(100));
  assert!(
    client
      .policy()
      .is_some_and(|p| p.allow_hosts.iter().any(|h| h == "127.0.0.1"))
  );
  let started = id_effect::time::Instant::now();
  match run(client.execute(HttpRequest::get(url.clone()))).await {
    Err(HttpError::InvalidRequest(msg)) => assert!(msg.starts_with("fetch:"), "{msg}"),
    other => panic!("expected the deadline to abort the request: {other:?}"),
  }
  // Well before the server's answer (SLOW_MS).
  assert!(started.elapsed() < Duration::from_millis(2_000));
  // A request's own deadline beats the client's.
  let mut req = HttpRequest::get(url);
  req.timeout = Some(Duration::from_millis(50));
  let err = run(loopback_fetch().execute_stream(req)).await.unwrap_err();
  assert!(matches!(err, HttpError::InvalidRequest(_)), "{err:?}");
}

// -------------------------------------------------------------------------------------------
// WebSocket: scripted sockets
// -------------------------------------------------------------------------------------------

#[wasm_bindgen_test]
async fn connecting_fails_on_a_bad_url_a_missing_hello_or_another_subprotocol() {
  let Some(base) = base() else { return };
  // A scheme a WebSocket cannot have: the constructor throws (a relative URL would resolve
  // against the page instead).
  let msg = transport_error(WebWsClient::connect("ftp://127.0.0.1/rpc/ws").await);
  assert!(
    msg.starts_with("websocket ftp://127.0.0.1/rpc/ws:"),
    "{msg}"
  );
  // Closed before any hello: the connect ends (it used to wait forever).
  let msg = transport_error(WebWsClient::connect(&script_url(base, ws::NO_HELLO)).await);
  assert!(msg.contains("did not greet"), "{msg}");
  // An upgrade that selected none of the offered subprotocols: Chromium fails it itself (the
  // socket closes before the hello), Firefox opens it and the client's own check refuses it.
  let msg = transport_error(WebWsClient::connect(&script_url(base, ws::NO_SUBPROTOCOL)).await);
  assert!(
    msg.contains("did not greet") || msg == "the server picked the subprotocol \"\"",
    "{msg}"
  );
}

#[wasm_bindgen_test]
async fn a_socket_the_server_closes_ends_the_open_calls() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&script_url(base, ws::CLOSE_AFTER_ITEM))
    .await
    .expect("connect");
  assert_eq!(client.codec(), CodecId::Json);
  assert!(!client.config().is_resumable());
  let mut open = client.open("Any.stream", Value::Null, None).unwrap();
  assert_eq!(take(&mut open, 1).await, [1]);
  let (rest, exit) = to_exit(&mut open).await;
  assert!(rest.is_empty());
  assert!(transport_error(exit).contains("closed"));
  // Read to its end: nothing more.
  assert!(open.next().await.is_none());
  assert!(!client.is_connected());
  assert!(format!("{client:?}").contains("connected: false"));
  // Nothing opens on a lost socket, and nothing is sent on it.
  assert!(transport_error(client.open(GREET, json!("x"), None)).contains("closed"));
  assert!(open.cancel().is_err());
  // The same through `RpcTransport`: the stream ends with a `Cancelled` exit.
  let client = WebWsClient::connect(&script_url(base, ws::CLOSE_AFTER_ITEM))
    .await
    .expect("connect");
  let stream = client
    .server_stream(call_kind("Any.stream", ProcedureKind::ServerStream))
    .await
    .unwrap();
  let (items, exit) = split(&frames(stream).await);
  assert_eq!(items, [1]);
  assert_eq!(exit["error"]["_tag"], "Cancelled");
  // A generated client's call on the lost socket fails as a transport error.
  let err = client
    .unary(call(GREET, ProcedureKind::Query, json!("x")))
    .await
    .unwrap_err();
  assert!(matches!(err, TransportError::Io(_)), "{err:?}");
}

fn call_kind(tag: &str, kind: ProcedureKind) -> TransportCall {
  call(tag, kind, Value::Null)
}

#[wasm_bindgen_test]
async fn a_resumable_stream_outlives_a_closed_socket_until_the_client_closes() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect_with(
    &script_url(base, ws::CLOSE_AFTER_ITEM),
    WebWsConfig::new().resumable(true),
  )
  .await
  .expect("connect");
  assert!(client.config().is_resumable());
  let mut call = client
    .open_kind(
      ProcedureKind::ServerStream,
      "Any.stream",
      None,
      Value::Null,
      None,
    )
    .unwrap();
  assert_eq!(take(&mut call, 1).await, [1]);
  // The socket is gone, the server stream waits for a reconnect.
  assert!(quiet_for(&mut call, 150).await);
  assert!(!client.is_connected());
  // Closing ends it, and a closed client does not reconnect.
  client.close();
  let (rest, exit) = to_exit(&mut call).await;
  assert!(rest.is_empty());
  assert!(transport_error(exit).contains("closed"));
  assert!(transport_error(client.reconnect().await).contains("closed"));
}

#[wasm_bindgen_test]
async fn a_binary_message_breaks_the_connection() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&script_url(base, ws::BINARY))
    .await
    .expect("connect");
  let mut call = client.open("Any.query", Value::Null, None).unwrap();
  let (items, exit) = to_exit(&mut call).await;
  assert!(items.is_empty());
  assert!(transport_error(exit).contains("closed"));
  assert!(!client.is_connected());
}

#[wasm_bindgen_test]
async fn pings_are_answered_and_stray_frames_ignored() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&script_url(base, ws::CHATTER))
    .await
    .expect("connect");
  // The exit is `true` only if the client answered the ping before the call.
  assert_eq!(
    client.call("Any.query", Value::Null).await.unwrap(),
    json!(true)
  );
}

// -------------------------------------------------------------------------------------------
// WebSocket: the real server
// -------------------------------------------------------------------------------------------

#[wasm_bindgen_test]
async fn generated_client_calls_over_the_websocket_refusals_client_streams_and_lost_streams() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&ws_url(base)).await.expect("connect");
  // An unknown procedure: the server's refusal, not an exit.
  let err = client
    .unary(call("Interop.nope", ProcedureKind::Query, Value::Null))
    .await
    .unwrap_err();
  assert!(matches!(err, TransportError::Refused { .. }), "{err:?}");
  // A client stream, its items fed while the exit is awaited.
  let (tx, rx) = tokio::sync::mpsc::channel(16);
  for n in 1..=10 {
    tx.try_send(json!(n)).unwrap();
  }
  drop(tx);
  let sum = RpcTransport::client_stream(&client, call_kind(SUM, ProcedureKind::ClientStream), rx)
    .await
    .unwrap();
  assert_eq!(sum, WireExit::Success { value: json!(55) });
  // A server stream whose socket is lost: the items so far, then a `Cancelled` exit.
  let mut stream = client
    .server_stream(call(COUNT, ProcedureKind::ServerStream, json!(1000)))
    .await
    .unwrap();
  let first = stream.next().await.expect("an item");
  assert_eq!(first.payload, Some(json!(1)));
  client.disconnect();
  let (items, exit) = split(&frames(stream).await);
  assert_eq!(items, (2..2 + items.len() as i64).collect::<Vec<_>>());
  assert_eq!(exit["error"]["_tag"], "Cancelled");
  // Nothing more goes out on the lost socket.
  let err = RpcTransport::client_stream(
    &client,
    call_kind(SUM, ProcedureKind::ClientStream),
    no_items(),
  )
  .await
  .unwrap_err();
  assert!(matches!(err, TransportError::Io(_)), "{err:?}");
}

#[wasm_bindgen_test]
async fn generated_unary_and_client_stream_calls_take_the_exit_as_it_comes() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&ws_url(base)).await.expect("connect");
  // A unary call of a procedure the server streams: the items are skipped, the exit is the
  // answer.
  let exit = client
    .unary(call(COUNT, ProcedureKind::Query, json!(3)))
    .await
    .unwrap();
  assert!(matches!(exit, WireExit::Success { .. }), "{exit:?}");
  // A refused client stream answers at once: its input is never ended here (`tx` lives to the
  // end of the test), so waiting for it would hang.
  let (tx, rx) = tokio::sync::mpsc::channel::<Value>(1);
  let err = RpcTransport::client_stream(
    &client,
    call_kind("Interop.nope", ProcedureKind::ClientStream),
    rx,
  )
  .await
  .unwrap_err();
  assert!(matches!(err, TransportError::Refused { .. }), "{err:?}");
  drop(tx);
}

#[wasm_bindgen_test]
async fn a_client_stream_whose_socket_is_lost_while_feeding_ends_cancelled() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&ws_url(base)).await.expect("connect");
  let (tx, rx) = tokio::sync::mpsc::channel(4);
  tx.try_send(json!(1)).unwrap();
  let exit = RpcTransport::client_stream(&client, call_kind(SUM, ProcedureKind::ClientStream), rx);
  let lose = {
    let client = client.clone();
    async move {
      sleep_ms(50).await;
      client.disconnect();
      // The feeder is still waiting for items: the next one cannot be sent.
      let _ = tx.send(json!(2)).await;
      tx
    }
  };
  let (exit, _tx) = futures_util::future::join(exit, lose).await;
  match exit {
    Ok(WireExit::Failure { error }) => assert_eq!(error["_tag"], "Cancelled"),
    other => panic!("expected a Cancelled exit, got {other:?}"),
  }
}

#[wasm_bindgen_test]
async fn calls_cancel_finish_and_drop_on_a_live_socket() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&ws_url(base)).await.expect("connect");
  // `cancel`: the server interrupts the call and its exit says so.
  let mut call = client.open(COUNT, json!(1000), None).unwrap();
  assert_eq!(take(&mut call, 1).await, [1]);
  call.cancel().unwrap();
  let (_, exit) = to_exit(&mut call).await;
  assert_eq!(exit.unwrap_err().failure_tag(), Some("Cancelled"));
  assert!(call.next().await.is_none());
  assert!(format!("{call:?}").contains("done: true"));
  // `finish` skips the items; a call whose exit was read has nothing left to finish.
  let short = client.open(COUNT, json!(5), None).unwrap();
  let other = client.open(COUNT, json!(1), None).unwrap();
  assert!(other.id().get() > short.id().get());
  assert!(short.finish().await.is_ok());
  let mut other = other;
  assert!(to_exit(&mut other).await.1.is_ok());
  assert!(transport_error(other.finish().await).contains("closed"));
  // Dropping a call mid-stream cancels it; the socket carries on.
  let mut dropped = client.open(COUNT, json!(1000), None).unwrap();
  assert_eq!(take(&mut dropped, 2).await, [1, 2]);
  drop(dropped);
  assert_eq!(
    client.call(GREET, json!("still")).await.unwrap(),
    json!("Hello, still!")
  );
  assert!(format!("{client:?}").contains("calls: 0"));
  // Input on a lost socket fails.
  let input = client.open(SUM, Value::Null, None).unwrap();
  client.disconnect();
  assert!(transport_error(input.send(json!(1)).await).contains("closed"));
  assert!(transport_error(input.end()).contains("closed"));
}

#[wasm_bindgen_test]
async fn a_two_way_stream_resumes_across_a_reconnect() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect_with(&ws_url(base), WebWsConfig::new().resumable(true))
    .await
    .expect("connect");
  let mut call = client
    .open_kind(ProcedureKind::Bidi, DOUBLE, None, Value::Null, None)
    .unwrap();
  for n in 1..=5 {
    call.send(json!(n)).await.unwrap();
  }
  let mut seen = take(&mut call, 5).await;
  client.disconnect();
  let resumed = client.reconnect().await.expect("reconnect");
  assert!(resumed.adopted, "{resumed:?}");
  assert_eq!(resumed.calls, 1);
  for n in 6..=10 {
    call.send(json!(n)).await.unwrap();
  }
  call.end().unwrap();
  let (rest, exit) = to_exit(&mut call).await;
  exit.unwrap();
  seen.extend(rest);
  assert_eq!(seen, (1..=10).map(|n| n * 2).collect::<Vec<_>>());
}

#[wasm_bindgen_test]
async fn items_queued_before_a_resume_are_read_after_it_without_a_gap() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect_with(&ws_url(base), WebWsConfig::new().resumable(true))
    .await
    .expect("connect");
  let mut call = client
    .open_kind(ProcedureKind::ServerStream, COUNT, None, json!(60), None)
    .unwrap();
  // Unread, the stream fills its credit window and the server waits.
  sleep_ms(600).await;
  client.disconnect();
  let resumed = client.reconnect().await.expect("reconnect");
  assert!(resumed.adopted, "{resumed:?}");
  let (items, exit) = to_exit(&mut call).await;
  exit.unwrap();
  assert_eq!(items, (1..=60).collect::<Vec<_>>());
}

// -------------------------------------------------------------------------------------------
// fetch (NDJSON)
// -------------------------------------------------------------------------------------------

#[wasm_bindgen_test]
async fn ndjson_streams_that_break_off_or_break_the_format_end_cancelled() {
  let Some(base) = base() else { return };
  let transport = FetchTransport::new(test_only(base), http());
  for (tag, expected) in [
    (ndjson::CUT, vec![1]),
    (ndjson::JUNK, vec![1]),
    (ndjson::HUGE, vec![]),
  ] {
    let stream = transport
      .server_stream(call_kind(tag, ProcedureKind::ServerStream))
      .await
      .unwrap();
    let (items, exit) = split(&frames(stream).await);
    assert_eq!(items, expected, "{tag}");
    assert_eq!(exit["error"]["_tag"], "Cancelled", "{tag}");
  }
}

#[wasm_bindgen_test]
async fn ndjson_streams_the_server_refuses_or_answers_without_streaming() {
  let Some(base) = base() else { return };
  let transport = FetchTransport::new(RpcClient::new(base), http());
  // An input that does not decode: the stream is only its failed exit.
  let stream = transport
    .server_stream(call(
      COUNT,
      ProcedureKind::ServerStream,
      json!("not an int"),
    ))
    .await
    .unwrap();
  let (items, exit) = split(&frames(stream).await);
  assert!(items.is_empty());
  assert_eq!(exit["_tag"], "Failure", "{exit}");
  // An unknown procedure is refused.
  let err = transport
    .server_stream(call_kind("Interop.nope", ProcedureKind::ServerStream))
    .await
    .err()
    .expect("refused");
  assert!(
    matches!(err, TransportError::Refused { status: 404, .. }),
    "{err:?}"
  );
}

#[wasm_bindgen_test]
async fn ndjson_streams_answered_with_a_result_or_a_broken_refusal() {
  let Some(base) = base() else { return };
  let transport = FetchTransport::new(test_only(base), http());
  assert!(format!("{transport:?}").contains(PREFIX));
  // A non-200 answer whose body is the call's result: a stream of that one exit.
  let stream = transport
    .server_stream(call_kind(ndjson::ANSWERED, ProcedureKind::ServerStream))
    .await
    .unwrap();
  let (items, exit) = split(&frames(stream).await);
  assert!(items.is_empty());
  assert_eq!(
    exit,
    json!({"_tag": "Failure", "error": {"_tag": "Unstreamed"}})
  );
  // A refusal whose body cannot be read: the status alone.
  let err = transport
    .server_stream(call_kind(
      ndjson::BROKEN_REFUSAL,
      ProcedureKind::ServerStream,
    ))
    .await
    .err()
    .expect("refused");
  assert!(
    matches!(
      err,
      TransportError::Refused {
        status: 500,
        problem: None
      }
    ),
    "{err:?}"
  );
}

/// An `HttpClient` that dies (a defect, not a typed failure).
struct Dying;

impl HttpClient for Dying {
  fn execute(
    &self,
    _: HttpRequest,
  ) -> Effect<id_effect_platform_core::http::HttpResponse, HttpError> {
    id_effect::die("the client broke")
  }

  fn execute_stream(
    &self,
    _: HttpRequest,
  ) -> Effect<id_effect_platform_core::http::StreamingHttpResponse, HttpError> {
    id_effect::die("the client broke")
  }
}

#[wasm_bindgen_test]
async fn a_defect_of_the_http_client_is_a_transport_io_error() {
  let Some(base) = base() else { return };
  let transport = FetchTransport::new(RpcClient::new(base), HttpClientService(Arc::new(Dying)));
  let err = transport
    .server_stream(call(COUNT, ProcedureKind::ServerStream, json!(1)))
    .await
    .err()
    .expect("the client died");
  assert!(
    matches!(&err, TransportError::Io(msg) if msg == "the http client failed"),
    "{err:?}"
  );
  let err = transport
    .client_stream(call_kind(SUM, ProcedureKind::ClientStream), no_items())
    .await
    .unwrap_err();
  assert!(
    matches!(&err, TransportError::Io(msg) if msg == "the http client failed"),
    "{err:?}"
  );
}

#[wasm_bindgen_test]
async fn a_failing_fetch_is_a_transport_io_error() {
  let Some(_) = base() else { return };
  // Port 1 is on every browser's blocked-port list: `fetch` rejects without a connection.
  let transport = FetchTransport::new(RpcClient::new("http://127.0.0.1:1"), http());
  let err = transport
    .server_stream(call(COUNT, ProcedureKind::ServerStream, json!(1)))
    .await
    .err()
    .expect("no server");
  assert!(
    matches!(&err, TransportError::Io(msg) if msg.contains("fetch:")),
    "{err:?}"
  );
  let (tx, rx) = tokio::sync::mpsc::channel(1);
  tx.try_send(json!(1)).unwrap();
  drop(tx);
  let err = transport
    .client_stream(call_kind(SUM, ProcedureKind::ClientStream), rx)
    .await
    .unwrap_err();
  assert!(
    matches!(&err, TransportError::Io(msg) if msg.contains("fetch:")),
    "{err:?}"
  );
}

// -------------------------------------------------------------------------------------------
// EventSource
// -------------------------------------------------------------------------------------------

#[wasm_bindgen_test]
async fn an_event_source_server_stream_that_drops_ends_with_a_transport_error() {
  let Some(base) = base() else { return };
  let rpc = test_only(base);
  let mut call = EventSourceCall::server_stream(&rpc, sse::DROP_STREAM, &Value::Null)
    .await
    .unwrap();
  match call.next().await {
    Some(CallEvent::Item { value, cursor }) => {
      assert_eq!((value, cursor), (json!(1), None));
    }
    other => panic!("expected the item, got {other:?}"),
  }
  match call.next().await {
    Some(CallEvent::Exit(exit)) => assert!(transport_error(exit).contains("lost")),
    other => panic!("expected the exit, got {other:?}"),
  }
  assert!(call.next().await.is_none());
  // As frames, the lost stream ends `Cancelled`.
  let transport = EventSourceTransport::new(rpc, http());
  let stream = transport
    .server_stream(call_kind(sse::DROP_STREAM, ProcedureKind::ServerStream))
    .await
    .unwrap();
  let (items, exit) = split(&frames(stream).await);
  assert_eq!(items, [1]);
  assert_eq!(exit["error"]["_tag"], "Cancelled");
}

#[wasm_bindgen_test]
async fn an_event_source_subscription_resumes_after_a_dropped_connection() {
  let Some(base) = base() else { return };
  let mut call = EventSourceCall::subscription(&test_only(base), sse::DROP_FEED, &Value::Null)
    .await
    .unwrap();
  let mut items = Vec::new();
  let resumed = loop {
    match call.next().await {
      Some(CallEvent::Item { value, .. }) => items.push(value.as_i64().unwrap()),
      Some(CallEvent::Exit(result)) => break result.unwrap(),
      None => panic!("no exit"),
    }
  };
  // The browser reconnected with the last cursor, and the server went on after it.
  assert_eq!(resumed, json!(true));
  assert_eq!(items, (1..=sse::FEED_LAST as i64).collect::<Vec<_>>());
  let last = call.last_cursor().expect("a cursor");
  assert_eq!(last.position, sse::FEED_LAST);
  assert!(format!("{call:?}").contains("done: true"));
}

#[wasm_bindgen_test]
async fn an_event_source_stream_that_fails_carries_the_typed_failure() {
  let Some(base) = base() else { return };
  let rpc = test_only(base);
  let mut call = EventSourceCall::server_stream(&rpc, sse::FAIL_STREAM, &Value::Null)
    .await
    .unwrap();
  assert!(matches!(call.next().await, Some(CallEvent::Item { .. })));
  match call.next().await {
    Some(CallEvent::Exit(Err(err))) => assert_eq!(err.failure_tag(), Some("Boom")),
    other => panic!("expected the failure, got {other:?}"),
  }
  let transport = EventSourceTransport::new(rpc, http());
  let stream = transport
    .server_stream(call_kind(sse::FAIL_STREAM, ProcedureKind::ServerStream))
    .await
    .unwrap();
  let (items, exit) = split(&frames(stream).await);
  assert_eq!(items, [1]);
  assert_eq!(exit, json!({"_tag": "Failure", "error": {"_tag": "Boom"}}));
}

#[wasm_bindgen_test]
async fn event_source_close_bad_urls_and_generated_unary_calls() {
  let Some(base) = base() else { return };
  let rpc = RpcClient::new(base);
  // Closed by the caller: the queued events, then an exit saying the stream ended without one.
  let mut feed = EventSourceCall::subscription(&rpc, FEED, &json!(1000))
    .await
    .unwrap();
  assert!(matches!(feed.next().await, Some(CallEvent::Item { .. })));
  feed.close();
  let exit = loop {
    match feed.next().await {
      Some(CallEvent::Item { .. }) => {}
      Some(CallEvent::Exit(exit)) => break exit,
      None => panic!("no exit"),
    }
  };
  assert!(transport_error(exit).contains("without an exit"));
  // A URL the browser cannot parse does not open.
  let msg = transport_error(
    EventSourceCall::server_stream(&RpcClient::new("http://["), COUNT, &json!(1)).await,
  );
  assert!(msg.starts_with("event source http://["), "{msg}");
  // A generated client's subscription with no cursor goes over `EventSource`.
  let transport = EventSourceTransport::new(rpc, http());
  let stream = transport
    .subscribe(call(FEED, ProcedureKind::Subscription, json!(3)), None)
    .await
    .unwrap();
  let (items, exit) = split(&frames(stream).await);
  assert_eq!(items, [1, 2, 3]);
  assert_eq!(exit["_tag"], "Success");
  // Its query goes over `POST`.
  let greeted = run(call_unary::<_, String, String, Never, HNil>(
    &transport,
    ProcedureKind::Query,
    GREET,
    1,
    "EventSource".to_owned(),
    id_effect_rpc_client::WireSchema::new(id_effect::schema::string::<()>()),
    id_effect_rpc_client::WireSchema::new(id_effect::schema::string::<()>()),
  ))
  .await
  .unwrap();
  assert_eq!(greeted, "Hello, EventSource!");
  assert!(format!("{transport:?}").contains(base));
}
