//! Test-only routes under [`PREFIX`]: scripted misbehaviour the real RPC server never shows on
//! purpose (dropped connections, closed sockets, broken frames, redirects, slow answers), so the
//! browser tests can check how the web transports and the fetch client handle it. Nothing here
//! is RPC dispatch: every answer is fixed by the route.
//!
//! - `GET {PREFIX}/redirect` (302 to `{PREFIX}/bytes/3`), `GET {PREFIX}/bytes/{n}` (`n` bytes
//!   with a `Content-Length`), `GET {PREFIX}/no-content` (204), `GET {PREFIX}/slow` (200 after
//!   [`SLOW_MS`]): the fetch client of `id_effect_platform_web`.
//! - `GET {PREFIX}/rpc/{tag}` (server-sent events) and `POST {PREFIX}/rpc/{tag}` (NDJSON), so a
//!   `RpcClient::new("{base}{PREFIX}")` reaches them with the tags of [`sse`] and [`ndjson`].
//! - `GET {PREFIX}/ws/{script}`: RPC WebSockets that follow the scripts of
//!   [`crate::test_paths::ws`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use id_effect::{Effect, Stream, fail, succeed};
use id_effect_axum::RequestCaps;
use id_effect_axum::realtime::ws::{self, WsConfig, WsMessage, WsSocket};
use id_effect_rpc_core::wire::{
  CallId, Cursor, Frame, FrameKind, Hello, INITIAL_CREDITS, MAX_FRAME_BYTES, SessionId,
};
use serde_json::{Value, json};

use crate::test_paths::{PREFIX, SLOW_MS, ndjson, sse};

fn text(body: impl Into<Body>, content_type: &str) -> Response {
  Response::builder()
    .header(header::CONTENT_TYPE, content_type)
    .body(body.into())
    .expect("a valid response")
}

fn status(code: StatusCode) -> Response {
  Response::builder()
    .status(code)
    .body(Body::empty())
    .expect("a valid response")
}

// ---------------------------------------------------------------------------------------------
// Plain HTTP (the fetch client)
// ---------------------------------------------------------------------------------------------

async fn redirect() -> Response {
  Response::builder()
    .status(StatusCode::FOUND)
    .header(header::LOCATION, format!("{PREFIX}/bytes/3"))
    .body(Body::empty())
    .expect("a valid response")
}

async fn bytes(Path(n): Path<usize>) -> Response {
  // `Body::from(Vec)` sets the exact `Content-Length`.
  text(vec![b'z'; n.min(1 << 20)], "text/plain")
}

async fn no_content() -> Response {
  status(StatusCode::NO_CONTENT)
}

async fn slow() -> Response {
  tokio::time::sleep(Duration::from_millis(SLOW_MS)).await;
  text("late", "text/plain")
}

// ---------------------------------------------------------------------------------------------
// Server-sent events and NDJSON
// ---------------------------------------------------------------------------------------------

fn item_event(value: i64, cursor: Option<Cursor>) -> String {
  match cursor {
    Some(c) => format!("event: item\nid: {c}\ndata: {value}\n\n"),
    None => format!("event: item\ndata: {value}\n\n"),
  }
}

fn exit_event(exit: &Value) -> String {
  format!("event: exit\ndata: {exit}\n\n")
}

/// The `GET` scripts (see [`sse`]).
async fn sse_get(Path(tag): Path<String>, headers: HeaderMap) -> Response {
  const STREAM: &str = "text/event-stream";
  match tag.as_str() {
    // One item, then the response ends without an exit.
    sse::DROP_STREAM => text(item_event(1, None), STREAM),
    // Items 1..=FEED_LAST with cursors; the first connection breaks off after
    // FEED_BREAK, the browser's reconnect (`Last-Event-ID`) gets the rest and the exit.
    sse::DROP_FEED => {
      let after = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Cursor::decode(v).ok())
        .map(|c| c.position);
      let (from, to, end) = match after {
        None => (1, sse::FEED_BREAK, false),
        Some(after) => (after + 1, sse::FEED_LAST, true),
      };
      let mut body = String::from("retry: 20\n\n");
      for k in from..=to {
        let value = i64::try_from(k).unwrap_or(i64::MAX);
        body.push_str(&item_event(value, Some(Cursor::events(k))));
      }
      if end {
        // The exit says whether the reconnect resumed after the right cursor.
        let resumed = after == Some(sse::FEED_BREAK);
        body.push_str(&exit_event(&json!({"_tag": "Success", "value": resumed})));
      }
      text(body, STREAM)
    }
    // One item, then a typed failure.
    sse::FAIL_STREAM => {
      let mut body = item_event(1, None);
      body.push_str(&exit_event(
        &json!({"_tag": "Failure", "error": {"_tag": "Boom"}}),
      ));
      text(body, STREAM)
    }
    _ => status(StatusCode::NOT_FOUND),
  }
}

/// The `POST` scripts (see [`ndjson`]).
async fn ndjson_post(Path(tag): Path<String>) -> Response {
  const NDJSON: &str = "application/x-ndjson";
  let item = r#"{"id":1,"kind":"item","payload":1}"#;
  match tag.as_str() {
    // One item, then the body ends without an exit.
    ndjson::CUT => text(format!("{item}\n"), NDJSON),
    // A blank line, a frame of another kind, an item, then a line that is not a frame.
    ndjson::JUNK => text(
      format!("\n{{\"id\":1,\"kind\":\"credit\",\"credits\":1}}\n{item}\nnot json\n"),
      NDJSON,
    ),
    // A line longer than the reader buffers, with no newline.
    ndjson::HUGE => text(vec![b'x'; 2 * MAX_FRAME_BYTES + 1], NDJSON),
    // Not streamed: a 400 whose body is the call's result (a failure).
    ndjson::ANSWERED => Response::builder()
      .status(StatusCode::BAD_REQUEST)
      .header(header::CONTENT_TYPE, "application/json")
      .body(Body::from(
        json!({"tag": tag, "exit": {"_tag": "Failure", "error": {"_tag": "Unstreamed"}}})
          .to_string(),
      ))
      .expect("a valid response"),
    // A 500 whose body breaks off after its first bytes.
    ndjson::BROKEN_REFUSAL => {
      let body = Stream::unfold_effect(0_u8, |k| match k {
        0 => succeed::<_, std::io::Error, _>(Some((Bytes::from_static(b"{\"tag\":"), 1))),
        _ => fail(std::io::Error::other("the body breaks off")),
      });
      Response::builder()
        .status(StatusCode::INTERNAL_SERVER_ERROR)
        .header(header::CONTENT_TYPE, "application/json")
        .body(id_effect_axum::body::stream_body(body))
        .expect("a valid response")
    }
    _ => status(StatusCode::NOT_FOUND),
  }
}

// ---------------------------------------------------------------------------------------------
// WebSockets
// ---------------------------------------------------------------------------------------------

/// What a script does next.
enum Act {
  Send(WsMessage),
  /// End the handler: the socket closes (1011).
  Close,
}

fn frame_text(frame: &Frame) -> WsMessage {
  WsMessage::Text(serde_json::to_string(frame).expect("a frame serializes"))
}

fn hello() -> Frame {
  let hello = Hello {
    session: SessionId::random(),
    codec: "idrpc.json.v1".to_owned(),
    max_frame: u32::try_from(MAX_FRAME_BYTES).unwrap_or(u32::MAX),
    window: INITIAL_CREDITS,
  };
  Frame::new(CallId::CONNECTION, FrameKind::Hello)
    .with_payload(serde_json::to_value(hello).expect("a hello serializes"))
}

/// The script ended the socket.
#[derive(Debug)]
struct Closing;

/// Send `greeting`, then answer each frame the client sends with `react`'s acts.
fn scripted(
  socket: WsSocket,
  greeting: Vec<Frame>,
  react: impl FnMut(Frame) -> Vec<Act> + Send + 'static,
) -> Effect<(), Closing, ()> {
  let (incoming, out) = socket.into_parts::<Closing, ()>();
  let react = Arc::new(std::sync::Mutex::new(react));
  let send_all = |out: &ws::WsSender, acts: Vec<Act>| {
    acts.into_iter().fold(succeed(()), |eff, act| {
      let out = out.clone();
      eff.flat_map(move |()| match act {
        Act::Send(msg) => out.send(msg).map_err(|_| Closing),
        Act::Close => fail(Closing),
      })
    })
  };
  let greet = send_all(
    &out,
    greeting.iter().map(|f| Act::Send(frame_text(f))).collect(),
  );
  greet.flat_map(move |()| {
    incoming.run_for_each_effect(move |msg| {
      let frame = msg
        .as_text()
        .and_then(|t| serde_json::from_str::<Frame>(t).ok());
      let acts = match frame {
        Some(frame) => (react.lock().expect("not poisoned"))(frame),
        None => Vec::new(),
      };
      send_all(&out, acts)
    })
  })
}

fn rpc_ws() -> WsConfig {
  WsConfig::default()
    .allowed_origins(crate::server::ORIGINS)
    .expect("valid origins")
}

fn json_ws() -> WsConfig {
  rpc_ws().protocols(["idrpc.json.v1"])
}

/// Closes right after the upgrade: no `hello`.
fn ws_no_hello(_: &mut (), _: RequestCaps, _: WsSocket) -> Effect<(), Closing, ()> {
  succeed(())
}

/// Greets, but the upgrade picked no subprotocol (browsers fail such an upgrade themselves).
fn ws_no_subprotocol(_: &mut (), _: RequestCaps, socket: WsSocket) -> Effect<(), Closing, ()> {
  scripted(socket, vec![hello()], |_| Vec::new())
}

/// Answers the first call with one item (`1`), then closes the socket.
fn ws_close_after_item(_: &mut (), _: RequestCaps, socket: WsSocket) -> Effect<(), Closing, ()> {
  scripted(socket, vec![hello()], |frame| match frame.kind {
    FrameKind::Call => vec![
      Act::Send(frame_text(
        &Frame::new(frame.id, FrameKind::Item).with_payload(json!(1)),
      )),
      Act::Close,
    ],
    _ => Vec::new(),
  })
}

/// Answers a call with a binary message, which no RPC frame is.
fn ws_binary(_: &mut (), _: RequestCaps, socket: WsSocket) -> Effect<(), Closing, ()> {
  scripted(socket, vec![hello()], |frame| match frame.kind {
    FrameKind::Call => vec![Act::Send(WsMessage::Binary(vec![0xff, 0x00].into()))],
    _ => Vec::new(),
  })
}

/// A ping, a `hello` whose payload is not a hello, a `pong` nobody asked for, then the real
/// `hello`. A call is answered with frames the client must ignore (an item
/// of a call it never opened, an `end` for the call), then its exit: `true` when the client
/// answered the ping with a pong first.
fn ws_chatter(_: &mut (), _: RequestCaps, socket: WsSocket) -> Effect<(), Closing, ()> {
  let greeting = vec![
    Frame::new(CallId::CONNECTION, FrameKind::Ping),
    Frame::new(CallId::CONNECTION, FrameKind::Hello).with_payload(json!("not a hello")),
    Frame::new(CallId::CONNECTION, FrameKind::Pong),
    hello(),
  ];
  let ponged = Arc::new(AtomicBool::new(false));
  scripted(socket, greeting, move |frame| match frame.kind {
    FrameKind::Pong => {
      ponged.store(true, Ordering::SeqCst);
      Vec::new()
    }
    FrameKind::Call => {
      let stranger = CallId::new(999).expect("a call id");
      let exit = json!({"_tag": "Success", "value": ponged.load(Ordering::SeqCst)});
      vec![
        Act::Send(frame_text(
          &Frame::new(stranger, FrameKind::Item).with_payload(json!(0)),
        )),
        Act::Send(frame_text(&Frame::new(frame.id, FrameKind::End))),
        Act::Send(frame_text(
          &Frame::new(frame.id, FrameKind::Exit).with_payload(exit),
        )),
      ]
    }
    _ => Vec::new(),
  })
}

/// The test-only routes, to merge into the app (before its CORS layer).
pub fn routes() -> axum::Router {
  use crate::test_paths::ws as script;
  let sockets = id_effect_axum::route::Router::new()
    .route(ws::endpoint(script::NO_HELLO, json_ws(), ws_no_hello).public())
    .route(ws::endpoint(script::NO_SUBPROTOCOL, rpc_ws(), ws_no_subprotocol).public())
    .route(ws::endpoint(script::CLOSE_AFTER_ITEM, json_ws(), ws_close_after_item).public())
    .route(ws::endpoint(script::BINARY, json_ws(), ws_binary).public())
    .route(ws::endpoint(script::CHATTER, json_ws(), ws_chatter).public())
    .with_state(())
    .into_axum();
  axum::Router::new()
    .route(&format!("{PREFIX}/redirect"), get(redirect))
    .route(&format!("{PREFIX}/bytes/{{n}}"), get(bytes))
    .route(&format!("{PREFIX}/no-content"), get(no_content))
    .route(&format!("{PREFIX}/slow"), get(slow))
    .route(
      &format!("{PREFIX}/rpc/{{tag}}"),
      get(sse_get).post(ndjson_post),
    )
    .merge(sockets)
}
