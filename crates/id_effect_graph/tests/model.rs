//! The data model through the `Graph`: statements about statements, explicit and future valid
//! intervals, variable kinds, aggregates, schema changes, streams and pagination.

use id_effect::testing::run_test;
use id_effect::{Cause, Effect, Exit, sleep, zip_par};
use id_effect_events::{MemoryEventStore, MemorySnapshotStore, SnapshotStore};
use id_effect_graph::{
  AsOf, Cursor, Datum, Graph, GraphConfig, GraphError, GraphSnapshot, Interval, PredDecl, Query,
  Rows, SchemaViolation, Timestamp, Tx, TxDraft, Value, ValueType, WriterId, count, edge, edge_as,
  kind, max, min, sum, v,
};
use std::sync::Arc;
use std::time::Duration;

fn run<A: Send + 'static>(eff: Effect<A, GraphError>) -> Result<A, GraphError> {
  match run_test(eff) {
    Exit::Success(a) => Ok(a),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(other) => panic!("the effect died or was interrupted: {other:?}"),
  }
}

fn config() -> GraphConfig {
  GraphConfig::new(WriterId::new("h1").unwrap())
}

fn schema() -> TxDraft {
  let mut s = TxDraft::schema();
  s.declare_kind("Host");
  s.declare_kind("Agent");
  s.declare_predicate(PredDecl::new("name").value(ValueType::Str));
  s.declare_predicate(
    PredDecl::new("cpus")
      .subject_kind("Host")
      .value(ValueType::Int),
  );
  s.declare_predicate(
    PredDecl::new("runs_on")
      .subject_kind("Agent")
      .object_kind("Host")
      .one(),
  );
  // A property of a `runs_on` statement: how sure the observer was.
  s.declare_predicate(
    PredDecl::new("confidence")
      .subject_edge("runs_on")
      .value(ValueType::Float),
  );
  s
}

fn graph() -> Graph {
  let g = run(Graph::memory(config())).unwrap();
  run(g.transact(schema())).unwrap();
  g
}

fn texts(rows: &Rows) -> Vec<String> {
  rows
    .rows
    .iter()
    .map(|r| {
      r.0
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ")
    })
    .collect()
}

fn ints(rows: &Rows) -> Vec<i64> {
  rows
    .rows
    .iter()
    .filter_map(|r| r.0.last().and_then(Datum::as_value).and_then(Value::as_int))
    .collect()
}

fn hosts(g: &Graph, cpus: &[i64]) {
  let mut d = TxDraft::new("fleet");
  for (i, c) in cpus.iter().enumerate() {
    let h = d.entity("Host");
    d.assert(h, "name", format!("h{i}"));
    d.assert(h, "cpus", *c);
  }
  run(g.transact(d)).unwrap();
}

#[test]
fn statements_about_statements() {
  let g = graph();
  let mut d = TxDraft::new("fleet");
  let h = d.entity("Host");
  let a = d.entity("Agent");
  d.assert(h, "name", "mimir");
  let placed = d.assert(a, "runs_on", h);
  d.assert(placed, "confidence", 0.9);
  run(g.transact(d)).unwrap();
  let q = Query::find([v("host"), v("c")])
    .when(edge_as(v("e"), v("_a"), "runs_on", v("h")))
    .when(edge(v("e"), "confidence", v("c")))
    .when(edge(v("h"), "name", v("host")));
  assert_eq!(texts(&run(g.query(q)).unwrap()), ["\"mimir\" 0.9"]);
  // The domain of `confidence` is a `runs_on` statement, not an entity.
  let mut bad = TxDraft::new("fleet");
  let h = bad.entity("Host");
  bad.assert(h, "confidence", 0.5);
  assert!(matches!(
    run(g.transact(bad)),
    Err(GraphError::Schema(SchemaViolation::Domain { .. }))
  ));
}

#[test]
fn explicit_intervals_bound_what_is_visible() {
  let g = graph();
  let mut d = TxDraft::new("fleet");
  let h = d.entity("Host");
  d.assert_during(
    h,
    "name",
    "maintenance",
    Interval::between(Timestamp(100), Timestamp(200)),
  );
  run(g.transact(d)).unwrap();
  let q = Query::find([v("n")]).when(edge(v("_h"), "name", v("n")));
  let at = |t| {
    run(g.query(q.clone().as_of(AsOf::valid_at(Timestamp(t)))))
      .unwrap()
      .len()
  };
  assert_eq!((at(99), at(100), at(199), at(200)), (0, 1, 1, 0));
}

#[test]
fn a_retraction_can_end_a_statement_in_the_future() {
  let g = graph();
  let mut d = TxDraft::new("fleet").valid_from(Timestamp(1_000));
  let h = d.entity("Host");
  let n = d.assert(h, "name", "lease");
  let r = run(g.transact(d)).unwrap();
  let mut end = TxDraft::new("fleet");
  end.retract_at(r.id(n).unwrap(), Timestamp(5_000));
  run(g.transact(end)).unwrap();
  let q = Query::find([v("n")]).when(edge(v("_h"), "name", v("n")));
  let at = |t| {
    run(g.query(q.clone().as_of(AsOf::valid_at(Timestamp(t)))))
      .unwrap()
      .len()
  };
  assert_eq!((at(4_999), at(5_000)), (1, 0));
}

#[test]
fn kinds_can_be_variables() {
  let g = graph();
  let mut d = TxDraft::new("fleet");
  let h = d.entity("Host");
  d.assert(h, "name", "mimir");
  let a = d.entity("Agent");
  d.assert(a, "name", "claude");
  run(g.transact(d)).unwrap();
  let q = Query::find([v("n"), v("k")])
    .when(kind(v("e"), v("k")))
    .when(edge(v("e"), "name", v("n")));
  let mut found = texts(&run(g.query(q)).unwrap());
  found.sort();
  // A kind is the text object of its `sys:kind` statement.
  assert_eq!(found, ["\"claude\" \"Agent\"", "\"mimir\" \"Host\""]);
}

#[test]
fn aggregates_over_the_graph() {
  let g = graph();
  hosts(&g, &[4, 8, 16]);
  let over = |head| Query::find([head]).when(edge(v("_h"), "cpus", v("c")));
  assert_eq!(ints(&run(g.query(over(sum(v("c"))))).unwrap()), [28]);
  assert_eq!(ints(&run(g.query(over(min(v("c"))))).unwrap()), [4]);
  assert_eq!(ints(&run(g.query(over(max(v("c"))))).unwrap()), [16]);
  assert_eq!(ints(&run(g.query(over(count(v("c"))))).unwrap()), [3]);
}

#[test]
fn a_later_declaration_changes_the_schema() {
  let g = graph();
  let mut d = TxDraft::new("fleet");
  let h = d.entity("Host");
  d.assert(h, "cpus", "many");
  assert!(run(g.transact(d)).is_err());
  let mut redeclare = TxDraft::schema();
  redeclare.declare_predicate(
    PredDecl::new("cpus")
      .subject_kind("Host")
      .value(ValueType::Str),
  );
  run(g.transact(redeclare)).unwrap();
  let mut d = TxDraft::new("fleet");
  let h = d.entity("Host");
  d.assert(h, "cpus", "many");
  run(g.transact(d)).unwrap();
  assert!(g.schema().predicate(&"cpus".parse().unwrap()).is_some());
}

#[test]
fn a_live_watch_sees_removals() {
  let g = graph();
  let mut d = TxDraft::new("fleet");
  let h = d.entity("Host");
  let n = d.assert(h, "name", "mimir");
  let id = run(g.transact(d)).unwrap().id(n).unwrap();
  let g1 = g.clone();
  let writer = sleep::<GraphError, _>(Duration::from_millis(5)).flat_map(move |()| {
    let mut d = TxDraft::new("fleet");
    d.retract(id);
    g1.transact(d)
  });
  let q = Query::find([v("n")]).when(edge(v("_h"), "name", v("n")));
  let (changes, _) = run(zip_par(g.watch(q, None).take(2).run_collect(), writer)).unwrap();
  assert_eq!(changes[0].added.len(), 1);
  assert_eq!(changes[1].removed.len(), 1);
  assert!(changes[1].added.is_empty());
}

#[test]
fn transactions_page_through_the_log() {
  let g = graph();
  for i in 0..5 {
    hosts(&g, &[i]);
  }
  let first = run(g.transactions(Cursor(0), 2)).unwrap();
  assert_eq!(first.iter().map(|(c, _)| c.0).collect::<Vec<_>>(), [1, 2]);
  let rest = run(g.transactions(Cursor(4), 10)).unwrap();
  assert_eq!(rest.iter().map(|(c, _)| c.0).collect::<Vec<_>>(), [5, 6]);
  assert!(run(g.transactions(Cursor(6), 10)).unwrap().is_empty());
  // Record times increase along the log.
  let all: Vec<Tx> = run(g.transactions(Cursor(0), 10))
    .unwrap()
    .into_iter()
    .map(|(_, t)| t)
    .collect();
  assert!(all.windows(2).all(|w| w[0].recorded() < w[1].recorded()));
  assert_eq!(g.clock(), all[5].recorded());
}

#[test]
fn streams_on_one_journal_are_separate_graphs() {
  let journal = MemoryEventStore::<Tx>::new();
  let a = run(Graph::open(
    config().with_stream("a"),
    journal.clone(),
    None,
  ))
  .unwrap();
  let b = run(Graph::open(config().with_stream("b"), journal, None)).unwrap();
  run(a.transact(schema())).unwrap();
  run(b.transact(schema())).unwrap();
  hosts(&a, &[1]);
  assert_eq!((a.head(), b.head()), (Cursor(2), Cursor(1)));
}

#[test]
fn snapshots_off_by_default_and_with_zero() {
  let snapshots = MemorySnapshotStore::<GraphSnapshot>::new();
  let shared: Arc<dyn SnapshotStore<GraphSnapshot>> = Arc::new(snapshots.clone());
  let g = run(Graph::open(
    config().snapshot_every(0),
    MemoryEventStore::<Tx>::new(),
    Some(shared),
  ))
  .unwrap();
  run(g.transact(schema())).unwrap();
  hosts(&g, &[1]);
  let none = run(snapshots.load("id_effect_graph").map_err(GraphError::from)).unwrap();
  assert!(none.is_none());
  // An explicit snapshot is always taken.
  run(g.snapshot()).unwrap();
  let saved = run(snapshots.load("id_effect_graph").map_err(GraphError::from))
    .unwrap()
    .unwrap();
  assert_eq!((saved.version, saved.state.txs.len()), (2, 2));
}

#[test]
fn a_draft_with_nothing_in_it_still_records_a_transaction() {
  let g = graph();
  let r = run(g.transact(TxDraft::new("fleet").source("heartbeat"))).unwrap();
  assert_eq!(r.position, 2);
  let tx = &run(g.transactions(Cursor(1), 1)).unwrap()[0].1;
  assert_eq!(tx.source, Value::from("heartbeat"));
  assert!(tx.asserts.is_empty());
}
