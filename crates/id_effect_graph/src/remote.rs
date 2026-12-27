//! The graph over RPC (ADR 0022 §5, feature `rpc`): the `Graph` contract, its server and a
//! client.
//!
//! The three calls cross the wire as three procedures of one `#[rpc::service]`, `GraphApi`
//! (contract name `Graph`, version 1):
//!
//! | Procedure | Kind | What it does |
//! |---|---|---|
//! | `Graph.transact` | mutation | commits a [`TxDraft`] as the caller's writer, into the caller's own space |
//! | `Graph.query` | query | runs a [`Query`] over the spaces the caller's [`Scope`] names |
//! | `Graph.watch` | subscription | the query's [`Change`]s, resumable: each item carries its log position as the cursor |
//!
//! **Spaces are scoped by the caller.** Every procedure needs an authenticated principal
//! ([`CurrentPrincipal`], put in the call by the host's authentication layer). A
//! [`SpaceAccess`] maps it to the writer it writes as (spaces are single-writer, so a caller can
//! only ever write its own) and to the [`Scope`] it reads. [`OwnSpaces`] is the default: the
//! principal's id is its writer id, it reads its own spaces and the ones shared with everyone,
//! and only the writers it names may declare schema. When channel capabilities (ADR 0019) land,
//! a capability names the writer and the scope instead of the principal; [`SpaceAccess`] is that
//! seam.
//!
//! [`GraphClient`] is the client over any [`RpcTransport`] (`LocalTransport` in process,
//! `WsClient` with `id_effect_rpc`'s `ws` feature for subscriptions over a network).

use std::collections::BTreeSet;
use std::sync::Arc;

use id_effect::{Ctx, DynEnv, Effect, Stream, fail, succeed};
use id_effect_authz::CurrentPrincipal;
use id_effect_authz::authenticated;
use id_effect_authz::guard::Guard;
use id_effect_rpc as rpc;
use id_effect_rpc::WireSchema;
use id_effect_rpc::kinds::{Subscription, SubscriptionItem};
use id_effect_rpc::service::{RpcCallError, RpcSchema, RpcTransport};
use id_effect_rpc::wire::{Cursor as WireCursor, CursorSource, InputIssue};

use crate::draft::{TxDraft, TxReceipt};
use crate::error::GraphError;
use crate::graph::Graph;
use crate::id::WriterId;
use crate::model::{SCHEMA_SPACE, SpaceId};
use crate::query::{Change, Cursor, Query, Rows};
use crate::scope::Scope;

/// Wire types cross as their serde JSON form; decoding is parsing (names, ids and spaces are
/// validated as they decode), and a draft's placeholders are checked again when it is minted.
macro_rules! serde_wire {
  ($($ty:ty => $description:literal),* $(,)?) => {$(
    impl RpcSchema for $ty {
      fn wire_schema() -> WireSchema<Self> {
        WireSchema::from_fns(
          |value| {
            <$ty as serde::Deserialize>::deserialize(value).map_err(|e| {
              vec![InputIssue {
                path: String::new(),
                message: e.to_string(),
              }]
            })
          },
          |item| serde_json::to_value(item).map_err(|e| e.to_string()),
          serde_json::json!({ "type": "object", "description": $description }),
        )
      }
    }
  )*};
}

serde_wire! {
  TxDraft => "id_effect_graph::TxDraft: a transaction to commit, with placeholders",
  TxReceipt => "id_effect_graph::TxReceipt: the committed transaction, its position and minted ids",
  Query => "id_effect_graph::Query: a Datalog query at a point in time",
  Rows => "id_effect_graph::Rows: a query's answer",
  Change => "id_effect_graph::Change: rows added and removed at a log position",
}

/// What a remote caller gets back when a call fails, split as [`GraphError`] is.
#[derive(Clone, Debug, PartialEq, Eq, rpc::RpcErrorUnion)]
pub enum GraphRpcError {
  /// The schema refused the draft (fix the statement or declare the schema).
  #[rpc(status = 422)]
  Schema {
    /// What it refused.
    message: String,
  },
  /// The draft or a cursor is malformed.
  #[rpc(status = 400)]
  Invalid {
    /// What is wrong.
    message: String,
  },
  /// The query cannot be planned.
  #[rpc(status = 400)]
  Query {
    /// Why.
    message: String,
  },
  /// Another process wrote the journal (the server reopens).
  #[rpc(status = 409)]
  Conflict {
    /// The position the write expected.
    expected: i64,
    /// The position it found.
    found: i64,
  },
  /// The caller may not write that space, declare schema, or has no writer.
  #[rpc(status = 403)]
  Forbidden {
    /// The writer it would write as.
    writer: String,
    /// The space.
    space: String,
  },
  /// Storage failed on the server (the detail stays in the server's logs).
  #[rpc(internal)]
  Journal {
    /// The server-side detail (never sent).
    detail: String,
  },
}

fn signed(n: u64) -> i64 {
  i64::try_from(n).unwrap_or(i64::MAX)
}

impl From<GraphError> for GraphRpcError {
  fn from(e: GraphError) -> Self {
    match e {
      GraphError::Schema(v) => Self::Schema {
        message: v.to_string(),
      },
      GraphError::Invalid(v) => Self::Invalid {
        message: v.to_string(),
      },
      GraphError::Query(v) => Self::Query {
        message: v.to_string(),
      },
      GraphError::Conflict { expected, found } => Self::Conflict {
        expected: signed(expected),
        found: signed(found),
      },
      GraphError::Forbidden { writer, space } => Self::Forbidden { writer, space },
      other => Self::Journal {
        detail: other.to_string(),
      },
    }
  }
}

/// Who may write and read what: the seam where channel capabilities (ADR 0019) will plug in.
pub trait SpaceAccess: Send + Sync + 'static {
  /// The writer `principal` writes as (`None`: it may not write).
  fn writer(&self, principal: &CurrentPrincipal) -> Option<WriterId>;

  /// Whether `writer` may declare kinds and predicates (write its schema space). The schema in
  /// force is the union of every writer's, so this is a privilege.
  fn may_declare(&self, writer: &WriterId) -> bool;

  /// The spaces `principal` reads.
  fn scope(&self, principal: &CurrentPrincipal) -> Scope;
}

/// The default [`SpaceAccess`]: an authenticated principal writes as the writer named by its
/// id, reads its own spaces plus the [shared](Self::share) ones, and declares schema only when
/// [allowed](Self::declarer).
#[derive(Clone, Debug, Default)]
pub struct OwnSpaces {
  shared: BTreeSet<SpaceId>,
  declarers: BTreeSet<WriterId>,
}

impl OwnSpaces {
  /// Own spaces only; nobody declares schema remotely.
  pub fn new() -> Self {
    Self::default()
  }

  /// Every caller also reads `space`.
  #[must_use]
  pub fn share(mut self, space: SpaceId) -> Self {
    self.shared.insert(space);
    self
  }

  /// `writer` may declare schema remotely.
  #[must_use]
  pub fn declarer(mut self, writer: WriterId) -> Self {
    self.declarers.insert(writer);
    self
  }
}

impl SpaceAccess for OwnSpaces {
  fn writer(&self, principal: &CurrentPrincipal) -> Option<WriterId> {
    if !principal.is_authenticated() {
      return None;
    }
    WriterId::new(principal.id()).ok()
  }

  fn may_declare(&self, writer: &WriterId) -> bool {
    self.declarers.contains(writer)
  }

  fn scope(&self, principal: &CurrentPrincipal) -> Scope {
    let own = self.writer(principal);
    let shared = self.shared.iter().cloned().fold(Scope::new(), Scope::space);
    match own {
      Some(w) => shared.owner(w),
      None => shared,
    }
  }
}

/// The guard on every procedure: an authenticated principal (401 otherwise).
pub fn graph_caller() -> Guard {
  Guard::new("graph.caller", authenticated())
}

/// The graph as a remote service (ADR 0022 §5). Version 1 of the `Graph` contract.
#[rpc::service(version = 1, name = "Graph")]
pub trait GraphApi {
  /// Commits a draft as the caller's writer, into the caller's own space named by the draft.
  #[mutation]
  #[guard(graph_caller())]
  fn transact(&self, draft: TxDraft) -> Effect<TxReceipt, GraphRpcError, DynEnv>;

  /// Runs a query over the spaces the caller reads.
  #[query]
  #[guard(graph_caller())]
  fn query(&self, query: Query) -> Effect<Rows, GraphRpcError, DynEnv>;

  /// The query's answer and then its changes over the spaces the caller reads; resumes after
  /// the cursor of the last change seen.
  #[subscription]
  #[guard(graph_caller())]
  fn watch(
    &self,
    query: Query,
    after: Option<WireCursor>,
  ) -> Effect<Subscription<Change, GraphRpcError>, GraphRpcError, DynEnv>;
}

/// The server side of [`GraphApi`]: a [`Graph`] and the [`SpaceAccess`] that scopes callers.
///
/// Mount it with `GraphApiService::server(GraphServer::new(graph, OwnSpaces::new()))` (or
/// `register` / `group` / `mount`, as for any `#[rpc::service]`).
#[derive(Clone)]
pub struct GraphServer {
  graph: Graph,
  access: Arc<dyn SpaceAccess>,
}

impl std::fmt::Debug for GraphServer {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("GraphServer")
      .field("graph", &self.graph)
      .finish_non_exhaustive()
  }
}

impl GraphServer {
  /// Serves `graph` to callers scoped by `access`.
  pub fn new(graph: Graph, access: impl SpaceAccess) -> Self {
    Self {
      graph,
      access: Arc::new(access),
    }
  }
}

/// The call's principal (anonymous without one), as the host's authentication layer put it in
/// the call's capabilities.
fn principal<E: Send + 'static>() -> Effect<CurrentPrincipal, E, DynEnv> {
  Effect::from_ctx(|ctx: Ctx<DynEnv>| async move {
    Ok(
      ctx
        .env()
        .try_get::<CurrentPrincipal>()
        .map_or_else(|_| CurrentPrincipal::anonymous(), |p| (*p).clone()),
    )
  })
}

fn forbidden(writer: impl Into<String>, space: impl Into<String>) -> GraphRpcError {
  GraphRpcError::Forbidden {
    writer: writer.into(),
    space: space.into(),
  }
}

impl GraphApi for GraphServer {
  fn transact(&self, draft: TxDraft) -> Effect<TxReceipt, GraphRpcError, DynEnv> {
    let server = self.clone();
    principal().flat_map(move |who: CurrentPrincipal| {
      let Some(writer) = server.access.writer(&who) else {
        return fail(forbidden(who.id(), draft.space()));
      };
      if draft.space() == SCHEMA_SPACE && !server.access.may_declare(&writer) {
        return fail(forbidden(writer.as_str(), draft.space()));
      }
      server
        .graph
        .transact_as(writer, draft)
        .map_err(GraphRpcError::from)
        .any_env::<DynEnv>()
    })
  }

  fn query(&self, query: Query) -> Effect<Rows, GraphRpcError, DynEnv> {
    let server = self.clone();
    principal().flat_map(move |who: CurrentPrincipal| {
      let scope = server.access.scope(&who);
      server
        .graph
        .query_in(scope, query)
        .map_err(GraphRpcError::from)
        .any_env::<DynEnv>()
    })
  }

  fn watch(
    &self,
    query: Query,
    after: Option<WireCursor>,
  ) -> Effect<Subscription<Change, GraphRpcError>, GraphRpcError, DynEnv> {
    let after = match after {
      None => None,
      Some(c) if c.source == CursorSource::Events => Some(Cursor(c.position)),
      Some(_) => {
        return fail(GraphRpcError::Invalid {
          message: "the cursor is not a graph log position".to_owned(),
        });
      }
    };
    let server = self.clone();
    principal().flat_map(move |who: CurrentPrincipal| {
      let scope = server.access.scope(&who);
      let changes = server
        .graph
        .watch_env::<DynEnv>(Some(scope), query, after)
        .map_err(GraphRpcError::from)
        .map(|change: Change| {
          let cursor = WireCursor::events(change.cursor.0);
          SubscriptionItem::new(change).with_cursor(cursor)
        });
      succeed(Subscription::new(changes))
    })
  }
}

/// What a remote call fails with: a member of [`GraphRpcError`], or a transport or protocol
/// failure.
pub type RemoteError = RpcCallError<GraphRpcError>;

/// The graph's three calls from another process, over any [`RpcTransport`].
///
/// Over WebSocket (`id_effect_rpc` feature `ws`), the caller authenticated by its bearer token:
///
/// ```no_run
/// use id_effect_graph::remote::GraphClient;
/// use id_effect_graph::{Query, TxDraft, edge, v};
/// use id_effect_rpc::client::ws::{WsClient, WsClientConfig};
/// use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
///
/// # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
/// let mut request = "wss://atlas.example/rpc/ws".into_client_request()?;
/// request.headers_mut().insert("authorization", "Bearer token".parse()?);
/// let graph = GraphClient::new(WsClient::connect_with(request, &WsClientConfig::default()).await?);
///
/// let mut note = TxDraft::new("notes");
/// let n = note.entity("Note");
/// note.assert(n, "text", "hello");
/// let texts = Query::find([v("t")]).when(edge(v("_n"), "text", v("t")));
/// let (g1, g2) = (graph.clone(), graph.clone());
/// // Commit, then follow the answer live from that commit on.
/// let changes = graph
///   .transact(note)
///   .flat_map(move |_| g1.watch(texts, None))
///   .flat_map(|changes| changes.take(1).run_collect());
/// # let _ = (changes, g2);
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct GraphClient<T> {
  inner: GraphApiClient<T>,
}

impl<T> std::fmt::Debug for GraphClient<T> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("GraphClient").finish_non_exhaustive()
  }
}

impl<T: RpcTransport> GraphClient<T> {
  /// A client calling through `transport`.
  pub fn new(transport: T) -> Self {
    Self {
      inner: GraphApiService::client(transport),
    }
  }

  /// Commits `draft` into the caller's own space `draft.space()`.
  pub fn transact(&self, draft: TxDraft) -> Effect<TxReceipt, RemoteError> {
    self.inner.transact(draft)
  }

  /// Runs `query` over the spaces the caller reads.
  pub fn query(&self, query: Query) -> Effect<Rows, RemoteError> {
    self.inner.query(query)
  }

  /// The answer to `query`, then its changes; with `after` (the [`Change::cursor`] of the last
  /// change seen, kept across disconnects) the first change is only what changed since.
  pub fn watch(
    &self,
    query: Query,
    after: Option<Cursor>,
  ) -> Effect<Stream<Change, RemoteError>, RemoteError> {
    self
      .inner
      .watch(query, after.map(|c| WireCursor::events(c.0)))
      .map(|items| items.map(|item: SubscriptionItem<Change>| item.value))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use id_effect_authz::BasicPrincipal;

  fn space(writer: &str, name: &str) -> SpaceId {
    SpaceId::new(WriterId::new(writer).expect("writer"), name).expect("space")
  }

  #[test]
  fn own_spaces_scope_a_principal_to_its_writer_and_the_shared_spaces() {
    let access = OwnSpaces::new()
      .share(space("vpilot-1", "fleet"))
      .declarer(WriterId::new("admin").expect("writer"));
    let ada = CurrentPrincipal::new(BasicPrincipal::new("ada"));
    assert_eq!(
      access.writer(&ada).map(|w| w.as_str().to_owned()),
      Some("ada".to_owned())
    );
    let scope = access.scope(&ada);
    assert!(scope.contains(&space("ada", "notes")));
    assert!(scope.contains(&space("vpilot-1", "fleet")));
    assert!(!scope.contains(&space("vpilot-1", "private")));
    assert!(!scope.contains(&space("bob", "notes")));
    // Anonymous callers write nothing and read only what is shared.
    let anonymous = CurrentPrincipal::anonymous();
    assert!(access.writer(&anonymous).is_none());
    assert!(!access.scope(&anonymous).contains(&space("ada", "notes")));
    assert!(access.may_declare(&WriterId::new("admin").expect("writer")));
    assert!(!access.may_declare(&WriterId::new("ada").expect("writer")));
  }

  #[test]
  fn graph_errors_map_to_their_wire_members() {
    let conflict = GraphRpcError::from(GraphError::Conflict {
      expected: 3,
      found: 5,
    });
    assert_eq!(
      conflict,
      GraphRpcError::Conflict {
        expected: 3,
        found: 5
      }
    );
    let forbidden = GraphRpcError::from(GraphError::Forbidden {
      writer: "ada".to_owned(),
      space: "bob/notes".to_owned(),
    });
    assert!(matches!(forbidden, GraphRpcError::Forbidden { .. }));
    assert_eq!(signed(u64::MAX), i64::MAX);
  }
}
