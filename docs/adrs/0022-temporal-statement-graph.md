# ADR 0022 — Temporal statement graph (`id_effect_graph`)

## Status

Accepted (owner, 2026-12-26; proposed the same day). The owner directed that the graph store be part of id_effect and ship in a
minor release, so that it builds on what id_effect already has. The tier is named in
[ADR 0010 Amendment 10](0010-crate-tiers.md#amendment-10-2026-12-26-for-the-graph). The model was
compared against RDF 1.2, labeled property graphs (ISO GQL), Amazon's OneGraph, Datomic / XTDB,
TypeDB and SQL tables; the comparison is summarised under *Alternatives considered*.

It builds on [ADR 0012](0012-platform-vision.md) (platform tier, reference apps as consumers, L4),
[ADR 0014](0014-one-call-surface.md) (RPC is the call surface),
[ADR 0018](0018-heterogeneous-mesh.md) (attested identities) and
[ADR 0019](0019-channel-capabilities.md) (channel capabilities).

## Context

Programs built on id_effect need to keep a graph of things and how they relate, where both
"things" and "relations" carry data, the set of kinds keeps growing, and several hosts write. The
first such consumer is an agent-fleet manager: agent sessions, VM slots, hosts, repositories,
worktrees, tickets, pull requests and permission prompts are nodes, and "waits for", "works in",
"opened" are edges with properties. It needs:

| | Requirement |
|---|---|
| R1 | Properties on edges, not only on nodes. |
| R2 | Statements about statements: who asserted an edge, from which source. |
| R3 | An open set of kinds, checked on write, without migrations. |
| R4 | History: the graph as it was at any past instant. Retraction ends a fact; it never deletes it. |
| R5 | Live queries that deliver changes, not re-runs, and resume after a reconnect. |
| R6 | Many writers, some offline, merged without coordination. |
| R7 | Write authority scoped to part of the graph and enforced by mesh capabilities. |
| R8 | Small enough for us to write and maintain; no SPARQL- or GQL-sized query language. |
| R9 | Effect-native: a Layer, typed errors, supervision, tests on `TestExecutor`. |

At v0.13.0 most of the machinery exists, but not the graph:

- **The log.** `id_effect_events` has an ordered, durable `EventStore`
  (`crates/id_effect_events/src/event_store.rs:30`) with `FileJournal` (`:276`) and
  `SqlEventJournal` (`sql_journal.rs:61`), projections (`projection.rs:9`,
  `projection_runner.rs:33`), snapshots (`snapshot.rs:38`) and `CatchUpSubscription`
  (`subscription.rs:258`).
- **Live streams.** `id_effect_rpc`'s `EventSubscription` (`subscription/events.rs`, feature
  `events`) turns an `EventLog` into a resumable stream whose cursor is the event's global
  position; `resume.rs` replays after a reconnect.
- **Transport and authority.** `#[rpc::service]` over the `id_effect_node` mesh; channel
  capabilities (ADR 0019) are accepted for 0.15.
- **Values.** `schema` (the `Schema` derive, wire validation) and `stm` for concurrent readers.

## Decision

Add a crate **`id_effect_graph`**: a temporal statement graph. The model takes one idea from each
of five existing models and nothing else.

### 1. The model

```rust
Entity    { id: Id, kind: Kind }
Statement { id: Id, subject: Ref, predicate: Pred, object: Ref | Value, space: SpaceId, valid: Interval }
Tx        { id: TxId, space: SpaceId, writer: Principal, source: Value, recorded: Hlc,
            asserts: Vec<Statement>, retracts: Vec<Id> }
Space     { id: SpaceId }
// Ref = Entity id | Statement id
```

- **Every edge is a statement with an identity** (OneGraph; RDF 1.2 triple terms). A statement's
  subject may itself be a statement, so properties of an edge, and claims about an edge, are
  ordinary statements (R1, R2). The property-graph API (`edge.prop("command")`) is a view over
  statements and costs nothing extra.
- **Facts are immutable and arrive in transactions** (Datomic, XTDB). A transaction is an entity:
  writer, source and record time are stated once per transaction, not on every statement (R2).
- **Two times** (bitemporal). `valid` is when a statement was true, as the writer says; `recorded`
  is a hybrid logical clock, when the store learnt it. A retraction closes `valid`; nothing is
  deleted (R4). Clock skew is visible, because both times are kept.
- **Spaces** (RDF named graphs). Every transaction belongs to one space and every space has one
  writer. A space is what a capability grants (R7). Reads may span spaces.
- **Ids without coordination.** `Id` and `TxId` are (writer, HLC, counter). The store is a
  grow-only set of transactions, so merging two hosts is a set union, commutative and idempotent
  (R6). There is no consensus and no conflict resolution, because no two writers share a space.

### 2. Kinds are schema, and schema is statements

A kind declares the predicates it allows, with domain, range and cardinality (TypeDB's typed
relations): `waits_for` runs from an `Agent` to a `PermissionRequest`, at most one open at a time.
Schema is stored as statements in a system space, so adding a kind is a transaction, not a
migration (R3). `transact` checks each statement against the schema as of that transaction and
fails with a typed `GraphError::Schema`.

### 3. Queries are Datalog with time

- Patterns over statements, binding the statement itself when asked (`edge_as(s, x, p, y)`);
  rules with recursion; stratified negation; aggregates; `as_of(valid, recorded)`.
- The first surface is a typed Rust builder, so a query is checked by the compiler. A text syntax
  for saved queries comes later and compiles to the same plan.
- There is no SPARQL, GQL or OWL reasoning (R8). RDF 1.2 N-Quads export (and later import) is the
  interop path: statement ids become reifiers, spaces become graph names.

### 4. Storage reuses `id_effect_events`

- The transaction log is an `EventStore` of `Tx`. Durability, both journals, snapshots and
  cursors come from `id_effect_events` unchanged.
- Five indexes (subject-predicate-object, predicate-object-subject, object-subject-predicate,
  kind, valid time) are a projection of the log, held for concurrent readers with `stm`, and
  snapshotted with `SnapshotStore`. A restart is snapshot plus log tail, which is crash-only.

### 5. The surface is three calls

```rust
graph.transact(tx)        // Effect<TxReceipt, GraphError, (Graph,)>
graph.query(q)            // Effect<Rows, GraphError, (Graph,)>
graph.watch(q, cursor)    // Stream<Change<Row>, GraphError, (Graph,)>
```

One `Graph` capability, provided by a Layer (memory, file or SQL journal), and one error type.
`watch` returns the current answer and then `Change`s (rows added and removed), resumable from the
log cursor (R5). Over the mesh the same three calls are a `#[rpc::service]` contract, with
`watch` on `EventSubscription`, and a writer's capability names its space (R7, once ADR 0019 lands).

### 6. Delivery: three minors

1. **Core** (target 0.14.0): model, transactions, spaces, the log on `EventStore`, indexes,
   Datalog with rules and `as_of`, schema checks, N-Quads export, the in-memory and file Layers.
   `watch` re-evaluates its query on every transaction and emits the difference. Property tests:
   merge is commutative and idempotent, `as_of` answers do not change when later transactions
   arrive, and retraction never loses a fact.
2. **Live and remote** (target 0.15.0, with ADR 0019): incremental evaluation behind the same
   `watch` (the DBSP approach: each transaction produces only the change to each open query,
   including through recursion), the RPC contract, and spaces bound to channel capabilities.
3. **Scale and text** (0.16.0 or later): snapshot compaction, the text query syntax, N-Quads
   import, and benchmarks in the scorecard.

The consumer that Rule 2 and ADR 0012 L4 require is a reference app,
`examples/reference/atlas-lite`: a small agent-fleet graph with a scripted feed, CI-tested and
depending on the crate through `id_effect_kit`. The full fleet manager lives outside this
repository and is not a consumer for promotion purposes.

### Non-goals

- OWL, RDFS inference or any reasoner beyond Datalog rules.
- Full SPARQL or GQL.
- Consensus, multi-writer spaces or sharding. Sharding waits for the 0.16-class scale work.
- Live migration of a store. Restart from snapshot plus log (ADR 0018).

## Consequences

- One new published crate, tracked as epic E13.7 of the plan of plans (T13): 0.14.0 gains its core
  and 0.15.0 its live and remote half. Both land before 0.18.0, the consolidation release that
  admits no new crates.
- `id_effect_events` gains a second real consumer, which strengthens the case for its own bar.
- Incremental recursive evaluation with retractions is the hardest part. Shipping re-evaluation
  first, behind the API it will keep, means callers never change when it lands.
- `id_effect_graph` on crates.io is ours: 0.4.0 was a DAG and topological-sort helper (no
  dependents) that went to labs in ADR 0010 Amendment 1 and was later removed. The new crate is
  unrelated to it, and its first release at the workspace version says so in its README and
  CHANGELOG.

## Alternatives considered

| Model | Why not as is |
|---|---|
| **RDF 1.2 + SPARQL 1.2** (Candidate Recommendation April 2026; SPARQL 1.2 a Working Draft) | Edge properties need an extra reifier statement each; no time; SPARQL is too large to own. We keep its triple terms, named graphs and its exchange format. |
| **Labeled property graph + ISO GQL** (ISO/IEC 39075, 2024) | Edge properties are native, but there are no statements about statements, no history and ids are local to one database; GQL is too large. Kùzu, the leading embedded engine, was archived in October 2025. We keep the property-graph view. |
| **OneGraph / multilayer graphs** (Amazon Neptune) | The right statement layer and the basis of §1, but it says nothing about time, live queries or many writers. |
| **Datoms and Datalog, bitemporal** (Datomic, XTDB v2) | The right history model and query language, but single-writer, and their edges are entities rather than statements. We keep transactions as data, two times and Datalog. |
| **Typed hypergraph** (TypeDB 3 / TypeQL) | The strongest schema, but a whole database to adopt and no history. We keep typed edges with domain, range and cardinality. |
| **Tables in `id_effect_sql`** (with SQL/PGQ) | Fastest to start; every new kind becomes a migration, and history and live queries are hand-built. Remains a journal backend under §4. |
| **Embed an existing engine** (Oxigraph, CozoDB, SurrealDB) | Each misses R4–R7, none is effect-native, and the owner prefers our own version. |
