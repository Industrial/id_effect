# The statement graph (`id_effect_graph`)

Some state is not a table and not an event stream: which agent runs on which host, which
session asked whom for what, who said so and since when. `id_effect_graph` keeps that state as a
graph of **statements** ([ADR 0022](https://github.com/Industrial/id_effect/blob/main/docs/adrs/0022-temporal-statement-graph.md)),
with three calls on one capability:

```text
graph.transact(draft)    Effect<TxReceipt, GraphError>
graph.query(q)           Effect<Rows, GraphError>
graph.watch(q, cursor)   Stream<Change, GraphError>
```

Through the kit it is the `graph` feature (`id_effect_kit::statement_graph`).

## Statements, transactions, two times

A statement is `subject predicate object` with an id of its own, so another statement can be
about it (`edge_as` binds a statement's id in a query; `Ref::Statement` names it in a draft).
Statements arrive in transactions (`TxDraft`), which are never changed. Each statement is
**valid** over an interval (from `valid_from`, by default the time of the transaction) and was
**recorded** at its transaction's hybrid logical clock. A retraction closes the interval;
nothing is deleted. `AsOf { valid, recorded }` reads any past: "what was true at noon, as we
knew it at one".

Every transaction writes one **space**, `owner/name`, and only `owner` writes it. Two graphs
therefore merge by set union (`transactions` on one side, `merge` on the other), in any order,
any number of times.

## Schema is statements

Kinds and predicates are declared in the writer's `schema` space and checked on every write:

```rust
use id_effect::Exit;
use id_effect_graph::{GraphError, Graph, GraphConfig, PredDecl, SchemaViolation, TxDraft, ValueType, WriterId};

let program = Graph::memory(GraphConfig::new(WriterId::new("host-1").unwrap())).flat_map(|graph| {
  let mut schema = TxDraft::schema();
  schema.declare_kind("Host");
  schema.declare_predicate(PredDecl::new("status").subject_kind("Host").value(ValueType::Str).one());
  let mut bad = TxDraft::new("fleet");
  let host = bad.entity("Host");
  bad.assert(host, "status", 3_i64); // a number where the schema wants text
  let g = graph.clone();
  graph.transact(schema).flat_map(move |_| g.transact(bad))
});
let Exit::Failure(cause) = program.block_on() else { panic!() };
assert!(matches!(cause.fail_option(), Some(GraphError::Schema(SchemaViolation::Range { .. }))));
```

## Datalog, and watching an answer

A `Query` is Datalog: atoms (`edge`, `kind`, `rel`, comparisons), rules with recursion,
stratified negation (`not`) and aggregates (`count`, `sum`, `min`, `max`). `watch` turns a query
into a stream: the first change is the current answer, then one change per transaction that
changes it, each carrying the log `cursor`. A caller that comes back with its last cursor gets
the difference since then, not a reload:

```rust
use id_effect::Exit;
use id_effect_graph::{Graph, GraphConfig, PredDecl, Query, TxDraft, ValueType, WriterId, edge, v};

let program = Graph::memory(GraphConfig::new(WriterId::new("host-1").unwrap())).flat_map(|graph| {
  let mut schema = TxDraft::schema();
  schema.declare_kind("Host");
  schema.declare_predicate(PredDecl::new("name").subject_kind("Host").value(ValueType::Str));
  let hosts = Query::find([v("n")]).when(edge(v("_h"), "name", v("n")));
  let (g1, g2, g3) = (graph.clone(), graph.clone(), graph.clone());
  graph.transact(schema).flat_map(move |seen| {
    // The caller saw everything up to `seen`; then a host joined while it was away.
    let mut joined = TxDraft::new("fleet");
    let h = joined.entity("Host");
    joined.assert(h, "name", "mimir");
    g1.transact(joined)
      .flat_map(move |_| g2.watch(hosts, Some(id_effect_graph::Cursor(seen.position))).take(1).run_collect())
      .map(move |changes| (changes, g3.head()))
  })
});
let Exit::Success((changes, head)) = program.block_on() else { panic!() };
assert_eq!(changes[0].added.len(), 1);
assert_eq!(changes[0].cursor, head);
```

## Storage

The log is an `id_effect_events` event store, one stream, so a transaction's position in the
stream is its cursor. `Graph::memory_layer`, `Graph::file_layer(dir, config)` (a JSON-lines
journal and a snapshot file) and `Graph::sql_layer(client, config)` (PostgreSQL or SQLite) provide
it; opening replays the latest snapshot and the log after it. One process writes a journal: a
second one gets `GraphError::Conflict` and must reopen. `export_nquads` writes the graph as RDF 1.2
N-Quads with reifiers.

## Remote: the `Graph` service

With feature `rpc`, `id_effect_graph::remote` serves the three calls as an `#[rpc::service]`
(`Graph.transact`, `Graph.query`, `Graph.watch`). The caller's principal is its writer, so it
can only write its own spaces; a `SpaceAccess` (default `OwnSpaces`) gives it the `Scope` it reads
and decides who may declare schema. `GraphClient` calls it over any transport; `watch` items carry
the log position as their cursor, so a client that reconnects with its last cursor gets the
difference. `examples/030_remote.rs` runs a server, a writer and a resuming watcher on loopback.

Watches are incremental for queries without negation or aggregates: a transaction that only adds
statements is joined against the kept answer (through recursive rules too); anything else is
evaluated again and diffed.

The reference app, `examples/reference/atlas-lite`, models hosts, agents, sessions and permission
requests and answers "what is waiting on me", now and as of an earlier time.
