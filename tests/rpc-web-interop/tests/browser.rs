//! The Rust-wasm twin of `crates/id_effect_rpc/tests/browser.rs` (0.13.1 leaf e8): the RPC
//! client of `id_effect_rpc_client` (feature `transport-web`) in a headless browser, against the
//! native server of this crate — query, mutation, server stream, client stream, two-way stream
//! and subscription over the web-sys WebSocket, NDJSON over `fetch` and `EventSource`, with a
//! forced disconnect mid-stream resumed through the session replay buffer (server stream) and
//! from the cursor (subscription).
//!
//! Run it with `tests/rpc-web-interop/run.sh` (inside `devenv shell`): it starts the server and
//! compiles its URL in as `ID_EFFECT_RPC_INTEROP_URL`. Without that variable every test prints
//! why and returns.
#![cfg(target_arch = "wasm32")]

use std::sync::Arc;

use futures_util::StreamExt as _;
use id_effect::hlist;
use id_effect::{Cause, Effect, Exit, HNil, Never};
use id_effect_platform_core::http::HttpClientService;
use id_effect_platform_web::FetchHttpClient;
use id_effect_platform_web::http::SsrfPolicy;
use id_effect_rpc_client::WireSchema;
use id_effect_rpc_client::client::{CallEvent, RpcClient, RpcClientConfig, TransportKind};
use id_effect_rpc_client::contract::ProcedureKind;
use id_effect_rpc_client::service::{
  FrameStream, RpcTransport, TransportCall, call_server_stream, call_unary,
};
use id_effect_rpc_client::transport::web::{
  EventSourceCall, EventSourceTransport, FetchTransport, WebWsClient, WebWsConfig,
};
use id_effect_rpc_client::wire::{FrameKind, WireExit};
use rpc_web_interop::{BUMP, COUNT, DOUBLE, FEED, GREET, SUM};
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

fn ws_url(base: &str) -> String {
  RpcClientConfig::new(base).ws_url()
}

/// The fetch client, allowed to call the loopback server.
fn http() -> HttpClientService {
  let policy = SsrfPolicy::new().allow_hosts(["127.0.0.1", "localhost"]);
  HttpClientService(Arc::new(FetchHttpClient::with_policy(policy)))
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

fn int() -> WireSchema<i64> {
  WireSchema::new(id_effect::schema::i64::<()>())
}

fn text() -> WireSchema<String> {
  WireSchema::new(id_effect::schema::string::<()>())
}

/// The items of a frame stream, and whether it exited successfully.
async fn drain(mut frames: FrameStream) -> (Vec<i64>, Value) {
  let mut items = Vec::new();
  while let Some(frame) = frames.next().await {
    match frame.kind {
      FrameKind::Item => items.push(frame.payload.and_then(|v| v.as_i64()).expect("an i64")),
      FrameKind::Exit => return (items, frame.payload.unwrap_or_default()),
      other => panic!("unexpected frame {other:?}"),
    }
  }
  panic!("the stream ended without an exit: {items:?}")
}

/// The next `n` item values of a WebSocket call.
async fn take(call: &mut id_effect_rpc_client::transport::web::WebWsCall, n: usize) -> Vec<i64> {
  let mut items = Vec::with_capacity(n);
  while items.len() < n {
    match call.next().await {
      Some(CallEvent::Item { value, .. }) => items.push(value.as_i64().expect("an i64")),
      other => panic!("expected an item after {items:?}, got {other:?}"),
    }
  }
  items
}

/// The rest of a WebSocket call's items, up to its successful exit.
async fn rest(call: &mut id_effect_rpc_client::transport::web::WebWsCall) -> Vec<i64> {
  let mut items = Vec::new();
  loop {
    match call.next().await {
      Some(CallEvent::Item { value, .. }) => items.push(value.as_i64().expect("an i64")),
      Some(CallEvent::Exit(Ok(_))) => return items,
      other => panic!("expected an item or the exit after {items:?}, got {other:?}"),
    }
  }
}

fn range(from: i64, to: i64) -> Vec<i64> {
  (from..=to).collect()
}

async fn sleep_ms(ms: u32) {
  gloo_timers::future::TimeoutFuture::new(ms).await;
}

// -------------------------------------------------------------------------------------------
// WebSocket
// -------------------------------------------------------------------------------------------

#[wasm_bindgen_test]
async fn websocket_query_and_mutation() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&ws_url(base)).await.expect("connect");
  assert_eq!(client.hello().codec, "idrpc.json.v1");
  assert_eq!(
    client.call(GREET, json!("Ada")).await.unwrap(),
    json!("Hello, Ada!")
  );
  let first = client.call(BUMP, json!(2)).await.unwrap().as_i64().unwrap();
  let second = client.call(BUMP, json!(3)).await.unwrap().as_i64().unwrap();
  assert_eq!(second, first + 3);
  // The same through `RpcTransport`, as a generated client calls it.
  let greeted = run(call_unary::<_, String, String, Never, HNil>(
    &client,
    ProcedureKind::Query,
    GREET,
    1,
    "Grace".to_owned(),
    text(),
    text(),
  ))
  .await
  .unwrap();
  assert_eq!(greeted, "Hello, Grace!");
  // An unknown procedure is the server's refusal.
  let refused = client.call("Interop.nope", Value::Null).await.unwrap_err();
  assert_eq!(refused.failure_tag(), Some("Rejected"));
}

#[wasm_bindgen_test]
async fn websocket_server_stream_past_the_credit_window() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&ws_url(base)).await.expect("connect");
  // 80 items: more than twice the window (32), so the stream only completes if the client
  // grants credits back as it reads.
  let window = client.hello().window;
  assert!(80 > 2 * window, "window {window}");
  let frames = client
    .server_stream(call(COUNT, ProcedureKind::ServerStream, json!(80)))
    .await
    .unwrap();
  let (items, exit) = drain(frames).await;
  assert_eq!(items, range(1, 80));
  assert_eq!(exit["_tag"], "Success");
  // Typed, through `call_server_stream`.
  let stream = run(call_server_stream::<_, i64, i64, Never, HNil>(
    &client,
    COUNT,
    1,
    5,
    int(),
    int(),
  ))
  .await
  .unwrap();
  assert_eq!(run(stream.run_collect()).await.unwrap(), range(1, 5));
}

#[wasm_bindgen_test]
async fn websocket_client_stream_and_two_way_stream() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&ws_url(base)).await.expect("connect");
  let items: Vec<Value> = (1..=50).map(Value::from).collect();
  assert_eq!(client.client_stream(SUM, items).await.unwrap(), json!(1275));
  // 40 items, more than the server's first credit window for the client's input (32): the
  // feeding waits for the server's credit grants while the frames are read.
  let (tx, rx) = tokio::sync::mpsc::channel(64);
  for n in 1..=40 {
    tx.try_send(json!(n)).unwrap();
  }
  drop(tx);
  let frames = client
    .bidi(call(DOUBLE, ProcedureKind::Bidi, Value::Null), rx)
    .await
    .unwrap();
  let (items, exit) = drain(frames).await;
  assert_eq!(items, (1..=40).map(|n| n * 2).collect::<Vec<_>>());
  assert_eq!(exit["_tag"], "Success");
}

#[wasm_bindgen_test]
async fn websocket_server_stream_resumes_through_the_replay_buffer_after_a_forced_disconnect() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect_with(&ws_url(base), WebWsConfig::new().resumable(true))
    .await
    .expect("connect");
  let session = client.hello().session;
  let mut call = client
    .open_kind(ProcedureKind::ServerStream, COUNT, None, json!(60), None)
    .unwrap();
  let mut seen = take(&mut call, 5).await;
  // Forced disconnect mid-stream: the socket goes, the call waits detached while the server
  // keeps producing into the session's replay buffer.
  client.disconnect();
  assert!(!client.is_connected());
  sleep_ms(150).await;
  let resumed = client.reconnect().await.expect("reconnect");
  assert!(resumed.adopted, "{resumed:?}");
  assert_eq!(resumed.calls, 1);
  assert_eq!(client.hello().session, session);
  seen.extend(rest(&mut call).await);
  // No gap, no duplicate.
  assert_eq!(seen, range(1, 60));
  // The resumed socket carries new calls too.
  assert_eq!(
    client.call(GREET, json!("again")).await.unwrap(),
    json!("Hello, again!")
  );
}

#[wasm_bindgen_test]
async fn websocket_subscription_resumes_from_its_cursor_after_a_forced_disconnect() {
  let Some(base) = base() else { return };
  let client = WebWsClient::connect(&ws_url(base)).await.expect("connect");
  let mut first = client.open(FEED, json!(30), None).unwrap();
  let mut seen = take(&mut first, 7).await;
  let cursor = first
    .last_cursor()
    .expect("subscription items carry cursors");
  // Forced disconnect: a subscription is not resumable on the socket, it ends.
  client.disconnect();
  loop {
    match first.next().await {
      Some(CallEvent::Item { value, .. }) => seen.push(value.as_i64().unwrap()),
      Some(CallEvent::Exit(Err(_))) => break,
      other => panic!("expected the call to end with the socket, got {other:?}"),
    }
  }
  let resumed = client.reconnect().await.expect("reconnect");
  assert_eq!(resumed.calls, 0);
  let after = first.last_cursor().unwrap_or(cursor);
  let mut second = client.open(FEED, json!(30), Some(after)).unwrap();
  seen.extend(rest(&mut second).await);
  assert_eq!(seen, range(1, 30));
  // The same through `RpcTransport::subscribe`.
  let frames = client
    .subscribe(
      call(FEED, ProcedureKind::Subscription, json!(12)),
      Some(id_effect_rpc_client::wire::Cursor::events(9)),
    )
    .await
    .unwrap();
  assert_eq!(drain(frames).await.0, range(10, 12));
}

#[wasm_bindgen_test]
async fn rpc_client_subscribe_runs_over_the_browser_websocket() {
  let Some(base) = base() else { return };
  let client = RpcClient::new(base).with_transport(TransportKind::WebSocket);
  let open = client
    .subscribe(FEED, json!(3), None)
    .provide_all(hlist![http()]);
  let stream = run(open).await.unwrap();
  let mut items = Vec::new();
  loop {
    match run(stream.next()).await.unwrap() {
      Some(CallEvent::Item { value, .. }) => items.push(value.as_i64().unwrap()),
      Some(CallEvent::Exit(result)) => {
        result.unwrap();
        break;
      }
      None => panic!("no exit"),
    }
  }
  assert_eq!(items, range(1, 3));
}

// -------------------------------------------------------------------------------------------
// fetch (NDJSON) and EventSource
// -------------------------------------------------------------------------------------------

#[wasm_bindgen_test]
async fn fetch_query_mutation_and_ndjson_streams() {
  let Some(base) = base() else { return };
  let transport = FetchTransport::new(RpcClient::new(base), http());
  let exit = transport
    .unary(call(GREET, ProcedureKind::Query, json!("fetch")))
    .await
    .unwrap();
  assert_eq!(
    exit,
    WireExit::Success {
      value: json!("Hello, fetch!")
    }
  );
  let bumped = run(call_unary::<_, i64, i64, Never, HNil>(
    &transport,
    ProcedureKind::Mutation,
    BUMP,
    1,
    10,
    int(),
    int(),
  ))
  .await
  .unwrap();
  assert!(bumped >= 10);
  let frames = transport
    .server_stream(call(COUNT, ProcedureKind::ServerStream, json!(20)))
    .await
    .unwrap();
  let (items, exit) = drain(frames).await;
  assert_eq!(items, range(1, 20));
  assert_eq!(exit["_tag"], "Success");
  let (tx, rx) = tokio::sync::mpsc::channel(16);
  for n in 1..=10 {
    tx.try_send(json!(n)).unwrap();
  }
  drop(tx);
  let sum = transport
    .client_stream(call(SUM, ProcedureKind::ClientStream, Value::Null), rx)
    .await
    .unwrap();
  assert_eq!(sum, WireExit::Success { value: json!(55) });
  // A subscription is not served over plain HTTP.
  assert!(
    transport
      .subscribe(call(FEED, ProcedureKind::Subscription, json!(1)), None)
      .await
      .is_err()
  );
}

#[wasm_bindgen_test]
async fn event_source_streams_and_subscription_resume() {
  let Some(base) = base() else { return };
  let rpc = RpcClient::new(base);
  let transport = EventSourceTransport::new(rpc.clone(), http());
  let exit = transport
    .unary(call(GREET, ProcedureKind::Query, json!("sse")))
    .await
    .unwrap();
  assert_eq!(
    exit,
    WireExit::Success {
      value: json!("Hello, sse!")
    }
  );
  let frames = transport
    .server_stream(call(COUNT, ProcedureKind::ServerStream, json!(8)))
    .await
    .unwrap();
  assert_eq!(drain(frames).await.0, range(1, 8));
  // A subscription: read some, drop the connection, resume from the cursor (over fetch, which
  // sends `Last-Event-ID`).
  let mut first = EventSourceCall::subscription(&rpc, FEED, &json!(20))
    .await
    .unwrap();
  let mut seen = Vec::new();
  while seen.len() < 6 {
    match first.next().await {
      Some(CallEvent::Item { value, .. }) => seen.push(value.as_i64().unwrap()),
      other => panic!("expected an item, got {other:?}"),
    }
  }
  let cursor = first.last_cursor().expect("a cursor");
  first.close();
  drop(first);
  let frames = transport
    .subscribe(
      call(FEED, ProcedureKind::Subscription, json!(20)),
      Some(cursor),
    )
    .await
    .unwrap();
  let (rest, exit) = drain(frames).await;
  seen.extend(rest);
  assert_eq!(seen, range(1, 20));
  assert_eq!(exit["_tag"], "Success");
  // An unknown procedure does not open.
  assert!(
    EventSourceCall::server_stream(&rpc, "Interop.nope", &Value::Null)
      .await
      .is_err()
  );
}
