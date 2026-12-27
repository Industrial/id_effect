# id_effect_graph

A temporal statement graph for [`id_effect`](https://github.com/Industrial/id_effect) programs
(tier `platform`, ADR 0010 Amendment 10; design in
[ADR 0022](../../docs/adrs/0022-temporal-statement-graph.md)).

> **Not the old crate.** `id_effect_graph` 0.4.0 on crates.io was an unrelated DAG and
> topological-sort helper (retired to labs in ADR 0010 Amendment 1, later removed). This crate
> takes the name over at the workspace version; it shares nothing with 0.4.0.

- **Statements, not edges.** Every edge is a `Statement` with an id, so a statement can be the
  subject of another (`edge_as`, `Ref::Statement`): who asserted it, why, how sure.
- **Immutable transactions, two times.** A `Tx` is never changed. Each statement is valid over
  an `Interval` (valid time) and was recorded at its transaction's hybrid logical clock (record
  time). Retraction closes the valid interval; nothing is deleted. `AsOf { valid, recorded }`
  reads any past.
- **Spaces with one writer.** A `SpaceId` is `owner/name`; only `owner` writes it, so two graphs
  merge by set union (`Graph::merge`, commutative and idempotent).
- **Schema as statements.** Kinds and predicates are declared in the writer's `schema` space
  (`TxDraft::declare_kind`, `PredDecl`) and checked on every write: kind, domain, range,
  cardinality.
- **Datalog.** `Query` with rules, recursion, stratified negation (`not`), aggregates (`count`,
  `sum`, `min`, `max`) and comparisons, evaluated semi-naively at a point in time.
- **Live.** `Graph::watch(query, cursor)` streams one `Change { cursor, added, removed }` per
  transaction that changes the answer; a caller that reconnects with its last cursor gets the
  difference, not a reload.
- **Durable.** The log is an `id_effect_events` `EventStore` (memory, `FileJournal`,
  `SqlEventJournal` on PostgreSQL or SQLite with features `pg` / `sqlite`), replayed on open from
  the latest snapshot. `Graph::export_nquads` writes RDF 1.2 N-Quads with reifiers.

```rust
use id_effect::Exit;
use id_effect_graph::{
  AsOf, Graph, GraphConfig, PredDecl, Query, Rule, Timestamp, TxDraft, ValueType, WriterId, edge,
  rel, v,
};

let program = Graph::memory(GraphConfig::new(WriterId::new("host-1").unwrap())).flat_map(|graph| {
  let mut schema = TxDraft::schema();
  schema.declare_kind("Task");
  schema.declare_predicate(PredDecl::new("title").subject_kind("Task").value(ValueType::Str).one());
  schema.declare_predicate(PredDecl::new("blocks").subject_kind("Task").object_kind("Task"));

  // a blocks b blocks c, from 1000 ms on.
  let mut facts = TxDraft::new("work").valid_from(Timestamp(1_000));
  let (a, b, c) = (facts.entity("Task"), facts.entity("Task"), facts.entity("Task"));
  facts.assert(a, "title", "design");
  facts.assert(c, "title", "ship");
  facts.assert(a, "blocks", b);
  facts.assert(b, "blocks", c);

  // What does "ship" wait on, transitively? A recursive rule.
  let upstream = Rule::new("up", [v("x"), v("y")]).when(edge(v("x"), "blocks", v("y")));
  let step = Rule::new("up", [v("x"), v("z")])
    .when(edge(v("x"), "blocks", v("y")))
    .when(rel("up", [v("y"), v("z")]));
  let waits = Query::find([v("t")])
    .rule(upstream)
    .rule(step)
    .when(edge(v("s"), "title", "ship"))
    .when(rel("up", [v("before"), v("s")]))
    .when(edge(v("before"), "title", v("t")));
  let earlier = waits.clone().as_of(AsOf::valid_at(Timestamp(999)));

  let (g1, g2, g3) = (graph.clone(), graph.clone(), graph.clone());
  graph
    .transact(schema)
    .flat_map(move |_| g1.transact(facts))
    .flat_map(move |_| g2.query(waits))
    .flat_map(move |now| g3.query(earlier).map(move |then| (now, then)))
});
let Exit::Success((now, then)) = program.block_on() else { panic!() };
assert_eq!(now.rows[0].0[0].to_string(), "\"design\"");
assert!(then.is_empty());
```

## The three calls

| Call | Type | |
|---|---|---|
| `graph.transact(draft)` | `Effect<TxReceipt, GraphError>` | checks the draft against the schema, appends it to the journal, indexes it |
| `graph.query(q)` | `Effect<Rows, GraphError>` | evaluates `q` at `q`'s `AsOf` (now by default) |
| `graph.watch(q, after)` | `Stream<Change, GraphError>` | the answer, then its changes; `after: Some(cursor)` resumes |

The same three are free functions over a `Graph` in the environment (`transact`, `query`,
`watch`), provided by `Graph::memory_layer`, `Graph::file_layer(dir, config)` or
`Graph::sql_layer(client, config)`. Replication between graphs is `transactions(after, limit)`
on one side and `merge(txs)` on the other.

`GraphError` splits by what the caller does next: `Schema` and `Invalid` (fix the draft),
`Query` (fix the query), `Conflict` (another process wrote the journal: reopen), `Journal`
(storage failed: retry or stop), `Forbidden` (the writer may not write that space).

`watch` is incremental: for a query without negation or aggregates (recursive rules included),
a transaction that only adds statements is joined against the kept answer, and only its new
statements are evaluated (semi-naive maintenance). A retraction, a negation, an aggregate, or an
interval boundary that "now" passed falls back to evaluating again and diffing. The changes are
the same either way, so callers never see which path ran.

## Remote consumers (feature `rpc`)

A desktop UI or the vpilot daemon talks to a graph in another process through the `Graph` RPC
service (`remote::GraphApi`, an `#[rpc::service]`): `transact` (mutation), `query` (query) and
`watch` (subscription; each item's cursor is its log position, so a reconnecting client resumes).

- **The caller's own space.** Every procedure needs an authenticated principal (the host's
  authentication layer, e.g. the kit's `auth`). `OwnSpaces` (the default `SpaceAccess`) makes the
  principal's id its writer id, so `transact` writes `<caller>/<draft.space()>` and nothing else;
  schema drafts are refused unless the writer is a `declarer`.
- **Scoped reads.** `query` and `watch` see the caller's own spaces, the spaces `share`d with
  everyone, and every schema space; statements outside the `Scope` match nothing, under `not`
  too. `SpaceAccess` is the seam where ADR 0019 channel capabilities will name the scope.
- **The client.** `GraphClient<T>` over any `id_effect_rpc` transport: `WsClient` (feature `ws`)
  for every kind over one WebSocket, `LocalTransport` in process.

The server, on an axum host (put the host's authentication layer around the router):

```rust,no_run
use id_effect::DynEnv;
use id_effect_graph::remote::{GraphApiService, GraphServer, OwnSpaces};
use id_effect_graph::{Graph, SpaceId};
use id_effect_rpc::RpcServer;
use id_effect_rpc::transport::ws::RpcWsConfig;

fn app(graph: Graph, fleet_space: SpaceId) -> axum::Router {
  let server = GraphServer::new(graph, OwnSpaces::new().share(fleet_space));
  RpcServer::new(GraphApiService::group(server))
    .with_websocket(RpcWsConfig::default()) // GET /rpc/ws
    .router()
    .with_state(DynEnv::new())
    .into_axum()
}
```

A client transacts into its own space, queries, and follows the answer with resume:

```rust,no_run
use id_effect_graph::remote::GraphClient;
use id_effect_graph::{Cursor, Query, TxDraft, edge, v};
use id_effect_rpc::client::ws::{WsClient, WsClientConfig};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

async fn follow(last_seen: Option<Cursor>) -> Result<(), Box<dyn std::error::Error>> {
  let mut request = "wss://atlas.example/rpc/ws".into_client_request()?;
  request.headers_mut().insert("authorization", "Bearer <token>".parse()?);
  let graph = GraphClient::new(WsClient::connect_with(request, &WsClientConfig::default()).await?);

  let mut report = TxDraft::new("fleet").source("vpilot");
  let agent = report.entity("Agent");
  report.assert(agent, "name", "claude-1");
  let agents = Query::find([v("name")]).when(edge(v("_a"), "name", v("name")));

  let (g1, g2) = (graph.clone(), graph.clone());
  let program = graph
    .transact(report)                               // into <caller>/fleet
    .flat_map(move |_| g1.query(agents.clone()).map(move |rows| (rows, agents)))
    .flat_map(move |(_rows, agents)| g2.watch(agents, last_seen))  // resumes after `last_seen`
    .flat_map(|changes| changes.take(1).run_collect());
  let _ = program; // run it on the client's runtime, e.g. `TokioRuntime::current()?.run(program)`
  Ok(())
}
```

The whole round trip runs on loopback in `examples/030_remote.rs`: a server, a vpilot daemon
that transacts, and a desktop UI that queries, watches, disconnects and resumes from its last
cursor.

## Examples

```bash
cargo run -p id_effect_graph --example 010_quickstart     # schema, facts, a query, a resumed watch
cargo run -p id_effect_graph --example 020_file_journal   # durable directory, snapshots, as_of, N-Quads
cargo run -p id_effect_graph --example 030_remote --features rpc  # the Graph service over WebSocket
cargo run -p atlas-lite                                   # the reference app: "what is waiting on me"
```

## Limits of this release

- Incremental `watch` covers monotone queries on transactions that only add statements; others
  are evaluated again (retractions in recursive queries are the DBSP step still to come).
- Spaces are scoped by principal through `SpaceAccess`; channel capabilities (ADR 0019) replace
  the principal when they land.
- One process writes a journal; a second one gets `GraphError::Conflict` and must reopen.
- The indexes are in memory; the store is as large as its log.
