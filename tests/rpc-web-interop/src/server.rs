//! The native RPC server of the interop test: every procedure of the crate root over `POST /rpc`,
//! `POST /rpc/{tag}` (NDJSON streams), `GET /rpc/{tag}` (server-sent events) and the RPC
//! WebSocket, with CORS and a WebSocket origin allowlist for the test runner's loopback page.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use axum::http::{HeaderName, Method};
use id_effect::{DynEnv, Never, Stream, from_async, succeed};
use id_effect_axum::realtime::sse::SseConfig;
use id_effect_axum::realtime::ws::WsConfig;
use id_effect_axum::server::security::CorsConfig;
use id_effect_rpc_core::kinds::{Duplex, Subscription, SubscriptionItem};
use id_effect_rpc_core::wire::Cursor;
use id_effect_rpc_server::transport::ws::RpcWsConfig;
use id_effect_rpc_server::{Procedure, RpcGroup, RpcServer, WireSchema};

use crate::{BUMP, COUNT, DOUBLE, FEED, GREET, ITEM_INTERVAL_MS, SUM};

/// The origins of the page the browser tests run in (wasm-bindgen-test-runner on loopback).
pub(crate) const ORIGINS: [&str; 2] = ["http://127.0.0.1:*", "http://localhost:*"];

fn int() -> WireSchema<i64> {
  WireSchema::new(id_effect::schema::i64::<()>())
}

fn text() -> WireSchema<String> {
  WireSchema::new(id_effect::schema::string::<()>())
}

async fn pause() {
  tokio::time::sleep(Duration::from_millis(ITEM_INTERVAL_MS)).await;
}

/// The procedures.
pub fn group() -> RpcGroup {
  let mut group = RpcGroup::new();
  group.query(
    Procedure::query(GREET).public(),
    text(),
    text(),
    |name: String, _: &mut DynEnv| succeed::<_, Never, _>(format!("Hello, {name}!")),
  );
  let counter = Arc::new(AtomicI64::new(0));
  group.mutation(
    Procedure::mutation(BUMP).public(),
    int(),
    int(),
    move |by: i64, _: &mut DynEnv| {
      succeed::<_, Never, _>(counter.fetch_add(by, Ordering::SeqCst) + by)
    },
  );
  group.server_stream(
    Procedure::server_stream(COUNT).public(),
    int(),
    int(),
    |n: i64, _: &mut DynEnv| {
      let items = Stream::unfold_effect(1_i64, move |k| {
        from_async(move || async move {
          if k > n {
            return Ok::<_, Never>(None);
          }
          pause().await;
          Ok(Some((k, k + 1)))
        })
      });
      succeed::<_, Never, _>(items)
    },
  );
  group.subscription(
    Procedure::subscription(FEED).public(),
    int(),
    int(),
    |n: i64, after: Option<Cursor>, _: &mut DynEnv| {
      let last = u64::try_from(n).unwrap_or(0);
      let from = after.map_or(1, |c| c.position + 1);
      let items = Stream::unfold_effect(from, move |k| {
        from_async(move || async move {
          if k > last {
            return Ok::<_, Never>(None);
          }
          pause().await;
          let value = i64::try_from(k).unwrap_or(i64::MAX);
          let item = SubscriptionItem::new(value).with_cursor(Cursor::events(k));
          Ok(Some((item, k + 1)))
        })
      });
      succeed::<_, Never, _>(Subscription::new(items))
    },
  );
  group.client_stream(
    Procedure::client_stream(SUM).public(),
    int(),
    int(),
    |items: Stream<i64, Never, DynEnv>, _: &mut DynEnv| items.run_fold(0_i64, |sum, n| sum + n),
  );
  group.bidi(
    Procedure::bidi(DOUBLE).public(),
    int(),
    int(),
    |_: &mut DynEnv| succeed::<_, Never, _>(Duplex::new(|items| items.map(|n| n * 2))),
  );
  group
}

/// The axum app: the RPC routes (HTTP, SSE, WebSocket) and the scripted test-only routes
/// ([`crate::test_only`], under `/test-only`) behind CORS for any origin (no credentials; the
/// WebSockets keep their own origin allowlist).
///
/// # Panics
///
/// Never in practice: the origins and the CORS policy are constants that are valid.
pub fn app() -> axum::Router {
  let socket = WsConfig::default()
    .allowed_origins(ORIGINS)
    .expect("valid origins");
  let server = RpcServer::new(group())
    .with_websocket(RpcWsConfig::default().socket(socket))
    .with_sse(SseConfig::default());
  let cors = CorsConfig::new()
    .allow_any_origin()
    .allow_methods([Method::GET, Method::POST])
    .allow_headers([
      HeaderName::from_static("content-type"),
      HeaderName::from_static("accept"),
      HeaderName::from_static("x-rpc"),
      HeaderName::from_static("x-rpc-version"),
      HeaderName::from_static("last-event-id"),
    ])
    .build()
    .expect("a valid CORS policy");
  server
    .router()
    .with_state(DynEnv::new())
    .into_axum()
    .merge(crate::test_only::routes())
    .layer(cors)
}

/// Serve [`app`] on `127.0.0.1:port` (`0`: an ephemeral port) in the background: the address.
///
/// # Errors
///
/// The port could not be bound.
pub async fn serve(port: u16) -> std::io::Result<SocketAddr> {
  let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
  let addr = listener.local_addr()?;
  tokio::spawn(async move {
    let service = app().into_make_service_with_connect_info::<SocketAddr>();
    if let Err(e) = axum::serve(listener, service).await {
      eprintln!("rpc-web-interop server: {e}");
    }
  });
  Ok(addr)
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The procedures over plain HTTP, in-process: the server half of the browser tests is sound
  /// before a browser runs.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn the_server_answers_queries_and_ndjson_streams() {
    let addr = serve(0).await.unwrap();
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let body = "3";
    let request = format!(
      "POST /rpc/{COUNT} HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\nx-rpc: 1\r\n\
       origin: http://127.0.0.1:8000\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
      body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
      response.contains("access-control-allow-origin: *"),
      "{response}"
    );
    let items = response.matches("\"kind\":\"item\"").count();
    assert_eq!(items, 3, "{response}");
    assert!(response.contains("\"kind\":\"exit\""), "{response}");
  }
}
