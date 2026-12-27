//! Properties of ADR 0022 §6 step 1: merge is commutative and idempotent, `as_of` answers do
//! not change when later transactions arrive, and retraction never loses a fact.

use id_effect::testing::run_test;
use id_effect::{Cause, Effect, Exit};
use id_effect_graph::{
  AsOf, Cursor, Graph, GraphConfig, GraphError, Hlc, Id, PredDecl, Query, Ref, Rows, Timestamp, Tx,
  TxDraft, ValueType, WriterId, edge, edge_as, v,
};
use proptest::prelude::*;

fn run<A: Send + 'static>(eff: Effect<A, GraphError>) -> A {
  match run_test(eff) {
    Exit::Success(a) => a,
    Exit::Failure(Cause::Fail(e)) => panic!("graph error: {e}"),
    Exit::Failure(other) => panic!("the effect died or was interrupted: {other:?}"),
  }
}

/// One step of a writer's feed.
#[derive(Clone, Debug)]
enum Op {
  /// A new node with a label.
  Add(u8),
  /// Set node `i`'s state (cardinality one: the open one is retracted).
  State(usize, u8),
  /// Link node `i` to node `j`.
  Link(usize, usize),
  /// Retract link `i`.
  Unlink(usize),
}

fn op() -> impl Strategy<Value = Op> {
  prop_oneof![
    any::<u8>().prop_map(Op::Add),
    (any::<usize>(), any::<u8>()).prop_map(|(i, s)| Op::State(i, s)),
    (any::<usize>(), any::<usize>()).prop_map(|(i, j)| Op::Link(i, j)),
    any::<usize>().prop_map(Op::Unlink),
  ]
}

fn schema() -> TxDraft {
  let mut s = TxDraft::schema();
  s.declare_kind("Node");
  s.declare_predicate(
    PredDecl::new("label")
      .subject_kind("Node")
      .value(ValueType::Int),
  );
  s.declare_predicate(
    PredDecl::new("state")
      .subject_kind("Node")
      .value(ValueType::Int)
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("link")
      .subject_kind("Node")
      .object_kind("Node"),
  );
  s
}

#[derive(Default)]
struct Feed {
  nodes: Vec<(Ref, Option<Id>)>,
  links: Vec<Option<Id>>,
}

/// Applies `ops` to `g` as transactions, valid from `t0` onwards (one millisecond apart).
fn feed(g: &Graph, ops: &[Op], t0: i64) {
  let mut f = Feed::default();
  for (k, op) in ops.iter().enumerate() {
    let mut d = TxDraft::new("feed").valid_from(Timestamp(t0 + k as i64));
    match op {
      Op::Add(label) => {
        let n = d.entity("Node");
        d.assert(n, "label", i64::from(*label));
        let r = run(g.transact(d));
        f.nodes.push((r.resolve(n).unwrap(), None));
      }
      Op::State(i, s) if !f.nodes.is_empty() => {
        let i = i % f.nodes.len();
        if let Some(old) = f.nodes[i].1.take() {
          d.retract(old);
        }
        let st = d.assert(&f.nodes[i].0, "state", i64::from(*s));
        f.nodes[i].1 = Some(run(g.transact(d)).id(st).unwrap());
      }
      Op::Link(i, j) if !f.nodes.is_empty() => {
        let (a, b) = (&f.nodes[i % f.nodes.len()].0, &f.nodes[j % f.nodes.len()].0);
        let l = d.assert(a, "link", b);
        f.links.push(Some(run(g.transact(d)).id(l).unwrap()));
      }
      Op::Unlink(i) if !f.links.is_empty() => {
        let i = i % f.links.len();
        if let Some(id) = f.links[i].take() {
          d.retract(id);
          run(g.transact(d));
        }
      }
      _ => {}
    }
  }
}

fn writer(name: &str, ops: &[Op], t0: i64) -> Vec<Tx> {
  let g = run(Graph::memory(GraphConfig::new(
    WriterId::new(name).unwrap(),
  )));
  run(g.transact(schema()));
  feed(&g, ops, t0);
  run(g.transactions(Cursor(0), usize::MAX))
    .into_iter()
    .map(|(_, tx)| tx)
    .collect()
}

fn answers(g: &Graph, points: &[AsOf]) -> Vec<Rows> {
  let queries = [
    Query::find([v("a"), v("l")]).when(edge(v("a"), "label", v("l"))),
    Query::find([v("a"), v("s")]).when(edge(v("a"), "state", v("s"))),
    Query::find([v("e"), v("a"), v("b")]).when(edge_as(v("e"), v("a"), "link", v("b"))),
  ];
  points
    .iter()
    .flat_map(|p| {
      queries
        .iter()
        .map(move |q| run(g.query(q.clone().as_of(*p))))
    })
    .collect()
}

fn points() -> Vec<AsOf> {
  let mut ps: Vec<AsOf> = (0..40)
    .step_by(3)
    .map(|t| AsOf::valid_at(Timestamp(1_000 + t)))
    .collect();
  ps.push(AsOf::valid_at(Timestamp(2_000 + 20)));
  ps.push(AsOf::now());
  ps
}

fn sorted_lines(s: &str) -> Vec<String> {
  let mut lines: Vec<String> = s.lines().map(str::to_owned).collect();
  lines.sort();
  lines
}

proptest! {
  #![proptest_config(ProptestConfig { cases: 24, .. ProptestConfig::default() })]

  #[test]
  fn merge_is_commutative_and_idempotent(
    a in prop::collection::vec(op(), 0..14),
    b in prop::collection::vec(op(), 0..14),
  ) {
    let ta = writer("wa", &a, 1_000);
    let tb = writer("wb", &b, 1_005);
    let x = run(Graph::memory(GraphConfig::new(WriterId::new("x").unwrap())));
    run(x.merge(ta.clone()));
    run(x.merge(tb.clone()));
    let y = run(Graph::memory(GraphConfig::new(WriterId::new("y").unwrap())));
    // Interleaved, reversed, and repeated: the same set.
    let mixed: Vec<Tx> = tb.iter().rev().chain(ta.iter()).cloned().collect();
    run(y.merge(mixed));
    let again = run(y.merge(ta.iter().chain(tb.iter()).cloned().collect()));
    prop_assert_eq!(again.added, 0);
    prop_assert_eq!(x.head(), y.head());
    prop_assert_eq!(answers(&x, &points()), answers(&y, &points()));
    let nx = run(x.export_nquads(AsOf::now()));
    let ny = run(y.export_nquads(AsOf::now()));
    prop_assert_eq!(sorted_lines(&nx), sorted_lines(&ny));
  }

  #[test]
  fn as_of_answers_do_not_change_when_later_transactions_arrive(
    before in prop::collection::vec(op(), 0..12),
    after in prop::collection::vec(op(), 1..12),
  ) {
    let g = run(Graph::memory(GraphConfig::new(WriterId::new("w").unwrap())));
    run(g.transact(schema()));
    feed(&g, &before, 1_000);
    let recorded: Hlc = g.clock();
    let pinned: Vec<AsOf> = points().into_iter().map(|p| AsOf { recorded: Some(recorded), ..p }).collect();
    let then = answers(&g, &pinned);
    // Later facts, some valid in the past the pinned points read.
    feed(&g, &after, 1_002);
    prop_assert_eq!(then, answers(&g, &pinned));
  }

  #[test]
  fn retraction_never_loses_a_fact(
    ops in prop::collection::vec(op(), 1..16),
  ) {
    let g = run(Graph::memory(GraphConfig::new(WriterId::new("w").unwrap())));
    run(g.transact(schema()));
    feed(&g, &ops, 1_000);
    // Every statement ever asserted is still visible at its own start, as known now.
    for (_, tx) in run(g.transactions(Cursor(0), usize::MAX)) {
      for s in tx.asserts.iter().filter(|s| !s.space.is_schema()) {
        let found = Query::find([v("s")])
          .when(edge_as(v("s"), s.subject.clone(), s.predicate.clone(), v("_o")))
          .as_of(AsOf::valid_at(s.valid.from));
        let rows = run(g.query(found));
        let me = id_effect_graph::Datum::Ref(Ref::Statement(s.id.clone()));
        prop_assert!(rows.rows.iter().any(|r| r.0[0] == me), "statement {} lost", s.id);
      }
    }
  }
}
