//! The Datalog engine: planning (arity, safety, stratification) and semi-naive bottom-up
//! evaluation over a [`View`]. Pure: a plan is evaluated against one view and returns rows.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::error::QueryError;
use crate::model::{F64, Object, Ref, Timestamp, Value};
use crate::query::{AggOp, Atom, CmpOp, Datum, HeadTerm, Query, Row, Rows, Rule, Term};
use crate::store::{StmtRec, View};

/// The relation the query's own body defines.
const QUERY_REL: &str = "query";

type Tuple = Vec<Datum>;
type Binding = Vec<Option<Datum>>;

#[derive(Clone, Debug)]
enum CTerm {
  Var(usize),
  Const(Datum),
}

#[derive(Clone, Debug)]
enum CAtom {
  Edge {
    stmt: Option<CTerm>,
    subject: CTerm,
    predicate: CTerm,
    object: CTerm,
    space: Option<CTerm>,
  },
  Rel {
    rel: usize,
    args: Vec<CTerm>,
  },
  Not(Box<CAtom>),
  Cmp {
    op: CmpOp,
    left: CTerm,
    right: CTerm,
  },
  ValidFrom {
    stmt: CTerm,
    from: CTerm,
  },
}

#[derive(Clone, Debug)]
enum CHead {
  Var(usize),
  Agg(AggOp, usize),
}

#[derive(Clone, Debug)]
struct CRule {
  rel: usize,
  head: Vec<CHead>,
  body: Vec<CAtom>,
  slots: usize,
  aggregates: bool,
}

/// A planned query: rules grouped in strata, in evaluation order.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
  names: Vec<String>,
  strata: Vec<Stratum>,
  query_rel: usize,
  columns: Vec<String>,
}

#[derive(Clone, Debug)]
struct Stratum {
  rels: Vec<usize>,
  rules: Vec<CRule>,
  recursive: bool,
}

impl Plan {
  /// Plans `query`: names, arities, safety and stratification are checked here.
  pub(crate) fn new(query: &Query) -> Result<Self, QueryError> {
    if query.body.is_empty() {
      return Err(QueryError::Empty);
    }
    let mut names: Vec<String> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut arity: Vec<usize> = Vec::new();
    let query_rule = Rule {
      name: QUERY_REL.to_owned(),
      head: query.find.clone(),
      body: query.body.clone(),
    };
    // The query's relation is named so that no user rule can collide with it.
    let rules: Vec<(String, &Rule)> = query
      .rules
      .iter()
      .map(|r| (format!("rule:{}", r.name), r))
      .chain(std::iter::once((format!("{QUERY_REL}:"), &query_rule)))
      .collect();
    for (key, rule) in &rules {
      let rel = *index.entry(key.clone()).or_insert_with(|| {
        names.push(rule.name.clone());
        arity.push(rule.head.len());
        names.len() - 1
      });
      if arity[rel] != rule.head.len() {
        return Err(QueryError::Arity {
          relation: rule.name.clone(),
          expected: arity[rel],
          found: rule.head.len(),
        });
      }
    }
    let lookup = |name: &str, args: usize| -> Result<usize, QueryError> {
      let rel = *index
        .get(&format!("rule:{name}"))
        .ok_or_else(|| QueryError::UnknownRelation(name.to_owned()))?;
      if arity[rel] != args {
        return Err(QueryError::Arity {
          relation: name.to_owned(),
          expected: arity[rel],
          found: args,
        });
      }
      Ok(rel)
    };
    let mut compiled = Vec::with_capacity(rules.len());
    for (key, rule) in &rules {
      compiled.push(compile_rule(index[key], rule, &lookup)?);
    }
    let query_rel = index[&format!("{QUERY_REL}:")];
    let strata = stratify(names.len(), compiled, &names)?;
    Ok(Self {
      names,
      strata,
      query_rel,
      columns: query.columns(),
    })
  }

  /// Evaluates the plan against `view`.
  pub(crate) fn run(&self, view: &View<'_>) -> Result<Rows, QueryError> {
    self.evaluate(view).map(|(rows, _)| rows)
  }

  /// Whether a transaction that only adds statements can be applied to a previous answer
  /// ([`Plan::apply`]): the program is monotone (no negation, no aggregates), so new statements
  /// can only add rows.
  pub(crate) fn is_monotone(&self) -> bool {
    self
      .strata
      .iter()
      .flat_map(|s| &s.rules)
      .all(|r| !r.aggregates && !r.body.iter().any(|a| matches!(a, CAtom::Not(_))))
  }

  /// Evaluates the plan against `view`, keeping every relation for [`Plan::apply`].
  pub(crate) fn evaluate(&self, view: &View<'_>) -> Result<(Rows, State), QueryError> {
    let mut full: Vec<HashSet<Tuple>> = vec![HashSet::new(); self.names.len()];
    for stratum in &self.strata {
      let empty: Vec<HashSet<Tuple>> = vec![HashSet::new(); self.names.len()];
      let mut delta: Vec<HashSet<Tuple>> = vec![HashSet::new(); self.names.len()];
      for rule in &stratum.rules {
        for t in eval_rule(rule, view, &full, &empty, None)? {
          if !full[rule.rel].contains(&t) {
            delta[rule.rel].insert(t);
          }
        }
      }
      merge(&mut full, &delta);
      while stratum.recursive && delta.iter().any(|d| !d.is_empty()) {
        let mut next: Vec<HashSet<Tuple>> = vec![HashSet::new(); self.names.len()];
        for rule in &stratum.rules {
          for (i, atom) in rule.body.iter().enumerate() {
            let CAtom::Rel { rel, .. } = atom else {
              continue;
            };
            if !stratum.rels.contains(rel) || delta[*rel].is_empty() {
              continue;
            }
            for t in eval_rule(rule, view, &full, &delta, Some(i))? {
              if !full[rule.rel].contains(&t) {
                next[rule.rel].insert(t);
              }
            }
          }
        }
        merge(&mut full, &next);
        delta = next;
      }
    }
    let rows = self.rows(full[self.query_rel].iter().cloned());
    Ok((rows, State { full }))
  }

  fn rows(&self, tuples: impl Iterator<Item = Tuple>) -> Rows {
    let rows: BTreeSet<Row> = tuples.map(Row).collect();
    Rows {
      columns: self.columns.clone(),
      rows: rows.into_iter().collect(),
    }
  }

  /// Applies statements that became visible (`delta`, each visible in `view`) to the answer
  /// kept in `state`, and returns the rows they add.
  ///
  /// Only for a [monotone](Plan::is_monotone) plan, and only when nothing else changed between
  /// the two views (no retraction, no interval boundary passed). Then every new fact derives
  /// from at least one new statement or one new derived tuple, so seeding semi-naive evaluation
  /// with the delta reaches the fixpoint evaluation from scratch reaches (incremental
  /// maintenance of positive Datalog, recursion included). `view` is the new view.
  pub(crate) fn apply(
    &self,
    state: &mut State,
    view: &View<'_>,
    delta: &[&StmtRec],
  ) -> Result<Rows, QueryError> {
    let n = self.names.len();
    let rules: Vec<&CRule> = self.strata.iter().flat_map(|s| &s.rules).collect();
    let none: Vec<HashSet<Tuple>> = vec![HashSet::new(); n];
    let mut fresh: Vec<HashSet<Tuple>> = vec![HashSet::new(); n];
    if !delta.is_empty() {
      for rule in &rules {
        for (i, atom) in rule.body.iter().enumerate() {
          if !matches!(atom, CAtom::Edge { .. }) {
            continue;
          }
          for t in eval_rule_with(rule, view, &state.full, &none, None, Some((i, delta)))? {
            if !state.full[rule.rel].contains(&t) {
              fresh[rule.rel].insert(t);
            }
          }
        }
      }
    }
    let mut added: HashSet<Tuple> = fresh[self.query_rel].clone();
    merge(&mut state.full, &fresh);
    let mut changed = fresh;
    while changed.iter().any(|d| !d.is_empty()) {
      let mut next: Vec<HashSet<Tuple>> = vec![HashSet::new(); n];
      for rule in &rules {
        for (i, atom) in rule.body.iter().enumerate() {
          let CAtom::Rel { rel, .. } = atom else {
            continue;
          };
          if changed[*rel].is_empty() {
            continue;
          }
          for t in eval_rule_with(rule, view, &state.full, &changed, Some(i), None)? {
            if !state.full[rule.rel].contains(&t) {
              next[rule.rel].insert(t);
            }
          }
        }
      }
      added.extend(next[self.query_rel].iter().cloned());
      merge(&mut state.full, &next);
      changed = next;
    }
    Ok(self.rows(added.into_iter()))
  }
}

/// Every relation of one evaluation of a [`Plan`], kept by a live watch for [`Plan::apply`].
#[derive(Clone, Debug)]
pub(crate) struct State {
  full: Vec<HashSet<Tuple>>,
}

fn merge(full: &mut [HashSet<Tuple>], delta: &[HashSet<Tuple>]) {
  for (f, d) in full.iter_mut().zip(delta) {
    f.extend(d.iter().cloned());
  }
}

/// Variable slots of one rule.
#[derive(Default)]
struct Slots(HashMap<String, usize>);

impl Slots {
  fn slot(&mut self, name: &str) -> usize {
    let next = self.0.len();
    *self.0.entry(name.to_owned()).or_insert(next)
  }
}

fn compile_term(t: &Term, slots: &mut Slots) -> Result<CTerm, QueryError> {
  match t {
    Term::Var(v) => Ok(CTerm::Var(slots.slot(v.name()))),
    Term::Const(d) => Ok(CTerm::Const(d.clone())),
    Term::Invalid(e) => Err(QueryError::Name(e.clone())),
  }
}

fn compile_atom(
  a: &Atom,
  slots: &mut Slots,
  lookup: &dyn Fn(&str, usize) -> Result<usize, QueryError>,
) -> Result<CAtom, QueryError> {
  Ok(match a {
    Atom::Edge {
      stmt,
      subject,
      predicate,
      object,
      space,
    } => CAtom::Edge {
      stmt: stmt.as_ref().map(|t| compile_term(t, slots)).transpose()?,
      subject: compile_term(subject, slots)?,
      predicate: compile_term(predicate, slots)?,
      object: compile_term(object, slots)?,
      space: space.as_ref().map(|t| compile_term(t, slots)).transpose()?,
    },
    Atom::Rel { name, args } => CAtom::Rel {
      rel: lookup(name, args.len())?,
      args: args
        .iter()
        .map(|t| compile_term(t, slots))
        .collect::<Result<_, _>>()?,
    },
    Atom::Not(inner) => {
      if matches!(
        **inner,
        Atom::Not(_) | Atom::Cmp { .. } | Atom::ValidFrom { .. }
      ) {
        // `not` of a filter is the opposite filter; keep the engine's negation for facts.
        return Err(QueryError::Unsafe {
          var: String::new(),
          place: "a negated filter (negate a statement or a relation)".to_owned(),
        });
      }
      CAtom::Not(Box::new(compile_atom(inner, slots, lookup)?))
    }
    Atom::Cmp { op, left, right } => CAtom::Cmp {
      op: *op,
      left: compile_term(left, slots)?,
      right: compile_term(right, slots)?,
    },
    Atom::ValidFrom { stmt, from } => CAtom::ValidFrom {
      stmt: compile_term(stmt, slots)?,
      from: compile_term(from, slots)?,
    },
  })
}

fn vars_of(a: &CAtom, out: &mut Vec<usize>) {
  let mut term = |t: &CTerm| {
    if let CTerm::Var(i) = t {
      out.push(*i);
    }
  };
  match a {
    CAtom::Edge {
      stmt,
      subject,
      predicate,
      object,
      space,
    } => {
      stmt.iter().for_each(&mut term);
      term(subject);
      term(predicate);
      term(object);
      space.iter().for_each(&mut term);
    }
    CAtom::Rel { args, .. } => args.iter().for_each(term),
    CAtom::Not(inner) => vars_of(inner, out),
    CAtom::Cmp { left, right, .. } => {
      term(left);
      term(right);
    }
    CAtom::ValidFrom { stmt, from } => {
      term(stmt);
      term(from);
    }
  }
}

fn bound_term(t: &CTerm, bound: &[bool]) -> bool {
  match t {
    CTerm::Var(i) => bound[*i],
    CTerm::Const(_) => true,
  }
}

fn compile_rule(
  rel: usize,
  rule: &Rule,
  lookup: &dyn Fn(&str, usize) -> Result<usize, QueryError>,
) -> Result<CRule, QueryError> {
  let mut slots = Slots::default();
  let mut atoms = rule
    .body
    .iter()
    .map(|a| compile_atom(a, &mut slots, lookup))
    .collect::<Result<Vec<_>, _>>()?;
  let head: Vec<CHead> = rule
    .head
    .iter()
    .map(|h| match h {
      HeadTerm::Var(v) => CHead::Var(slots.slot(v.name())),
      HeadTerm::Agg(op, v) => CHead::Agg(*op, slots.slot(v.name())),
    })
    .collect();
  let names: HashMap<usize, String> = slots.0.iter().map(|(n, i)| (*i, n.clone())).collect();
  let name = |i: usize| names.get(&i).cloned().unwrap_or_default();
  // Greedy order: filters as soon as their variables are bound, then the positive atom with the
  // most bound terms (a bound statement or subject first).
  let mut bound = vec![false; slots.0.len()];
  // Variables that occur only inside one negation are local to it (`not(edge(x, p, _any))`:
  // "x has no p"); every other variable of a negation must be bound before it.
  let mut outside = HashSet::new();
  for a in atoms.iter().filter(|a| !matches!(a, CAtom::Not(_))) {
    let mut vs = Vec::new();
    vars_of(a, &mut vs);
    outside.extend(vs);
  }
  for h in &head {
    let (CHead::Var(i) | CHead::Agg(_, i)) = h;
    outside.insert(*i);
  }
  let mut ordered = Vec::with_capacity(atoms.len());
  while !atoms.is_empty() {
    let ready = atoms.iter().position(|a| match a {
      CAtom::Not(_) => {
        let mut vs = Vec::new();
        vars_of(a, &mut vs);
        vs.iter()
          .filter(|i| outside.contains(*i))
          .all(|i| bound[*i])
      }
      CAtom::Cmp {
        op: CmpOp::Ne | CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge,
        ..
      } => {
        let mut vs = Vec::new();
        vars_of(a, &mut vs);
        vs.iter().all(|i| bound[*i])
      }
      CAtom::Cmp { left, right, .. } => bound_term(left, &bound) || bound_term(right, &bound),
      CAtom::ValidFrom { stmt, .. } => bound_term(stmt, &bound),
      _ => false,
    });
    let pick = ready.or_else(|| {
      atoms
        .iter()
        .enumerate()
        .filter(|(_, a)| matches!(a, CAtom::Edge { .. } | CAtom::Rel { .. }))
        .max_by_key(|(i, a)| (score(a, &bound), std::cmp::Reverse(*i)))
        .map(|(i, _)| i)
    });
    let Some(i) = pick else {
      let mut vs = Vec::new();
      vars_of(&atoms[0], &mut vs);
      let var = vs
        .into_iter()
        .find(|i| !bound[*i])
        .map(name)
        .unwrap_or_default();
      return Err(QueryError::Unsafe {
        var,
        place: format!("the body of `{}`", rule.name),
      });
    };
    let atom = atoms.remove(i);
    if !matches!(atom, CAtom::Not(_)) {
      let mut vs = Vec::new();
      vars_of(&atom, &mut vs);
      for v in vs {
        bound[v] = true;
      }
    }
    ordered.push(atom);
  }
  for h in &head {
    let (CHead::Var(i) | CHead::Agg(_, i)) = h;
    if !bound[*i] {
      return Err(QueryError::Unsafe {
        var: name(*i),
        place: format!("the head of `{}`", rule.name),
      });
    }
  }
  Ok(CRule {
    rel,
    aggregates: head.iter().any(|h| matches!(h, CHead::Agg(..))),
    head,
    body: ordered,
    slots: slots.0.len(),
  })
}

fn score(a: &CAtom, bound: &[bool]) -> usize {
  match a {
    CAtom::Edge {
      stmt,
      subject,
      predicate,
      object,
      space,
    } => {
      let b = |t: &CTerm| usize::from(bound_term(t, bound));
      8 * stmt.as_ref().map_or(0, b)
        + 4 * b(subject)
        + 2 * b(object)
        + b(predicate)
        + space.as_ref().map_or(0, b)
    }
    CAtom::Rel { args, .. } => args.iter().filter(|t| bound_term(t, bound)).count(),
    _ => 0,
  }
}

/// Groups rules into strata (Tarjan's strongly connected components, dependencies first) and
/// refuses negation or aggregation inside a cycle.
fn stratify(n: usize, rules: Vec<CRule>, names: &[String]) -> Result<Vec<Stratum>, QueryError> {
  // edges[h] = (body relation, negative?)
  let mut edges: Vec<Vec<(usize, bool)>> = vec![Vec::new(); n];
  for r in &rules {
    for a in &r.body {
      let (rel, negative) = match a {
        CAtom::Rel { rel, .. } => (*rel, r.aggregates),
        CAtom::Not(inner) => match &**inner {
          CAtom::Rel { rel, .. } => (*rel, true),
          _ => continue,
        },
        _ => continue,
      };
      edges[r.rel].push((rel, negative));
    }
  }
  let sccs = tarjan(n, &edges);
  let mut comp = vec![0; n];
  for (c, members) in sccs.iter().enumerate() {
    for m in members {
      comp[*m] = c;
    }
  }
  for (h, es) in edges.iter().enumerate() {
    for (b, negative) in es {
      if *negative && comp[h] == comp[*b] {
        return Err(QueryError::Unstratifiable(names[h].clone()));
      }
    }
  }
  let mut by_comp: Vec<Vec<CRule>> = vec![Vec::new(); sccs.len()];
  for r in rules {
    by_comp[comp[r.rel]].push(r);
  }
  Ok(
    sccs
      .into_iter()
      .zip(by_comp)
      .map(|(rels, rules)| {
        let recursive =
          rels.len() > 1 || rels.iter().any(|r| edges[*r].iter().any(|(b, _)| b == r));
        Stratum {
          rels,
          rules,
          recursive,
        }
      })
      .collect(),
  )
}

/// Strongly connected components, each emitted after every component it reaches.
fn tarjan(n: usize, edges: &[Vec<(usize, bool)>]) -> Vec<Vec<usize>> {
  struct T<'a> {
    edges: &'a [Vec<(usize, bool)>],
    index: Vec<Option<usize>>,
    low: Vec<usize>,
    on: Vec<bool>,
    stack: Vec<usize>,
    next: usize,
    out: Vec<Vec<usize>>,
  }
  fn visit(t: &mut T<'_>, v: usize) {
    t.index[v] = Some(t.next);
    t.low[v] = t.next;
    t.next += 1;
    t.stack.push(v);
    t.on[v] = true;
    for &(w, _) in &t.edges[v] {
      match t.index[w] {
        None => {
          visit(t, w);
          t.low[v] = t.low[v].min(t.low[w]);
        }
        Some(iw) if t.on[w] => t.low[v] = t.low[v].min(iw),
        Some(_) => {}
      }
    }
    if Some(t.low[v]) == t.index[v] {
      let mut comp = Vec::new();
      while let Some(w) = t.stack.pop() {
        t.on[w] = false;
        comp.push(w);
        if w == v {
          break;
        }
      }
      t.out.push(comp);
    }
  }
  let mut t = T {
    edges,
    index: vec![None; n],
    low: vec![0; n],
    on: vec![false; n],
    stack: Vec::new(),
    next: 0,
    out: Vec::new(),
  };
  for v in 0..n {
    if t.index[v].is_none() {
      visit(&mut t, v);
    }
  }
  t.out
}

/// Evaluation context of one rule: the view, complete relations, and (semi-naive) the delta
/// one body atom reads instead.
struct Ctx<'v, 'a> {
  view: &'v View<'a>,
  full: &'v [HashSet<Tuple>],
  delta: &'v [HashSet<Tuple>],
  delta_at: Option<usize>,
  /// Semi-naive over base facts: the edge atom at this position reads only these statements.
  edges: Option<(usize, &'v [&'a StmtRec])>,
}

fn eval_rule(
  rule: &CRule,
  view: &View<'_>,
  full: &[HashSet<Tuple>],
  delta: &[HashSet<Tuple>],
  delta_at: Option<usize>,
) -> Result<Vec<Tuple>, QueryError> {
  eval_rule_with(rule, view, full, delta, delta_at, None)
}

fn eval_rule_with<'a>(
  rule: &CRule,
  view: &View<'a>,
  full: &[HashSet<Tuple>],
  delta: &[HashSet<Tuple>],
  delta_at: Option<usize>,
  edges: Option<(usize, &[&'a StmtRec])>,
) -> Result<Vec<Tuple>, QueryError> {
  let ctx = Ctx {
    view,
    full,
    delta,
    delta_at,
    edges,
  };
  let mut binding: Binding = vec![None; rule.slots];
  if !rule.aggregates {
    let mut out = Vec::new();
    solve(&rule.body, 0, &ctx, &mut binding, &mut |b| {
      out.push(project(&rule.head, b));
    });
    return Ok(out);
  }
  let mut seen: HashSet<Binding> = HashSet::new();
  solve(&rule.body, 0, &ctx, &mut binding, &mut |b| {
    seen.insert(b.clone());
  });
  aggregate(&rule.head, seen)
}

fn project(head: &[CHead], b: &Binding) -> Tuple {
  head
    .iter()
    .map(|h| {
      let (CHead::Var(i) | CHead::Agg(_, i)) = h;
      b[*i].clone().unwrap_or(Datum::Value(Value::Bool(false)))
    })
    .collect()
}

fn aggregate(head: &[CHead], bindings: HashSet<Binding>) -> Result<Vec<Tuple>, QueryError> {
  let keys: Vec<usize> = head
    .iter()
    .filter_map(|h| match h {
      CHead::Var(i) => Some(*i),
      CHead::Agg(..) => None,
    })
    .collect();
  let mut groups: BTreeMap<Vec<Datum>, Vec<&Binding>> = BTreeMap::new();
  for b in &bindings {
    let key = keys.iter().filter_map(|i| b[*i].clone()).collect();
    groups.entry(key).or_default().push(b);
  }
  let mut out = Vec::with_capacity(groups.len());
  for (key, members) in groups {
    let mut key = key.into_iter();
    let mut tuple = Vec::with_capacity(head.len());
    for h in head {
      match h {
        CHead::Var(_) => tuple.extend(key.next()),
        CHead::Agg(op, i) => {
          let values = members.iter().filter_map(|b| b[*i].as_ref());
          tuple.push(fold(*op, values)?);
        }
      }
    }
    out.push(tuple);
  }
  Ok(out)
}

fn fold<'a>(op: AggOp, values: impl Iterator<Item = &'a Datum>) -> Result<Datum, QueryError> {
  match op {
    AggOp::Count => {
      let distinct: HashSet<&Datum> = values.collect();
      Ok(Datum::Value(Value::Int(
        i64::try_from(distinct.len()).unwrap_or(i64::MAX),
      )))
    }
    AggOp::Min => Ok(values.min().cloned().unwrap_or(Datum::Value(Value::Int(0)))),
    AggOp::Max => Ok(values.max().cloned().unwrap_or(Datum::Value(Value::Int(0)))),
    AggOp::Sum => {
      let (mut int, mut float, mut floats) = (0_i64, 0.0_f64, false);
      for d in values {
        match d {
          Datum::Value(Value::Int(n)) => int = int.saturating_add(*n),
          Datum::Value(Value::Float(x)) => {
            float += x.0;
            floats = true;
          }
          other => {
            return Err(QueryError::Aggregate {
              aggregate: "sum".to_owned(),
              found: other.to_string(),
            });
          }
        }
      }
      Ok(Datum::Value(if floats {
        #[allow(clippy::cast_precision_loss, reason = "a mixed sum is a float")]
        let total = float + int as f64;
        Value::Float(F64(total))
      } else {
        Value::Int(int)
      }))
    }
  }
}

/// Binds `t` to `d`, recording newly bound slots in `newly`; `false` when they differ.
fn unify(t: &CTerm, d: &Datum, b: &mut Binding, newly: &mut Vec<usize>) -> bool {
  match t {
    CTerm::Const(c) => c == d,
    CTerm::Var(i) => match &b[*i] {
      Some(x) => x == d,
      None => {
        b[*i] = Some(d.clone());
        newly.push(*i);
        true
      }
    },
  }
}

fn value_of<'b>(t: &'b CTerm, b: &'b Binding) -> Option<&'b Datum> {
  match t {
    CTerm::Const(c) => Some(c),
    CTerm::Var(i) => b[*i].as_ref(),
  }
}

fn undo(b: &mut Binding, newly: &[usize]) {
  for i in newly {
    b[*i] = None;
  }
}

fn compare(op: CmpOp, l: &Datum, r: &Datum) -> bool {
  use std::cmp::Ordering;
  let ord = match (l, r) {
    (Datum::Value(Value::Int(a)), Datum::Value(Value::Float(b))) => F64(*a as f64).partial_cmp(b),
    (Datum::Value(Value::Float(a)), Datum::Value(Value::Int(b))) => a.partial_cmp(&F64(*b as f64)),
    (Datum::Value(a), Datum::Value(b)) if a.value_type() == b.value_type() => Some(a.cmp(b)),
    _ => None,
  };
  match op {
    CmpOp::Eq => l == r,
    CmpOp::Ne => l != r,
    CmpOp::Lt => ord == Some(Ordering::Less),
    CmpOp::Le => matches!(ord, Some(Ordering::Less | Ordering::Equal)),
    CmpOp::Gt => ord == Some(Ordering::Greater),
    CmpOp::Ge => matches!(ord, Some(Ordering::Greater | Ordering::Equal)),
  }
}

/// Candidate statements for an edge atom, using the most selective bound position.
fn candidates<'a>(
  view: &View<'a>,
  stmt: Option<&CTerm>,
  subject: &CTerm,
  predicate: &CTerm,
  object: &CTerm,
  b: &Binding,
) -> Vec<&'a StmtRec> {
  if let Some(d) = stmt.and_then(|t| value_of(t, b)) {
    return match d {
      Datum::Ref(Ref::Statement(id)) => view.statement(id).into_iter().collect(),
      _ => Vec::new(),
    };
  }
  if let Some(d) = value_of(subject, b) {
    return match d {
      Datum::Ref(r) => view.by_subject(r).collect(),
      _ => Vec::new(),
    };
  }
  let pred = value_of(predicate, b);
  if let Some(d) = value_of(object, b) {
    return match (d.as_object(), pred) {
      (Some(Object::Value(Value::Str(k))), Some(Datum::Pred(p)))
        if p.as_str() == crate::schema::SYS_KIND =>
      {
        view.by_kind(&k).collect()
      }
      (Some(o), _) => view.by_object(&o).collect(),
      (None, _) => Vec::new(),
    };
  }
  match pred {
    Some(Datum::Pred(p)) => view.by_pred(p).collect(),
    Some(_) => Vec::new(),
    // Nothing bound: the valid-time index skips statements that start after the view.
    None => view.by_valid_start(Timestamp::MIN, view.valid()).collect(),
  }
}

fn solve(
  atoms: &[CAtom],
  i: usize,
  ctx: &Ctx<'_, '_>,
  b: &mut Binding,
  emit: &mut dyn FnMut(&Binding),
) {
  let Some(atom) = atoms.get(i) else {
    emit(b);
    return;
  };
  match atom {
    CAtom::Edge {
      stmt,
      subject,
      predicate,
      object,
      space,
    } => {
      let recs = match ctx.edges {
        Some((at, delta)) if at == i => delta.to_vec(),
        _ => candidates(ctx.view, stmt.as_ref(), subject, predicate, object, b),
      };
      for rec in recs {
        let mut newly = Vec::new();
        let s = &rec.stmt;
        let ok = stmt
          .as_ref()
          .is_none_or(|t| unify(t, &Datum::Ref(Ref::Statement(s.id.clone())), b, &mut newly))
          && unify(subject, &Datum::Ref(s.subject.clone()), b, &mut newly)
          && unify(predicate, &Datum::Pred(s.predicate.clone()), b, &mut newly)
          && unify(object, &Datum::from(s.object.clone()), b, &mut newly)
          && space
            .as_ref()
            .is_none_or(|t| unify(t, &Datum::Space(s.space.clone()), b, &mut newly));
        if ok {
          solve(atoms, i + 1, ctx, b, emit);
        }
        undo(b, &newly);
      }
    }
    CAtom::Rel { rel, args } => {
      let source = if ctx.delta_at == Some(i) {
        &ctx.delta[*rel]
      } else {
        &ctx.full[*rel]
      };
      for tuple in source {
        let mut newly = Vec::new();
        if args
          .iter()
          .zip(tuple)
          .all(|(t, d)| unify(t, d, b, &mut newly))
        {
          solve(atoms, i + 1, ctx, b, emit);
        }
        undo(b, &newly);
      }
    }
    CAtom::Not(inner) => {
      let mut found = false;
      let probe = std::slice::from_ref(&**inner);
      let inner_ctx = Ctx {
        view: ctx.view,
        full: ctx.full,
        delta: ctx.delta,
        delta_at: None,
        edges: None,
      };
      solve(probe, 0, &inner_ctx, b, &mut |_| found = true);
      if !found {
        solve(atoms, i + 1, ctx, b, emit);
      }
    }
    CAtom::Cmp { op, left, right } => {
      match (value_of(left, b).cloned(), value_of(right, b).cloned()) {
        (Some(l), Some(r)) => {
          if compare(*op, &l, &r) {
            solve(atoms, i + 1, ctx, b, emit);
          }
        }
        (Some(known), None) | (None, Some(known)) if *op == CmpOp::Eq => {
          let mut newly = Vec::new();
          let unbound = if value_of(left, b).is_none() {
            left
          } else {
            right
          };
          if unify(unbound, &known, b, &mut newly) {
            solve(atoms, i + 1, ctx, b, emit);
          }
          undo(b, &newly);
        }
        _ => {}
      }
    }
    CAtom::ValidFrom { stmt, from } => {
      let Some(Datum::Ref(Ref::Statement(id))) = value_of(stmt, b).cloned() else {
        return;
      };
      let Some(interval) = ctx
        .view
        .statement(&id)
        .and_then(|rec| ctx.view.interval(rec))
      else {
        return;
      };
      let mut newly = Vec::new();
      if unify(
        from,
        &Datum::Value(Value::Time(interval.from)),
        b,
        &mut newly,
      ) {
        solve(atoms, i + 1, ctx, b, emit);
      }
      undo(b, &newly);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::draft::TxDraft;
  use crate::id::Hlc;
  use crate::model::{Interval, Pred};
  use crate::query::{
    count, edge, edge_as, eq, ge, gt, kind, le, lt, max, min, ne, not, rel, sum, v, valid_from,
  };
  use crate::schema::PredDecl;
  use crate::store::tests::{commit, now};
  use crate::store::{Point, Store};
  use crate::{AsOf, Query, Rule};

  fn graph_store() -> Store {
    let mut s = Store::default();
    let mut schema = TxDraft::schema();
    schema.declare_kind("Node");
    schema.declare_predicate(
      PredDecl::new("edge")
        .subject_kind("Node")
        .object_kind("Node"),
    );
    schema.declare_predicate(
      PredDecl::new("name")
        .subject_kind("Node")
        .value(crate::ValueType::Str),
    );
    schema.declare_predicate(PredDecl::new("cost").subject_edge("edge"));
    commit(&mut s, "h", 1, schema).unwrap();
    // a -> b -> c -> a (cycle), c -> d; named; costs on two edges.
    let mut d = TxDraft::new("g");
    let ids: Vec<_> = ["a", "b", "c", "d"]
      .iter()
      .map(|n| {
        let e = d.entity("Node");
        d.assert(e, "name", *n);
        e
      })
      .collect();
    let ab = d.assert(ids[0], "edge", ids[1]);
    d.assert(ab, "cost", 2_i64);
    let bc = d.assert(ids[1], "edge", ids[2]);
    d.assert(bc, "cost", 3_i64);
    d.assert(ids[2], "edge", ids[0]);
    d.assert(ids[2], "edge", ids[3]);
    commit(&mut s, "h", 10, d).unwrap();
    s
  }

  fn run(s: &Store, q: Query) -> Result<Vec<Vec<String>>, QueryError> {
    run_at(s, q, now())
  }

  fn run_at(s: &Store, q: Query, p: Point) -> Result<Vec<Vec<String>>, QueryError> {
    let rows = Plan::new(&q)?.run(&s.view(p))?;
    Ok(
      rows
        .rows
        .iter()
        .map(|r| r.0.iter().map(ToString::to_string).collect())
        .collect(),
    )
  }

  fn named(var: &str, n: &str) -> Atom {
    edge(v(var), "name", v(n))
  }

  fn reach() -> Query {
    Query::find([v("x"), v("y")])
      .rule(Rule::new("reach", [v("a"), v("b")]).when(edge(v("a"), "edge", v("b"))))
      .rule(
        Rule::new("reach", [v("a"), v("c")])
          .when(rel("reach", [v("a"), v("b")]))
          .when(edge(v("b"), "edge", v("c"))),
      )
      .when(rel("reach", [v("p"), v("q")]))
      .when(named("p", "x"))
      .when(named("q", "y"))
  }

  #[test]
  fn recursion_reaches_the_transitive_closure() {
    let s = graph_store();
    let rows = run(&s, reach()).unwrap();
    // a, b, c reach a, b, c, d; d reaches nothing.
    assert_eq!(rows.len(), 12);
    assert!(rows.contains(&vec!["\"a\"".into(), "\"d\"".into()]));
    assert!(!rows.iter().any(|r| r[0] == "\"d\""));
  }

  #[test]
  fn stratified_negation_finds_sinks() {
    let s = graph_store();
    let q = Query::find([v("n")])
      .rule(Rule::new("has_out", [v("a")]).when(edge(v("a"), "edge", v("_b"))))
      .when(kind(v("x"), "Node"))
      .when(not(rel("has_out", [v("x")])))
      .when(named("x", "n"));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["\"d\"".to_owned()]]);
    let q = Query::find([v("n")])
      .when(named("x", "n"))
      .when(not(edge(v("_y"), "edge", v("x"))));
    assert!(
      run(&s, q).unwrap().is_empty(),
      "every node has an incoming edge"
    );
  }

  #[test]
  fn aggregates_group_by_the_other_head_variables() {
    let s = graph_store();
    let q = Query::find([HeadTerm::from(v("n")), count(v("y"))])
      .when(edge(v("x"), "edge", v("y")))
      .when(named("x", "n"));
    assert_eq!(
      run(&s, q).unwrap(),
      vec![
        vec!["\"a\"".to_owned(), "1".into()],
        vec!["\"b\"".into(), "1".into()],
        vec!["\"c\"".into(), "2".into()]
      ]
    );
    let q = Query::find([sum(v("c")), min(v("c")), max(v("c"))])
      .when(edge_as(v("e"), v("_x"), "edge", v("_y")))
      .when(edge(v("e"), "cost", v("c")));
    assert_eq!(
      run(&s, q).unwrap(),
      vec![vec!["5".to_owned(), "2".into(), "3".into()]]
    );
    let q = Query::find([sum(v("n"))]).when(named("_x", "n"));
    assert!(matches!(run(&s, q), Err(QueryError::Aggregate { .. })));
    // Aggregates in rules feed later strata.
    let q = Query::find([v("k")])
      .rule(
        Rule::new("outs", [HeadTerm::from(v("x")), count(v("y"))]).when(edge(
          v("x"),
          "edge",
          v("y"),
        )),
      )
      .when(rel("outs", [v("_x"), v("k")]))
      .when(gt(v("k"), 1_i64));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["2".to_owned()]]);
  }

  #[test]
  fn float_sums_and_mixed_comparisons() {
    let mut s = Store::default();
    let mut schema = TxDraft::schema();
    schema.declare_kind("N");
    schema.declare_predicate(PredDecl::new("w"));
    commit(&mut s, "h", 1, schema).unwrap();
    let mut d = TxDraft::new("g");
    let a = d.entity("N");
    d.assert(a, "w", 1.5);
    d.assert(a, "w", 2_i64);
    commit(&mut s, "h", 2, d).unwrap();
    let q = Query::find([sum(v("x"))]).when(edge_as(v("_s"), v("_a"), "w", v("x")));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["3.5".to_owned()]]);
    let q = Query::find([v("x")])
      .when(edge(v("_a"), "w", v("x")))
      .when(lt(v("x"), 1.75));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["1.5".to_owned()]]);
    let q = Query::find([v("x")])
      .when(edge(v("_a"), "w", v("x")))
      .when(ge(v("x"), 1.75));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["2".to_owned()]]);
    let q = Query::find([v("x")])
      .when(edge(v("_a"), "w", v("x")))
      .when(le(1.5, v("x")))
      .when(ne(v("x"), 2_i64));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["1.5".to_owned()]]);
    let q = Query::find([v("x")])
      .when(edge(v("_a"), "w", v("x")))
      .when(lt(v("x"), "text"));
    assert!(
      run(&s, q).unwrap().is_empty(),
      "numbers and text do not compare"
    );
  }

  #[test]
  fn equality_binds_and_filters() {
    let s = graph_store();
    let q = Query::find([v("x")])
      .when(named("x", "n"))
      .when(eq(v("n"), "b"));
    assert_eq!(run(&s, q).unwrap().len(), 1);
    let q = Query::find([v("n"), v("m")])
      .when(named("_x", "n"))
      .when(eq(v("m"), v("n")))
      .when(eq(v("n"), "c"));
    assert_eq!(
      run(&s, q).unwrap(),
      vec![vec!["\"c\"".to_owned(), "\"c\"".into()]]
    );
    let q = Query::find([v("n")])
      .when(eq("c", v("n")))
      .when(named("_x", "n"));
    assert_eq!(run(&s, q).unwrap().len(), 1);
  }

  #[test]
  fn predicates_spaces_and_statements_can_be_variables() {
    let s = graph_store();
    let q = Query::find([v("p")])
      .when(named("x", "n"))
      .when(eq(v("n"), "a"))
      .when(edge(v("x"), v("p"), v("_o")));
    let preds: Vec<String> = run(&s, q)
      .unwrap()
      .into_iter()
      .map(|r| r[0].clone())
      .collect();
    assert_eq!(preds, ["edge", "name", "sys:kind"]);
    let q = Query::find([v("sp")]).when(edge(v("_x"), "name", "a").in_space(v("sp")));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["h/g".to_owned()]]);
    let q = Query::find([v("c")])
      .when(edge_as(v("e"), v("x"), "edge", v("_y")))
      .when(named("x", "n"))
      .when(eq(v("n"), "a"))
      .when(edge(v("e"), "cost", v("c")));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["2".to_owned()]]);
    let q = Query::find([v("t")])
      .when(edge_as(v("e"), v("_x"), "cost", 3_i64))
      .when(valid_from(v("e"), v("t")));
    assert_eq!(run(&s, q).unwrap(), vec![vec!["@10".to_owned()]]);
    // Constants of the wrong shape match nothing.
    let q = Query::find([v("o")])
      .when(edge(v("e"), "edge", v("o")))
      .when(eq(v("e"), 1_i64))
      .when(edge_as(v("e"), v("_s"), "x", v("_q")));
    assert!(run(&s, q).unwrap().is_empty());
    let q = Query::find([v("o")]).when(edge(1_i64, "edge", v("o")));
    assert!(run(&s, q).unwrap().is_empty());
    let q = Query::find([v("o")])
      .when(edge(v("_s"), v("p"), v("o")))
      .when(eq(v("p"), 1_i64))
      .when(edge(v("_t"), v("p"), v("_u")));
    assert!(run(&s, q).unwrap().is_empty());
    let q = Query::find([v("s")])
      .when(eq(v("o"), crate::Datum::Pred(Pred::new("p").unwrap())))
      .when(edge(v("s"), "edge", v("o")));
    assert!(run(&s, q).unwrap().is_empty());
    let q = Query::find([v("t")])
      .when(eq(v("e"), 1_i64))
      .when(valid_from(v("e"), v("t")));
    assert!(run(&s, q).unwrap().is_empty());
  }

  #[test]
  fn as_of_hides_later_and_ended_statements() {
    let mut s = graph_store();
    let names = |s: &Store, p| {
      run_at(s, Query::find([v("n")]).when(named("_x", "n")), p)
        .unwrap()
        .len()
    };
    let mut d = TxDraft::new("g");
    let e = d.entity("Node");
    d.assert_during(
      e,
      "name",
      "e",
      Interval::between(Timestamp(20), Timestamp(30)),
    );
    commit(&mut s, "h", 15, d).unwrap();
    let p = |valid, recorded| Point {
      valid: Timestamp(valid),
      recorded,
      position: u64::MAX,
    };
    assert_eq!(names(&s, p(25, Hlc::MAX)), 5);
    assert_eq!(names(&s, p(35, Hlc::MAX)), 4);
    assert_eq!(names(&s, p(25, Hlc::new(14, 0))), 4);
    assert_eq!(names(&s, p(5, Hlc::MAX)), 0);
    let q = Query::find([v("t")])
      .when(edge_as(v("e"), v("_x"), "name", "e"))
      .when(valid_from(v("e"), v("t")));
    assert_eq!(
      run_at(&s, q.clone(), p(25, Hlc::MAX)).unwrap(),
      vec![vec!["@20".to_owned()]]
    );
    assert!(run_at(&s, q, p(35, Hlc::MAX)).unwrap().is_empty());
    let _ = AsOf::now();
  }

  #[test]
  fn plans_refuse_what_they_cannot_run() {
    let q = |body: Vec<Atom>| body.into_iter().fold(Query::find([v("x")]), Query::when);
    assert_eq!(
      Plan::new(&Query::find([v("x")])).unwrap_err(),
      QueryError::Empty
    );
    assert!(matches!(
      Plan::new(&q(vec![rel("nope", [v("x")])])),
      Err(QueryError::UnknownRelation(_))
    ));
    let arity = Query::find([v("x")])
      .rule(Rule::new("r", [v("a")]).when(edge(v("a"), "p", v("b"))))
      .rule(Rule::new("r", [v("a"), v("b")]).when(edge(v("a"), "p", v("b"))))
      .when(rel("r", [v("x")]));
    assert!(matches!(Plan::new(&arity), Err(QueryError::Arity { .. })));
    let use_arity = Query::find([v("x")])
      .rule(Rule::new("r", [v("a")]).when(edge(v("a"), "p", v("b"))))
      .when(rel("r", [v("x"), v("y")]));
    assert!(matches!(
      Plan::new(&use_arity),
      Err(QueryError::Arity { .. })
    ));
    assert!(matches!(
      Plan::new(&q(vec![not(edge(v("x"), "p", v("y")))])),
      Err(QueryError::Unsafe { .. })
    ));
    assert!(matches!(
      Plan::new(&q(vec![lt(v("x"), v("y"))])),
      Err(QueryError::Unsafe { .. })
    ));
    assert!(
      matches!(Plan::new(&q(vec![edge(v("a"), "p", v("b"))])), Err(QueryError::Unsafe { place, .. }) if place.contains("head"))
    );
    assert!(matches!(
      Plan::new(&q(vec![edge(v("x"), "bad name", v("b"))])),
      Err(QueryError::Name(_))
    ));
    assert!(matches!(
      Plan::new(&q(vec![edge(v("x"), "p", v("b")), not(lt(v("x"), 1_i64))])),
      Err(QueryError::Unsafe { .. })
    ));
    assert!(matches!(
      Plan::new(&q(vec![valid_from(v("s"), v("x"))])),
      Err(QueryError::Unsafe { .. })
    ));
    let cycle = Query::find([v("x")])
      .rule(
        Rule::new("p", [v("a")])
          .when(edge(v("a"), "e", v("_b")))
          .when(not(rel("q", [v("a")]))),
      )
      .rule(
        Rule::new("q", [v("a")])
          .when(edge(v("a"), "e", v("_b")))
          .when(rel("p", [v("a")])),
      )
      .when(rel("p", [v("x")]));
    assert!(matches!(
      Plan::new(&cycle),
      Err(QueryError::Unstratifiable(_))
    ));
    let agg_cycle = Query::find([v("x")])
      .rule(
        Rule::new("c", [HeadTerm::from(v("a")), count(v("b"))]).when(rel("c", [v("a"), v("b")])),
      )
      .when(rel("c", [v("x"), v("_n")]));
    assert!(matches!(
      Plan::new(&agg_cycle),
      Err(QueryError::Unstratifiable(_))
    ));
  }

  #[test]
  fn plans_put_bound_atoms_first() {
    let q = Query::find([v("n")])
      .when(named("x", "n"))
      .when(edge(v("x"), "edge", v("_y")));
    let plan = Plan::new(&q).unwrap();
    let rule = &plan.strata.last().unwrap().rules[0];
    assert_eq!(rule.body.len(), 2);
    if let CAtom::Edge { predicate, .. } = &rule.body[1] {
      assert!(matches!(predicate, CTerm::Const(Datum::Pred(_))));
    }
    // A rule named like the query's own relation does not collide with it.
    let q = Query::find([v("x")])
      .rule(Rule::new("query", [v("a")]).when(edge(v("a"), "e", v("_b"))))
      .when(rel("query", [v("x")]));
    assert!(Plan::new(&q).is_ok());
  }
}
