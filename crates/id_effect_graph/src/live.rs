//! A live answer: what a `watch` keeps between transactions (ADR 0022 §6 step 2).
//!
//! A [`Live`] holds a planned query, its last answer and, for a monotone plan, every relation of
//! its last evaluation. Advancing it to a later point applies only the statements that became
//! visible ([`Plan::apply`]) when that is exact: the plan is monotone, the new transactions
//! retract nothing, and no interval of another statement starts or ends between the two valid
//! times. Otherwise it evaluates the query again and returns the difference. Either way the
//! change is the same; only the cost differs.

use std::collections::HashSet;
use std::sync::Arc;

use crate::error::QueryError;
use crate::eval::{Plan, State};
use crate::id::Id;
use crate::query::{Row, Rows};
use crate::scope::Scope;
use crate::store::{Point, StmtRec, Store};

/// How a [`Live`] reached its current answer (for tests and metrics).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
  /// Only the new statements were applied.
  Incremental,
  /// The query was evaluated again and diffed.
  Reevaluated,
}

/// A planned query with its answer at a point.
#[derive(Clone, Debug)]
pub(crate) struct Live {
  scope: Option<Arc<Scope>>,
  plan: Plan,
  state: Option<State>,
  rows: Rows,
  point: Point,
}

impl Live {
  /// Evaluates `plan` at `point`.
  pub(crate) fn start(
    plan: Plan,
    scope: Option<Arc<Scope>>,
    store: &Store,
    point: Point,
  ) -> Result<Self, QueryError> {
    let view = store.view_in(point, scope.as_deref());
    let (rows, state) = plan.evaluate(&view)?;
    let state = plan.is_monotone().then_some(state);
    Ok(Self {
      scope,
      plan,
      state,
      rows,
      point,
    })
  }

  /// The current answer.
  pub(crate) fn rows(&self) -> &Rows {
    &self.rows
  }

  /// The point of the current answer.
  pub(crate) fn point(&self) -> Point {
    self.point
  }

  /// Moves the answer to `point` (a later position) and returns the rows added and removed.
  pub(crate) fn advance(
    &mut self,
    store: &Store,
    point: Point,
  ) -> Result<(Vec<Row>, Vec<Row>, Step), QueryError> {
    let view = store.view_in(point, self.scope.as_deref());
    if let Some(delta) = self.delta(store, point)
      && let Some(state) = self.state.as_mut()
    {
      // The statements that became visible (in scope, valid now).
      let delta: Vec<&StmtRec> = delta.iter().filter_map(|id| view.statement(id)).collect();
      let added = self.plan.apply(state, &view, &delta)?;
      let held: HashSet<&Row> = self.rows.rows.iter().collect();
      let added: Vec<Row> = added
        .rows
        .into_iter()
        .filter(|r| !held.contains(r))
        .collect();
      self.rows.rows.extend(added.iter().cloned());
      self.rows.rows.sort();
      self.point = point;
      return Ok((added, Vec::new(), Step::Incremental));
    }
    let (rows, state) = self.plan.evaluate(&view)?;
    let (added, removed) = self.rows.diff(&rows);
    self.state = self.plan.is_monotone().then_some(state);
    self.rows = rows;
    self.point = point;
    Ok((added, removed, Step::Reevaluated))
  }

  /// The statements added between the current point and `point`, if applying only those that
  /// became visible is exact.
  fn delta(&self, store: &Store, point: Point) -> Option<Vec<Id>> {
    let before = self.point;
    if self.state.is_none()
      || point.position < before.position
      || point.valid < before.valid
      || point.recorded != before.recorded
    {
      return None;
    }
    let count = usize::try_from(point.position - before.position).ok()?;
    let txs = store.txs_after(before.position, count);
    if txs.iter().any(|(_, tx)| !tx.retracts.is_empty()) {
      return None;
    }
    let new: HashSet<&Id> = txs
      .iter()
      .flat_map(|(_, tx)| tx.asserts.iter().map(|s| &s.id))
      .collect();
    // An older statement starting or ending between the two valid times changes the answer
    // without being new: evaluate again.
    if store
      .boundaries(before.valid, point.valid)
      .into_iter()
      .any(|id| !new.contains(id))
    {
      return None;
    }
    Some(
      txs
        .iter()
        .flat_map(|(_, tx)| tx.asserts.iter().map(|s| s.id.clone()))
        .collect(),
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::draft::TxDraft;
  use crate::id::Hlc;
  use crate::model::Timestamp;
  use crate::query::{Query, Rule, edge, not, rel, v};
  use crate::schema::PredDecl;
  use crate::store::tests::commit;
  use proptest::prelude::*;

  fn schema(s: &mut Store) {
    let mut d = TxDraft::schema();
    d.declare_kind("N");
    d.declare_predicate(PredDecl::new("link").subject_kind("N").object_kind("N"));
    d.declare_predicate(PredDecl::new("mark").subject_kind("N"));
    commit(s, "w", 1, d).unwrap();
  }

  fn at(s: &Store, valid: i64) -> Point {
    Point {
      valid: Timestamp(valid),
      recorded: Hlc::MAX,
      position: s.head(),
    }
  }

  fn reach() -> Query {
    Query::find([v("a"), v("b")])
      .rule(Rule::new("r", [v("x"), v("y")]).when(edge(v("x"), "link", v("y"))))
      .rule(
        Rule::new("r", [v("x"), v("z")])
          .when(edge(v("x"), "link", v("y")))
          .when(rel("r", [v("y"), v("z")])),
      )
      .when(rel("r", [v("a"), v("b")]))
  }

  fn unmarked() -> Query {
    Query::find([v("a")])
      .when(edge(v("a"), "link", v("_b")))
      .when(not(edge(v("a"), "mark", v("_m"))))
  }

  /// One step of a feed: add a node, link two, mark one, retract a link.
  #[derive(Clone, Debug)]
  enum Op {
    Node,
    Link(usize, usize, i64),
    Mark(usize),
    Unlink(usize),
  }

  fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
      Just(Op::Node),
      (any::<usize>(), any::<usize>(), 0..40_i64).prop_map(|(a, b, t)| Op::Link(a, b, t)),
      any::<usize>().prop_map(Op::Mark),
      any::<usize>().prop_map(Op::Unlink),
    ]
  }

  /// Applies `op`; returns false when it had nothing to act on.
  fn apply(
    s: &mut Store,
    nodes: &mut Vec<crate::model::Ref>,
    links: &mut Vec<Id>,
    op: &Op,
    wall: u64,
  ) -> bool {
    let mut d = TxDraft::new("g").valid_from(Timestamp(1_000));
    match op {
      Op::Node => {
        let n = d.entity("N");
        let (_, ids) = commit(s, "w", wall, d).unwrap();
        nodes.push(crate::model::Ref::Entity(
          ids[n.counter() as usize - 1].clone(),
        ));
        true
      }
      Op::Link(a, b, t) if !nodes.is_empty() => {
        let mut d = TxDraft::new("g").valid_from(Timestamp(1_000 + t));
        let l = d.assert(&nodes[a % nodes.len()], "link", &nodes[b % nodes.len()]);
        let (_, ids) = commit(s, "w", wall, d).unwrap();
        links.push(ids[l.counter() as usize - 1].clone());
        true
      }
      Op::Mark(a) if !nodes.is_empty() => {
        d.assert(&nodes[a % nodes.len()], "mark", true);
        commit(s, "w", wall, d).unwrap();
        true
      }
      Op::Unlink(i) if !links.is_empty() => {
        d.retract(links.remove(i % links.len()));
        commit(s, "w", wall, d).unwrap();
        true
      }
      _ => false,
    }
  }

  proptest! {
    #![proptest_config(ProptestConfig { cases: 48, .. ProptestConfig::default() })]

    /// The live answer, advanced step by step (incrementally where it may), always equals the
    /// answer evaluated from scratch, and each step's change takes the old answer to the new.
    #[test]
    fn advancing_equals_evaluating_from_scratch(ops in prop::collection::vec(op(), 1..30), late in 0..50_i64) {
      for query in [reach(), unmarked()] {
        let mut s = Store::default();
        schema(&mut s);
        let plan = Plan::new(&query).unwrap();
        let mut live = Live::start(plan.clone(), None, &s, at(&s, 1_000)).unwrap();
        let (mut nodes, mut links) = (Vec::new(), Vec::new());
        let mut incremental = 0;
        for (k, op) in ops.iter().enumerate() {
          if !apply(&mut s, &mut nodes, &mut links, op, 10 + k as u64) {
            continue;
          }
          // Valid time moves forward with the feed; sometimes far enough to pass boundaries.
          let point = at(&s, 1_000 + (k as i64 * late) / 10);
          let before = live.rows().clone();
          let (added, removed, step) = live.advance(&s, point).unwrap();
          if step == Step::Incremental {
            incremental += 1;
          }
          let fresh = plan.run(&s.view(point)).unwrap();
          prop_assert_eq!(live.rows(), &fresh);
          prop_assert_eq!(before.diff(&fresh), (added, removed));
          prop_assert_eq!(live.point(), point);
        }
        // The negation query is never applied incrementally.
        if query == unmarked() {
          prop_assert_eq!(incremental, 0);
        }
      }
    }
  }

  #[test]
  fn adding_links_is_incremental_through_recursion() {
    let mut s = Store::default();
    schema(&mut s);
    let (mut nodes, mut links) = (Vec::new(), Vec::new());
    for wall in 10..13 {
      apply(&mut s, &mut nodes, &mut links, &Op::Node, wall);
    }
    let plan = Plan::new(&reach()).unwrap();
    let mut live = Live::start(plan, None, &s, at(&s, 2_000)).unwrap();
    apply(&mut s, &mut nodes, &mut links, &Op::Link(0, 1, 0), 20);
    let (added, _, step) = live.advance(&s, at(&s, 2_000)).unwrap();
    assert_eq!((added.len(), step), (1, Step::Incremental));
    apply(&mut s, &mut nodes, &mut links, &Op::Link(1, 2, 0), 21);
    // 1→2, and through recursion 0→2.
    let (added, _, step) = live.advance(&s, at(&s, 2_000)).unwrap();
    assert_eq!((added.len(), step), (2, Step::Incremental));
    // A retraction is re-evaluated: both paths through 0→1 go.
    apply(&mut s, &mut nodes, &mut links, &Op::Unlink(0), 22);
    let (added, removed, step) = live.advance(&s, at(&s, 2_000)).unwrap();
    assert_eq!(
      (added.len(), removed.len(), step),
      (0, 2, Step::Reevaluated)
    );
    // Moving the valid time back is re-evaluated too.
    let (_, _, step) = live.advance(&s, at(&s, 1_500)).unwrap();
    assert_eq!(step, Step::Reevaluated);
  }
}
