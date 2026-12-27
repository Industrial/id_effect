//! Ex 030 — the graph as a service: a server on loopback, a vpilot daemon that transacts into
//! its own space, and a desktop UI that queries, watches the answer live, disconnects, and
//! resumes from its last cursor.
//!
//! Callers authenticate with a bearer token (here a fixed table; in a service the kit's `auth`
//! layer). The token's principal is the caller's writer, so a caller can only write its own
//! spaces, and reads what `OwnSpaces` scopes it to.
//!
//! ```bash
//! cargo run -p id_effect_graph --example 030_remote --features rpc
//! ```

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;
use id_effect::{DynEnv, Effect, Exit, sleep, zip_par};
use id_effect_authz::{BasicPrincipal, CurrentPrincipal};
use id_effect_axum::RequestCaps;
use id_effect_graph::remote::{GraphApiService, GraphClient, GraphServer, OwnSpaces};
use id_effect_graph::{
  Graph, GraphConfig, PredDecl, Query, SpaceId, TxDraft, ValueType, WriterId, edge, v,
};
use id_effect_rpc::RpcServer;
use id_effect_rpc::client::ws::{WsClient, WsClientConfig};
use id_effect_rpc::transport::ws::RpcWsConfig;
use id_effect_tokio::TokioRuntime;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

type Tokens = Arc<HashMap<&'static str, &'static str>>;

/// `Authorization: Bearer <token>` → the caller's principal, in the request and its
/// capabilities (what every RPC transport hands the call).
async fn authenticate(State(tokens): State<Tokens>, mut request: Request, next: Next) -> Response {
  let id = request
    .headers()
    .get("authorization")
    .and_then(|h| h.to_str().ok())
    .and_then(|h| h.strip_prefix("Bearer "))
    .and_then(|t| tokens.get(t).copied());
  if let Some(id) = id {
    let principal = CurrentPrincipal::new(BasicPrincipal::new(id));
    let mut caps = request
      .extensions_mut()
      .remove::<RequestCaps>()
      .unwrap_or_default();
    caps.insert(principal.clone());
    request.extensions_mut().insert(caps);
    request.extensions_mut().insert(principal);
  }
  next.run(request).await
}

async fn run<A: Send + 'static, E: std::fmt::Debug + Send + 'static>(eff: Effect<A, E>) -> A {
  match TokioRuntime::current().expect("tokio").run(eff).await {
    Exit::Success(a) => a,
    Exit::Failure(cause) => panic!("failed: {cause:?}"),
  }
}

async fn serve() -> SocketAddr {
  let graph = run(Graph::memory(GraphConfig::new(
    WriterId::new("atlas").expect("writer"),
  )))
  .await;
  let mut schema = TxDraft::schema();
  schema.declare_kind("Agent");
  schema.declare_predicate(
    PredDecl::new("name")
      .subject_kind("Agent")
      .value(ValueType::Str),
  );
  run(graph.transact(schema)).await;
  // Every caller reads the vpilot's fleet space; everything else stays with its writer.
  let fleet = SpaceId::new(WriterId::new("vpilot-1").expect("writer"), "fleet").expect("space");
  let server = GraphServer::new(graph, OwnSpaces::new().share(fleet));
  let tokens: Tokens = Arc::new(HashMap::from([
    ("t-vpilot", "vpilot-1"),
    ("t-desktop", "desktop-1"),
  ]));
  let app = RpcServer::new(GraphApiService::group(server))
    .with_websocket(RpcWsConfig::default())
    .router()
    .with_state(DynEnv::new())
    .into_axum()
    .layer(from_fn_with_state(tokens, authenticate));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
    .await
    .expect("bind");
  let addr = listener.local_addr().expect("addr");
  tokio::spawn(async move {
    let _ = axum::serve(
      listener,
      app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await;
  });
  addr
}

async fn connect(addr: SocketAddr, token: &str) -> GraphClient<WsClient> {
  let mut request = format!("ws://{addr}/rpc/ws")
    .into_client_request()
    .expect("url");
  request.headers_mut().insert(
    "authorization",
    format!("Bearer {token}").parse().expect("header"),
  );
  let ws = WsClient::connect_with(request, &WsClientConfig::default())
    .await
    .expect("connect");
  GraphClient::new(ws)
}

fn agent(name: &str) -> TxDraft {
  let mut d = TxDraft::new("fleet").source("vpilot");
  let a = d.entity("Agent");
  d.assert(a, "name", name);
  d
}

fn agents() -> Query {
  Query::find([v("name")]).when(edge(v("_a"), "name", v("name")))
}

fn names(rows: &[id_effect_graph::Row]) -> Vec<String> {
  rows.iter().map(|r| r.0[0].to_string()).collect()
}

#[tokio::main]
async fn main() {
  let addr = serve().await;
  let vpilot = connect(addr, "t-vpilot").await;
  let desktop = connect(addr, "t-desktop").await;

  // The daemon reports an agent; the UI queries.
  run(vpilot.transact(agent("claude-1"))).await;
  let rows = run(desktop.query(agents())).await;
  println!("desktop sees: {:?}", names(&rows.rows));

  // The UI watches: the current answer, then the daemon's next write as a delta.
  let watch = desktop
    .watch(agents(), None)
    .flat_map(|s| s.take(2).run_collect());
  let v2 = vpilot.clone();
  let write = sleep(Duration::from_millis(100)).flat_map(move |()| v2.transact(agent("claude-2")));
  let (changes, _) = run(zip_par(watch, write)).await;
  for c in &changes {
    println!(
      "change at {}: +{:?} -{:?}",
      c.cursor.0,
      names(&c.added),
      names(&c.removed)
    );
  }
  let last = changes.last().map(|c| c.cursor);

  // The UI goes away; two agents start meanwhile; it comes back with its last cursor.
  drop(desktop);
  run(vpilot.transact(agent("claude-3"))).await;
  run(vpilot.transact(agent("claude-4"))).await;
  let desktop = connect(addr, "t-desktop").await;
  let resumed = run(
    desktop
      .watch(agents(), last)
      .flat_map(|s| s.take(1).run_collect()),
  )
  .await;
  println!(
    "resumed after {:?}: +{:?}",
    last.map(|c| c.0),
    names(&resumed[0].added)
  );
}
