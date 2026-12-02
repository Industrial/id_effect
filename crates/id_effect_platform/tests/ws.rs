//! `ws::connect` against a local tungstenite server (feature `ws`): messages, a server close,
//! the SSRF refusal, ping/pong both ways, drop and reconnect with the subscribe hook, and an
//! exhausted reconnect schedule.
#![cfg(feature = "ws")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use id_effect::{Cause, Exit, Schedule, Stream};
use id_effect_platform::http::SsrfPolicy;
use id_effect_platform::ws::{Reconnect, WsError, WsMessage, WsPolicy, connect};
use id_effect_tokio::TokioRuntime;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// Loopback servers are private addresses: these tests opt out of the range check.
fn local() -> WsPolicy {
  WsPolicy::new().ssrf(SsrfPolicy::new().dangerous_allow_private_networks())
}

async fn listener() -> (TcpListener, String) {
  let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let url = format!("ws://{}/feed", l.local_addr().unwrap());
  (l, url)
}

async fn accept(l: &TcpListener) -> WebSocketStream<TcpStream> {
  let (tcp, _) = l.accept().await.unwrap();
  tokio_tungstenite::accept_async(tcp).await.unwrap()
}

async fn collect(s: Stream<WsMessage, WsError>) -> Result<Vec<WsMessage>, WsError> {
  match TokioRuntime::current().unwrap().run(s.run_collect()).await {
    Exit::Success(v) => Ok(v),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(c) => panic!("unexpected cause: {c:?}"),
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn text_and_binary_messages_then_a_close_ends_the_stream() {
  let (l, url) = listener().await;
  let server = tokio::spawn(async move {
    let mut ws = accept(&l).await;
    ws.send(Message::Text("one".into())).await.unwrap();
    ws.send(Message::Binary(Bytes::from_static(b"\x01\x02")))
      .await
      .unwrap();
    ws.close(None).await.unwrap();
  });
  let got = collect(connect(url, local())).await.unwrap();
  assert_eq!(
    got,
    [
      WsMessage::Text("one".into()),
      WsMessage::Binary(Bytes::from_static(b"\x01\x02"))
    ]
  );
  server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_ssrf_policy_refuses_loopback() {
  let (_l, url) = listener().await;
  let err = collect(connect(url, WsPolicy::new())).await.unwrap_err();
  assert!(matches!(err, WsError::Blocked(_)), "{err:?}");
  let err = collect(connect("http://example.com/", local()))
    .await
    .unwrap_err();
  assert!(matches!(err, WsError::InvalidUrl(_)), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_answers_server_pings() {
  let (l, url) = listener().await;
  let server = tokio::spawn(async move {
    let mut ws = accept(&l).await;
    ws.send(Message::Ping(Bytes::from_static(b"hb")))
      .await
      .unwrap();
    let pong = loop {
      match ws.next().await.unwrap().unwrap() {
        Message::Pong(p) => break p,
        _ => continue,
      }
    };
    ws.send(Message::Text("after".into())).await.unwrap();
    ws.close(None).await.unwrap();
    pong
  });
  let got = collect(connect(url, local().ping_interval(None)))
    .await
    .unwrap();
  assert_eq!(got, [WsMessage::Text("after".into())]);
  assert_eq!(server.await.unwrap(), Bytes::from_static(b"hb"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_ping_times_out() {
  let (l, url) = listener().await;
  // Upgrades, then never reads: tungstenite only answers pings while reading.
  let server = tokio::spawn(async move {
    let ws = accept(&l).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    drop(ws);
  });
  let policy = local().ping_interval(Some(Duration::from_millis(50)));
  let err = collect(connect(url, policy)).await.unwrap_err();
  assert_eq!(err, WsError::PongTimeout);
  server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_connection_reconnects_and_resubscribes() {
  let (l, url) = listener().await;
  let subscribes = Arc::new(Mutex::new(Vec::new()));
  let seen = Arc::clone(&subscribes);
  let server = tokio::spawn(async move {
    for n in 0..2 {
      let mut ws = accept(&l).await;
      let Message::Text(sub) = ws.next().await.unwrap().unwrap() else {
        panic!("expected the subscribe message first");
      };
      seen.lock().unwrap().push(sub.as_str().to_owned());
      ws.send(Message::Text(format!("tick {n}").into()))
        .await
        .unwrap();
      if n == 0 {
        // Drop the TCP connection without a close frame.
        drop(ws);
      } else {
        ws.close(None).await.unwrap();
      }
    }
  });
  let policy = local()
    .reconnect(Reconnect::spaced(Duration::from_millis(20)))
    .on_connect(|| vec![WsMessage::Text("subscribe trades".into())]);
  let got = collect(connect(url, policy).take(2)).await.unwrap();
  assert_eq!(
    got,
    [
      WsMessage::Text("tick 0".into()),
      WsMessage::Text("tick 1".into())
    ]
  );
  server.await.unwrap();
  assert_eq!(
    *subscribes.lock().unwrap(),
    ["subscribe trades", "subscribe trades"]
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exhausted_reconnect_schedule_fails_with_the_last_error() {
  // A port nothing listens on.
  let (l, url) = listener().await;
  drop(l);
  let attempts = Arc::new(Mutex::new(0_u32));
  let counted = Arc::clone(&attempts);
  let schedule = Schedule::recurs(2).map(move |n| {
    *counted.lock().unwrap() += 1;
    n
  });
  let policy = local().reconnect(Reconnect::new(
    schedule.intersect(Schedule::spaced(Duration::from_millis(10))),
  ));
  let err = collect(connect(url, policy)).await.unwrap_err();
  assert!(matches!(err, WsError::Connect(_)), "{err:?}");
  assert!(*attempts.lock().unwrap() >= 2);
}
