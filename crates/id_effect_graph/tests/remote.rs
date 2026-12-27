//! The Graph service over a real WebSocket on loopback: callers authenticated by bearer token
//! transact into their own spaces, read only what their scope names, and watch with resume.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;
use id_effect::{DynEnv, Effect, Exit};
use id_effect_authz::{BasicPrincipal, CurrentPrincipal};
use id_effect_axum::RequestCaps;
use id_effect_graph::remote::{
  GraphApiService, GraphClient, GraphRpcError, GraphServer, OwnSpaces, RemoteError,
};
use id_effect_graph::{
  Cursor, Graph, GraphConfig, PredDecl, Query, SpaceId, TxDraft, ValueType, WriterId, edge, v,
};
use id_effect_rpc::RpcServer;
use id_effect_rpc::client::ws::{WsClient, WsClientConfig};
use id_effect_rpc::service::{RpcCallError, TransportError};
use id_effect_rpc::transport::ws::RpcWsConfig;
use id_effect_tokio::TokioRuntime;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

type Tokens = Arc<HashMap<&'static str, &'static str>>;

/// The test's authentication layer: `Authorization: Bearer <token>` names a principal.
async fn authenticate(State(tokens): State<Tokens>, mut request: Request, next: Next) -> Response {
  let token = request
    .headers()
    .get("authorization")
    .and_then(|h| h.to_str().ok())
    .and_then(|h| h.strip_prefix("Bearer "))
    .map(str::to_owned);
  match token.and_then(|t| tokens.get(t.as_str()).copied()) {
    Some(id) => {
      let principal = CurrentPrincipal::new(BasicPrincipal::new(id));
      let mut caps = request
        .extensions_mut()
        .remove::<RequestCaps>()
        .unwrap_or_default();
      caps.insert(principal.clone());
      request.extensions_mut().insert(caps);
      request.extensions_mut().insert(principal);
      next.run(request).await
    }
    None => next.run(request).await,
  }
}

async fn run<A: Send + 'static, E: Send + std::fmt::Debug + 'static>(
  eff: Effect<A, E>,
) -> Result<A, E> {
  match TokioRuntime::current().expect("tokio").run(eff).await {
    Exit::Success(a) => Ok(a),
    Exit::Failure(cause) => match cause.fail_option() {
      Some(e) => Err(e),
      None => panic!("the call died or was interrupted"),
    },
  }
}

fn schema() -> TxDraft {
  let mut s = TxDraft::schema();
  s.declare_kind("Agent");
  s.declare_kind("Note");
  s.declare_predicate(
    PredDecl::new("name")
      .subject_kind("Agent")
      .value(ValueType::Str),
  );
  s.declare_predicate(
    PredDecl::new("text")
      .subject_kind("Note")
      .value(ValueType::Str),
  );
  s
}

fn fleet() -> SpaceId {
  SpaceId::new(WriterId::new("vpilot-1").unwrap(), "fleet").unwrap()
}

/// A graph with its schema, served on loopback; returns the address.
async fn serve() -> SocketAddr {
  let graph = run(Graph::memory(GraphConfig::new(
    WriterId::new("server").unwrap(),
  )))
  .await
  .unwrap();
  run(graph.transact(schema())).await.unwrap();
  // The vpilot's fleet space is shared with every caller; everything else is private.
  let access = OwnSpaces::new().share(fleet());
  let group = GraphApiService::group(GraphServer::new(graph, access));
  let tokens: Tokens = Arc::new(HashMap::from([
    ("t-desktop", "desktop-1"),
    ("t-vpilot", "vpilot-1"),
    ("t-bad", "not a writer!"),
  ]));
  let app = RpcServer::new(group)
    .with_websocket(RpcWsConfig::default())
    .router()
    .with_state(DynEnv::new())
    .into_axum()
    .layer(from_fn_with_state(tokens, authenticate));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move {
    let _ = axum::serve(
      listener,
      app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await;
  });
  addr
}

async fn client(addr: SocketAddr, token: Option<&str>) -> GraphClient<WsClient> {
  let mut request = format!("ws://{addr}/rpc/ws").into_client_request().unwrap();
  if let Some(t) = token {
    request
      .headers_mut()
      .insert("authorization", format!("Bearer {t}").parse().unwrap());
  }
  GraphClient::new(
    WsClient::connect_with(request, &WsClientConfig::default())
      .await
      .unwrap(),
  )
}

fn agent(name: &str) -> TxDraft {
  let mut d = TxDraft::new("fleet");
  let a = d.entity("Agent");
  d.assert(a, "name", name);
  d
}

fn names() -> Query {
  Query::find([v("n")]).when(edge(v("_a"), "name", v("n")))
}

fn texts(rows: &[id_effect_graph::Row]) -> Vec<String> {
  let mut t: Vec<String> = rows.iter().map(|r| r.0[0].to_string()).collect();
  t.sort();
  t
}

/// The guard refused the call (401) before any handler ran.
fn unauthenticated(e: &RemoteError) -> bool {
  matches!(
    e,
    RpcCallError::Transport(TransportError::Refused { status: 401, .. })
  )
}

fn forbidden(e: &RemoteError) -> bool {
  matches!(e, RpcCallError::Typed(GraphRpcError::Forbidden { .. }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callers_write_their_own_spaces_and_read_their_scope() {
  let addr = serve().await;
  let vpilot = client(addr, Some("t-vpilot")).await;
  let desktop = client(addr, Some("t-desktop")).await;

  let r = run(vpilot.transact(agent("claude-1"))).await.unwrap();
  assert_eq!(
    r.tx.writer().as_str(),
    "vpilot-1",
    "the caller's principal is its writer"
  );
  let mut private = TxDraft::new("private");
  let n = private.entity("Note");
  private.assert(n, "text", "the desktop's own");
  run(desktop.transact(private)).await.unwrap();
  let mut mine = TxDraft::new("fleet");
  let a = mine.entity("Agent");
  mine.assert(a, "name", "desktop-agent");
  run(desktop.transact(mine)).await.unwrap();

  // The desktop reads its own spaces and the shared fleet; the vpilot only its own.
  let seen = run(desktop.query(names())).await.unwrap();
  assert_eq!(texts(&seen.rows), ["\"claude-1\"", "\"desktop-agent\""]);
  let seen = run(vpilot.query(names())).await.unwrap();
  assert_eq!(texts(&seen.rows), ["\"claude-1\""]);
  let notes = Query::find([v("t")]).when(edge(v("_n"), "text", v("t")));
  assert!(run(vpilot.query(notes)).await.unwrap().is_empty());

  // Nobody declares schema remotely unless allowed; a principal that is not a writer id writes
  // nothing.
  assert!(forbidden(
    &run(desktop.transact(schema())).await.unwrap_err()
  ));
  let bad = client(addr, Some("t-bad")).await;
  assert!(forbidden(&run(bad.transact(agent("x"))).await.unwrap_err()));
  // Typed errors cross: an unknown kind is a schema refusal.
  let mut robot = TxDraft::new("fleet");
  robot.entity("Robot");
  assert!(matches!(
    run(vpilot.transact(robot)).await.unwrap_err(),
    RpcCallError::Typed(GraphRpcError::Schema { .. })
  ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anonymous_callers_are_refused() {
  let addr = serve().await;
  let anonymous = client(addr, None).await;
  let err = run(anonymous.query(names())).await.unwrap_err();
  assert!(unauthenticated(&err), "{err:?}");
  let err = run(anonymous.transact(agent("x"))).await.unwrap_err();
  assert!(unauthenticated(&err), "{err:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watches_stream_deltas_and_resume_after_a_cursor() {
  let addr = serve().await;
  let vpilot = client(addr, Some("t-vpilot")).await;
  let desktop = client(addr, Some("t-desktop")).await;
  run(vpilot.transact(agent("claude-1"))).await.unwrap();

  // The first change is the answer; the next one arrives when the vpilot writes.
  let watching = desktop
    .watch(names(), None)
    .flat_map(|s| s.take(2).run_collect());
  let writer = id_effect::sleep::<RemoteError, _>(Duration::from_millis(200))
    .flat_map(move |()| vpilot.transact(agent("claude-2")));
  let (changes, _) = run(id_effect::zip_par(watching, writer)).await.unwrap();
  assert_eq!(texts(&changes[0].added), ["\"claude-1\""]);
  assert_eq!(texts(&changes[1].added), ["\"claude-2\""]);
  let last = changes[1].cursor;

  // Disconnected, the desktop misses two writes; resuming from its last cursor brings exactly
  // those, not the whole answer again.
  let vpilot = client(addr, Some("t-vpilot")).await;
  run(vpilot.transact(agent("claude-3"))).await.unwrap();
  run(vpilot.transact(agent("claude-4"))).await.unwrap();
  let desktop = client(addr, Some("t-desktop")).await;
  let resumed = run(
    desktop
      .watch(names(), Some(last))
      .flat_map(|s| s.take(1).run_collect()),
  )
  .await
  .unwrap();
  assert_eq!(texts(&resumed[0].added), ["\"claude-3\"", "\"claude-4\""]);
  assert!(resumed[0].removed.is_empty());
  assert!(resumed[0].cursor > last);
  // A cursor past the log's head is refused, typed.
  let ahead = run(
    desktop
      .watch(names(), Some(Cursor(1_000)))
      .flat_map(|s| s.take(1).run_collect()),
  )
  .await;
  assert!(
    matches!(
      ahead,
      Err(RpcCallError::Typed(GraphRpcError::Invalid { .. }))
    ),
    "{ahead:?}"
  );
}
