//! The `Graph` capability end to end on the `TestExecutor`: transact, query, watch, layers,
//! journals and snapshots, merges, N-Quads.

use std::sync::Arc;
use std::time::Duration;

use id_effect::testing::run_test;
use id_effect::{Cause, Effect, Exit, sleep, zip_par};
use id_effect_events::{MemoryEventStore, MemorySnapshotStore, SnapshotStore};
use id_effect_graph::{
  AsOf, Change, Cursor, Datum, Graph, GraphConfig, GraphEnv, GraphError, GraphSnapshot, InvalidTx,
  PredDecl, Query, QueryError, Ref, Rows, SchemaViolation, Timestamp, Tx, TxDraft, Value,
  ValueType, WriterId, edge, edge_as, kind, not, query, transact, v, watch,
};

fn run<A: Send + 'static>(eff: Effect<A, GraphError>) -> Result<A, GraphError> {
  match run_test(eff) {
    Exit::Success(a) => Ok(a),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(other) => panic!("the effect died or was interrupted: {other:?}"),
  }
}

fn config(writer: &str) -> GraphConfig {
  GraphConfig::new(WriterId::new(writer).unwrap())
}

fn schema() -> TxDraft {
  let mut s = TxDraft::schema();
  s.declare_kind("Agent");
  s.declare_kind("Req");
  s.declare_predicate(
    PredDecl::new("name")
      .subject_kind("Agent")
      .value(ValueType::Str),
  );
  s.declare_predicate(
    PredDecl::new("status")
      .subject_kind("Agent")
      .value(ValueType::Str)
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("waits_for")
      .subject_kind("Agent")
      .object_kind("Req")
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("answered")
      .subject_kind("Req")
      .value(ValueType::Bool),
  );
  s
}

fn graph(writer: &str) -> Graph {
  let g = run(Graph::memory(config(writer))).unwrap();
  run(g.transact(schema())).unwrap();
  g
}

fn names() -> Query {
  Query::find([v("n")])
    .when(kind(v("a"), "Agent"))
    .when(edge(v("a"), "name", v("n")))
}

fn texts(rows: &Rows) -> Vec<String> {
  rows.rows.iter().map(|r| r.0[0].to_string()).collect()
}

fn add_agent(g: &Graph, name: &str) -> Ref {
  let mut d = TxDraft::new("fleet");
  let a = d.entity("Agent");
  d.assert(a, "name", name);
  run(g.transact(d)).unwrap().resolve(a).unwrap()
}

#[test]
fn transact_then_query_through_the_layer() {
  let program = transact::<GraphEnv, _>(schema())
    .flat_map(|_| {
      let mut d = TxDraft::new("fleet").source("test");
      let a = d.entity("Agent");
      d.assert(a, "name", "claude");
      transact::<GraphEnv, _>(d)
    })
    .flat_map(|receipt| query::<GraphEnv, _>(names()).map(move |rows| (receipt, rows)))
    .provide_layer(Graph::memory_layer(config("h1")));
  let (receipt, rows) = run(program).unwrap();
  assert_eq!(receipt.position, 2);
  assert_eq!(receipt.tx.writer().as_str(), "h1");
  assert_eq!(texts(&rows), ["\"claude\""]);
  assert_eq!(rows.columns, ["n"]);
}

#[test]
fn the_schema_is_checked_on_transact_and_nothing_is_written() {
  let g = graph("h1");
  let mut d = TxDraft::new("fleet");
  let a = d.entity("Agent");
  d.assert(a, "name", 42_i64);
  let err = run(g.transact(d)).unwrap_err();
  assert!(
    matches!(err, GraphError::Schema(SchemaViolation::Range { .. })),
    "{err}"
  );
  let mut d = TxDraft::new("fleet");
  d.entity("Robot");
  assert!(matches!(
    run(g.transact(d)),
    Err(GraphError::Schema(SchemaViolation::UnknownKind { .. }))
  ));
  assert_eq!(g.head(), Cursor(1));
  assert!(g.schema().has_kind("Agent"));
  assert_eq!(g.writer().as_str(), "h1");
  assert!(format!("{g:?}").contains("head: 1"));
}

#[test]
fn bad_queries_fail_typed() {
  let g = graph("h1");
  assert!(matches!(
    run(g.query(Query::find([v("x")]).when(edge(v("y"), "name", v("z"))))),
    Err(GraphError::Query(QueryError::Unsafe { .. }))
  ));
  assert!(matches!(
    run(g.query(Query::find([v("x")]))),
    Err(GraphError::Query(QueryError::Empty))
  ));
}

#[test]
fn cardinality_one_replaces_by_retracting() {
  let g = graph("h1");
  let mut d = TxDraft::new("fleet");
  let a = d.entity("Agent");
  let status = d.assert(a, "status", "idle");
  let r = run(g.transact(d)).unwrap();
  let (agent, status) = (r.resolve(a).unwrap(), r.id(status).unwrap());
  let mut d = TxDraft::new("fleet");
  d.assert(&agent, "status", "busy");
  assert!(matches!(
    run(g.transact(d)),
    Err(GraphError::Schema(SchemaViolation::Cardinality { .. }))
  ));
  let mut d = TxDraft::new("fleet");
  d.retract(status);
  d.assert(&agent, "status", "busy");
  run(g.transact(d)).unwrap();
  let q = Query::find([v("s")]).when(edge(agent.clone(), "status", v("s")));
  assert_eq!(texts(&run(g.query(q)).unwrap()), ["\"busy\""]);
}

#[test]
fn as_of_reads_the_past_on_both_axes() {
  let g = graph("h1");
  let mut d = TxDraft::new("fleet").valid_from(Timestamp(1_000));
  let a = d.entity("Agent");
  let st = d.assert(a, "status", "idle");
  let r1 = run(g.transact(d)).unwrap();
  let mut d = TxDraft::new("fleet").valid_from(Timestamp(2_000));
  d.retract(r1.id(st).unwrap());
  d.assert(r1.resolve(a).unwrap(), "status", "busy");
  run(g.transact(d)).unwrap();
  let status = Query::find([v("s")]).when(edge(v("_a"), "status", v("s")));
  let at = |as_of| texts(&run(g.query(status.clone().as_of(as_of))).unwrap());
  assert_eq!(at(AsOf::now()), ["\"busy\""]);
  assert_eq!(at(AsOf::valid_at(Timestamp(1_500))), ["\"idle\""]);
  assert!(at(AsOf::valid_at(Timestamp(500))).is_empty());
  // As recorded before the second transaction, "idle" was still open at 2500.
  assert_eq!(at(AsOf::at(Timestamp(2_500), r1.recorded())), ["\"idle\""]);
}

#[test]
fn watch_starts_with_the_answer_and_streams_changes() {
  let g = graph("h1");
  add_agent(&g, "a");
  let (g1, g2) = (g.clone(), g.clone());
  let writer = sleep::<GraphError, _>(Duration::from_millis(10)).flat_map(move |()| {
    // A transaction that does not change the answer produces no change.
    let mut d = TxDraft::new("other");
    d.entity("Req");
    g1.transact(d).flat_map(move |_| {
      let mut d = TxDraft::new("fleet");
      let a = d.entity("Agent");
      d.assert(a, "name", "b");
      g2.transact(d)
    })
  });
  let changes = g.watch(names(), None).take(2).run_collect();
  let (changes, _) = run(zip_par(changes, writer)).unwrap();
  assert_eq!(changes.len(), 2);
  assert_eq!(changes[0].cursor, Cursor(2));
  assert_eq!(
    texts(&Rows {
      columns: vec![],
      rows: changes[0].added.clone()
    }),
    ["\"a\""]
  );
  assert_eq!(
    changes[1].cursor,
    Cursor(4),
    "the no-op transaction at 3 is skipped"
  );
  assert_eq!(
    texts(&Rows {
      columns: vec![],
      rows: changes[1].added.clone()
    }),
    ["\"b\""]
  );
  assert!(changes[1].removed.is_empty());
}

#[test]
fn watch_resumes_after_a_cursor_with_the_difference() {
  let g = graph("h1");
  let a = add_agent(&g, "a");
  let cursor = g.head();
  add_agent(&g, "b");
  // Remove "a" by retracting its name.
  let name_stmt = run(g.query(Query::find([v("s")]).when(edge_as(v("s"), a, "name", v("_n")))))
    .unwrap()
    .rows[0]
    .0[0]
    .clone();
  let Datum::Ref(Ref::Statement(id)) = name_stmt else {
    panic!()
  };
  let mut d = TxDraft::new("fleet");
  d.retract(id);
  run(g.transact(d)).unwrap();
  let first: Vec<Change> = run(g.watch(names(), Some(cursor)).take(1).run_collect()).unwrap();
  let c = &first[0];
  assert_eq!(c.cursor, Cursor(4));
  assert_eq!(c.added.len(), 1);
  assert_eq!(c.removed.len(), 1);
  assert_eq!(c.removed[0].0[0], Datum::Value(Value::from("a")));
  // Resuming at the head yields an empty first change carrying the cursor.
  let head = run(g.watch(names(), Some(g.head())).take(1).run_collect()).unwrap();
  assert!(head[0].is_empty());
  assert_eq!(head[0].cursor, Cursor(4));
}

#[test]
fn watch_refuses_cursors_ahead_and_unplannable_queries() {
  let g = graph("h1");
  let ahead = run(g.watch(names(), Some(Cursor(99))).take(1).run_collect());
  assert_eq!(
    ahead.unwrap_err(),
    GraphError::Invalid(InvalidTx::CursorAhead {
      cursor: 99,
      head: 1
    })
  );
  let bad = run(g.watch(Query::find([v("x")]), None).take(1).run_collect());
  assert_eq!(bad.unwrap_err(), GraphError::Query(QueryError::Empty));
}

#[test]
fn watch_through_the_environment() {
  let program = transact::<GraphEnv, _>(schema())
    .flat_map(|_| watch::<GraphEnv, _>(names(), None).take(1).run_collect())
    .provide_layer(Graph::memory_layer(config("h1")));
  let changes = run(program).unwrap();
  assert_eq!(changes[0].cursor, Cursor(1));
  assert!(changes[0].added.is_empty());
}

#[test]
fn a_second_process_on_one_journal_is_a_conflict() {
  let journal = MemoryEventStore::<Tx>::new();
  let a = run(Graph::open(config("h1"), journal.clone(), None)).unwrap();
  let b = run(Graph::open(config("h1"), journal.clone(), None)).unwrap();
  run(a.transact(schema())).unwrap();
  assert_eq!(
    run(b.transact(schema())).unwrap_err(),
    GraphError::Conflict {
      expected: 0,
      found: 1
    }
  );
  // Reopening catches up.
  let c = run(Graph::open(config("h1"), journal, None)).unwrap();
  assert_eq!(c.head(), Cursor(1));
}

#[test]
fn reopening_replays_the_snapshot_and_the_tail() {
  let journal = MemoryEventStore::<Tx>::new();
  let snapshots = MemorySnapshotStore::<GraphSnapshot>::new();
  let shared: Arc<dyn SnapshotStore<GraphSnapshot>> = Arc::new(snapshots.clone());
  let cfg = config("h1").snapshot_every(2);
  let g = run(Graph::open(
    cfg.clone(),
    journal.clone(),
    Some(Arc::clone(&shared)),
  ))
  .unwrap();
  run(g.transact(schema())).unwrap();
  add_agent(&g, "a");
  add_agent(&g, "b");
  let snap = run(snapshots.load("id_effect_graph").map_err(GraphError::from))
    .unwrap()
    .unwrap();
  assert_eq!(snap.version, 2, "saved at the second transaction");
  let reopened = run(Graph::open(cfg, journal.clone(), Some(shared))).unwrap();
  assert_eq!(reopened.head(), Cursor(3));
  assert_eq!(
    texts(&run(reopened.query(names())).unwrap()),
    ["\"a\"", "\"b\""]
  );
  // A snapshot that does not fit the journal is ignored, never trusted.
  let wrong = MemorySnapshotStore::<GraphSnapshot>::new();
  run(
    wrong
      .save(&id_effect_events::Snapshot {
        stream_id: "id_effect_graph".into(),
        version: 9,
        state: GraphSnapshot::default(),
      })
      .map_err(GraphError::from),
  )
  .unwrap();
  let g = run(Graph::open(config("h1"), journal, Some(Arc::new(wrong)))).unwrap();
  assert_eq!(g.head(), Cursor(3));
  // Without a snapshot store, `snapshot` does nothing.
  run(g.snapshot()).unwrap();
}

#[test]
fn file_graphs_survive_a_restart() {
  let dir = tempfile::tempdir().unwrap();
  let cfg = config("h1").snapshot_every(1);
  let g = run(Graph::file(dir.path(), cfg.clone())).unwrap();
  run(g.transact(schema())).unwrap();
  add_agent(&g, "a");
  drop(g);
  let program = transact::<GraphEnv, _>({
    let mut d = TxDraft::new("fleet");
    let a = d.entity("Agent");
    d.assert(a, "name", "b");
    d
  })
  .flat_map(|_| query::<GraphEnv, _>(names()))
  .provide_layer(Graph::file_layer(dir.path(), cfg));
  assert_eq!(texts(&run(program).unwrap()), ["\"a\"", "\"b\""]);
  assert!(dir.path().join("snapshots.json").exists());
  let blocker = dir.path().join("a-file");
  std::fs::write(&blocker, "").unwrap();
  let bad = run(Graph::file(&blocker, config("h1")));
  assert!(matches!(bad, Err(GraphError::Journal(_))));
}

#[test]
fn merge_is_a_set_union() {
  let a = graph("ha");
  let b = graph("hb");
  add_agent(&a, "from-a");
  add_agent(&b, "from-b");
  let a_txs: Vec<Tx> = run(a.transactions(Cursor(0), usize::MAX))
    .unwrap()
    .into_iter()
    .map(|(_, t)| t)
    .collect();
  let b_txs: Vec<Tx> = run(b.transactions(Cursor(0), usize::MAX))
    .unwrap()
    .into_iter()
    .map(|(_, t)| t)
    .collect();
  let report = run(a.merge(b_txs.clone())).unwrap();
  assert_eq!(
    (report.added, report.skipped, report.head),
    (2, 0, Cursor(4))
  );
  let again = run(a.merge(b_txs.iter().chain(a_txs.iter()).cloned().collect())).unwrap();
  assert_eq!((again.added, again.skipped), (0, 4));
  assert_eq!(
    texts(&run(a.query(names())).unwrap()),
    ["\"from-a\"", "\"from-b\""]
  );
  // Merged clocks move forward: the next local transaction records after the merged ones.
  assert!(a.clock() >= b_txs[1].recorded());
  // A batch repeating a transaction adds it once; a forged one is refused.
  let c = run(Graph::memory(config("hc"))).unwrap();
  let twice = run(c.merge(vec![a_txs[0].clone(), a_txs[0].clone()])).unwrap();
  assert_eq!((twice.added, twice.skipped), (1, 1));
  let mut forged = a_txs[1].clone();
  forged.source = Value::from("forged");
  assert!(matches!(
    run(c.merge(vec![a_txs[1].clone(), forged.clone()])),
    Err(GraphError::Invalid(InvalidTx::Divergent(_)))
  ));
  run(c.merge(vec![a_txs[1].clone()])).unwrap();
  assert!(matches!(
    run(c.merge(vec![forged])),
    Err(GraphError::Invalid(InvalidTx::Divergent(_)))
  ));
  let mut stolen = b_txs[1].clone();
  stolen.space = id_effect_graph::SpaceId::new(WriterId::new("ha").unwrap(), "fleet").unwrap();
  assert!(matches!(
    run(c.merge(vec![stolen])),
    Err(GraphError::Invalid(InvalidTx::NotOwner { .. }))
  ));
  let empty = run(c.merge(vec![])).unwrap();
  assert_eq!(empty.added, 0);
  assert_eq!(run(a.transactions(Cursor(3), 1)).unwrap()[0].0, Cursor(4));
}

#[test]
fn nquads_export_through_the_graph() {
  let g = graph("h1");
  add_agent(&g, "a");
  let nq = run(g.export_nquads(AsOf::now())).unwrap();
  assert!(nq.contains("\"a\" <urn:id-effect:graph:space:h1/fleet> ."));
  assert!(nq.contains("rdf-syntax-ns#reifies"));
  let before = run(g.export_nquads(AsOf::valid_at(Timestamp(0)))).unwrap();
  assert!(!before.contains("\"a\""));
}

#[test]
fn transacting_as_another_writer_writes_its_space() {
  let g = graph("server");
  let remote = WriterId::new("vpilot-1").unwrap();
  let mut d = TxDraft::new("fleet");
  let a = d.entity("Agent");
  d.assert(a, "name", "remote");
  let r = run(g.transact_as(remote.clone(), d)).unwrap();
  assert_eq!(r.tx.writer(), &remote);
  let q = Query::find([v("sp")]).when(edge(v("_a"), "name", "remote").in_space(v("sp")));
  assert_eq!(texts(&run(g.query(q)).unwrap()), ["vpilot-1/fleet"]);
  let negation = Query::find([v("n")])
    .when(edge(v("a"), "name", v("n")))
    .when(not(edge(v("a"), "status", v("_s"))));
  assert_eq!(run(g.query(negation)).unwrap().len(), 1);
}
