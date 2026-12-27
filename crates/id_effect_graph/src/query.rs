//! Queries are Datalog with time (ADR 0022 §3): patterns over statements (binding the
//! statement itself when asked), rules with recursion, stratified negation, aggregates and
//! `as_of(valid, recorded)`.
//!
//! The surface is a typed builder; [`Graph::query`](crate::Graph::query) plans and runs it.
//!
//! ```
//! use id_effect_graph::{Query, Rule, edge, kind, not, rel, v};
//!
//! // Agents that wait on a request nobody answered, and everything an agent reaches.
//! let waiting = Query::find([v("agent"), v("req")])
//!   .when(kind(v("agent"), "Agent"))
//!   .when(edge(v("agent"), "waits_for", v("req")))
//!   .when(not(edge(v("req"), "answered_by", v("_who"))));
//!
//! let reach = Query::find([v("a"), v("b")])
//!   .rule(Rule::new("reaches", [v("x"), v("y")]).when(edge(v("x"), "depends_on", v("y"))))
//!   .rule(
//!     Rule::new("reaches", [v("x"), v("z")])
//!       .when(edge(v("x"), "depends_on", v("y")))
//!       .when(rel("reaches", [v("y"), v("z")])),
//!   )
//!   .when(rel("reaches", [v("a"), v("b")]));
//! # let _ = (waiting, reach);
//! ```

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::NameError;
use crate::id::Hlc;
use crate::model::{Kind, Object, Pred, Ref, SpaceId, Timestamp, Value};

/// A query variable. Variables whose name starts with `_` are still variables (bind anything);
/// the convention marks them as unused.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Var(Arc<str>);

impl Serialize for Var {
  fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&self.0)
  }
}

impl<'de> Deserialize<'de> for Var {
  fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
    String::deserialize(d).map(|s| Self(s.into()))
  }
}

impl Var {
  /// The variable's name.
  pub fn name(&self) -> &str {
    &self.0
  }
}

impl fmt::Display for Var {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "?{}", self.0)
  }
}

/// The variable `name`.
pub fn v(name: impl AsRef<str>) -> Var {
  Var(Arc::from(name.as_ref()))
}

/// A value a query binds or matches: a reference, a literal, a predicate or a space.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Datum {
  /// An entity or statement.
  Ref(Ref),
  /// A literal.
  Value(Value),
  /// A predicate (a variable in predicate position).
  Pred(Pred),
  /// A space (a variable in space position).
  Space(SpaceId),
}

impl Datum {
  /// The reference, if this is one.
  pub fn as_ref(&self) -> Option<&Ref> {
    match self {
      Self::Ref(r) => Some(r),
      _ => None,
    }
  }

  /// The literal, if this is one.
  pub fn as_value(&self) -> Option<&Value> {
    match self {
      Self::Value(v) => Some(v),
      _ => None,
    }
  }

  /// The object form (a reference or a literal).
  pub(crate) fn as_object(&self) -> Option<Object> {
    match self {
      Self::Ref(r) => Some(Object::Ref(r.clone())),
      Self::Value(v) => Some(Object::Value(v.clone())),
      _ => None,
    }
  }
}

impl From<Object> for Datum {
  fn from(o: Object) -> Self {
    match o {
      Object::Ref(r) => Self::Ref(r),
      Object::Value(v) => Self::Value(v),
    }
  }
}

impl fmt::Display for Datum {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Ref(r) => write!(f, "{}", r.id()),
      Self::Value(v) => write!(f, "{v}"),
      Self::Pred(p) => write!(f, "{p}"),
      Self::Space(s) => write!(f, "{s}"),
    }
  }
}

/// A term of an atom: a variable or a constant.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Term {
  /// A variable.
  Var(Var),
  /// A constant.
  Const(Datum),
  /// A name that failed validation (reported when the query is planned).
  Invalid(NameError),
}

impl From<Var> for Term {
  fn from(v: Var) -> Self {
    Self::Var(v)
  }
}

impl From<&Var> for Term {
  fn from(v: &Var) -> Self {
    Self::Var(v.clone())
  }
}

impl From<Datum> for Term {
  fn from(d: Datum) -> Self {
    Self::Const(d)
  }
}

impl From<Ref> for Term {
  fn from(r: Ref) -> Self {
    Self::Const(Datum::Ref(r))
  }
}

impl From<&Ref> for Term {
  fn from(r: &Ref) -> Self {
    Self::Const(Datum::Ref(r.clone()))
  }
}

impl From<Value> for Term {
  fn from(v: Value) -> Self {
    Self::Const(Datum::Value(v))
  }
}

impl From<SpaceId> for Term {
  fn from(s: SpaceId) -> Self {
    Self::Const(Datum::Space(s))
  }
}

macro_rules! value_terms {
  ($($t:ty),*) => {$(
    impl From<$t> for Term {
      fn from(x: $t) -> Self {
        Self::Const(Datum::Value(Value::from(x)))
      }
    }
  )*};
}

value_terms!(&str, String, i64, i32, bool, f64, Timestamp);

/// A predicate position: a predicate name or a variable.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PredTerm(pub(crate) Term);

impl From<&str> for PredTerm {
  fn from(name: &str) -> Self {
    Self(match Pred::new(name) {
      Ok(p) => Term::Const(Datum::Pred(p)),
      Err(e) => Term::Invalid(e),
    })
  }
}

impl From<Pred> for PredTerm {
  fn from(p: Pred) -> Self {
    Self(Term::Const(Datum::Pred(p)))
  }
}

impl From<&Pred> for PredTerm {
  fn from(p: &Pred) -> Self {
    Self(Term::Const(Datum::Pred(p.clone())))
  }
}

impl From<Var> for PredTerm {
  fn from(v: Var) -> Self {
    Self(Term::Var(v))
  }
}

/// A kind position: a kind name or a variable.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KindTerm(pub(crate) Term);

impl From<&str> for KindTerm {
  fn from(name: &str) -> Self {
    Self(match Kind::new(name) {
      Ok(k) => Term::Const(Datum::Value(Value::Str(k.as_str().to_owned()))),
      Err(e) => Term::Invalid(e),
    })
  }
}

impl From<Kind> for KindTerm {
  fn from(k: Kind) -> Self {
    Self(Term::Const(Datum::Value(Value::Str(k.as_str().to_owned()))))
  }
}

impl From<Var> for KindTerm {
  fn from(v: Var) -> Self {
    Self(Term::Var(v))
  }
}

/// A comparison operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CmpOp {
  /// Equal (binds one side when the other is bound).
  Eq,
  /// Not equal.
  Ne,
  /// Less than (numbers, text, times).
  Lt,
  /// Less or equal.
  Le,
  /// Greater than.
  Gt,
  /// Greater or equal.
  Ge,
}

/// One condition of a rule body.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Atom {
  /// A statement `subject predicate object`, optionally binding the statement and its space.
  Edge {
    /// The statement itself.
    stmt: Option<Term>,
    /// The subject.
    subject: Term,
    /// The predicate.
    predicate: Term,
    /// The object.
    object: Term,
    /// The space.
    space: Option<Term>,
  },
  /// A tuple of a relation defined by rules.
  Rel {
    /// The relation.
    name: String,
    /// Its arguments.
    args: Vec<Term>,
  },
  /// No match for the inner atom (all its variables bound elsewhere).
  Not(Box<Atom>),
  /// A comparison.
  Cmp {
    /// The operator.
    op: CmpOp,
    /// Left side.
    left: Term,
    /// Right side.
    right: Term,
  },
  /// The valid-time start of a statement, as the view sees it.
  ValidFrom {
    /// The statement (bound elsewhere).
    stmt: Term,
    /// Its start, a [`Value::Time`].
    from: Term,
  },
}

impl Atom {
  /// Restricts an [`Atom::Edge`] to `space` (a space id or a variable). Other atoms are
  /// returned unchanged.
  #[must_use]
  pub fn in_space(self, space: impl Into<Term>) -> Self {
    match self {
      Self::Edge {
        stmt,
        subject,
        predicate,
        object,
        ..
      } => Self::Edge {
        stmt,
        subject,
        predicate,
        object,
        space: Some(space.into()),
      },
      other => other,
    }
  }
}

/// The statement pattern `subject predicate object`.
pub fn edge(
  subject: impl Into<Term>,
  predicate: impl Into<PredTerm>,
  object: impl Into<Term>,
) -> Atom {
  Atom::Edge {
    stmt: None,
    subject: subject.into(),
    predicate: predicate.into().0,
    object: object.into(),
    space: None,
  }
}

/// [`edge`], binding the statement itself to `stmt` (to read or match properties of the edge).
pub fn edge_as(
  stmt: impl Into<Term>,
  subject: impl Into<Term>,
  predicate: impl Into<PredTerm>,
  object: impl Into<Term>,
) -> Atom {
  Atom::Edge {
    stmt: Some(stmt.into()),
    subject: subject.into(),
    predicate: predicate.into().0,
    object: object.into(),
    space: None,
  }
}

/// `entity` is of `kind` (its `sys:kind` statement).
pub fn kind(entity: impl Into<Term>, kind: impl Into<KindTerm>) -> Atom {
  Atom::Edge {
    stmt: None,
    subject: entity.into(),
    predicate: Term::Const(Datum::Pred(Pred::builtin(crate::schema::SYS_KIND))),
    object: kind.into().0,
    space: None,
  }
}

/// A tuple of relation `name`.
pub fn rel<T: Into<Term>>(name: impl Into<String>, args: impl IntoIterator<Item = T>) -> Atom {
  Atom::Rel {
    name: name.into(),
    args: args.into_iter().map(Into::into).collect(),
  }
}

/// Negation (stratified): no match for `atom`.
pub fn not(atom: Atom) -> Atom {
  Atom::Not(Box::new(atom))
}

/// The valid-time start of `stmt`, bound to `from`.
pub fn valid_from(stmt: impl Into<Term>, from: impl Into<Term>) -> Atom {
  Atom::ValidFrom {
    stmt: stmt.into(),
    from: from.into(),
  }
}

macro_rules! cmp_fns {
  ($($(#[$doc:meta])* $name:ident => $op:ident),*) => {$(
    $(#[$doc])*
    pub fn $name(left: impl Into<Term>, right: impl Into<Term>) -> Atom {
      Atom::Cmp { op: CmpOp::$op, left: left.into(), right: right.into() }
    }
  )*};
}

cmp_fns!(
  /// `left == right` (binds an unbound side).
  eq => Eq,
  /// `left != right`.
  ne => Ne,
  /// `left < right`.
  lt => Lt,
  /// `left <= right`.
  le => Le,
  /// `left > right`.
  gt => Gt,
  /// `left >= right`.
  ge => Ge
);

/// An aggregate function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggOp {
  /// The number of distinct values.
  Count,
  /// The sum (integers, or floats).
  Sum,
  /// The least value.
  Min,
  /// The greatest value.
  Max,
}

/// A head position: a variable (a group key when the head aggregates) or an aggregate.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadTerm {
  /// A variable.
  Var(Var),
  /// An aggregate of a variable.
  Agg(AggOp, Var),
}

impl From<Var> for HeadTerm {
  fn from(v: Var) -> Self {
    Self::Var(v)
  }
}

impl From<&Var> for HeadTerm {
  fn from(v: &Var) -> Self {
    Self::Var(v.clone())
  }
}

impl HeadTerm {
  /// The column name of this head position (`count(x)` for an aggregate).
  pub fn column(&self) -> String {
    match self {
      Self::Var(v) => v.name().to_owned(),
      Self::Agg(op, v) => format!("{}({})", format!("{op:?}").to_lowercase(), v.name()),
    }
  }
}

/// `count(var)`: the number of distinct values of `var` per group.
pub fn count(var: Var) -> HeadTerm {
  HeadTerm::Agg(AggOp::Count, var)
}

/// `sum(var)`, once per distinct binding of the body (bind the statement with [`edge_as`] to
/// add every statement).
pub fn sum(var: Var) -> HeadTerm {
  HeadTerm::Agg(AggOp::Sum, var)
}

/// `min(var)`.
pub fn min(var: Var) -> HeadTerm {
  HeadTerm::Agg(AggOp::Min, var)
}

/// `max(var)`.
pub fn max(var: Var) -> HeadTerm {
  HeadTerm::Agg(AggOp::Max, var)
}

/// A rule: `name(head) :- body`. Several rules with one name define one relation (union).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
  pub(crate) name: String,
  pub(crate) head: Vec<HeadTerm>,
  pub(crate) body: Vec<Atom>,
}

impl Rule {
  /// The rule `name(head) :-` with an empty body (add atoms with [`when`](Self::when)).
  pub fn new<H: Into<HeadTerm>>(
    name: impl Into<String>,
    head: impl IntoIterator<Item = H>,
  ) -> Self {
    Self {
      name: name.into(),
      head: head.into_iter().map(Into::into).collect(),
      body: Vec::new(),
    }
  }

  /// Adds `atom` to the body.
  #[must_use]
  pub fn when(mut self, atom: Atom) -> Self {
    self.body.push(atom);
    self
  }
}

/// The point in time a query reads: a valid time and a record-time bound.
///
/// Without a valid time, a query reads "now" (the graph's clock when it runs); without a
/// record time, everything recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AsOf {
  /// Valid time (`None`: now).
  pub valid: Option<Timestamp>,
  /// Record-time bound (`None`: everything recorded).
  pub recorded: Option<Hlc>,
}

impl AsOf {
  /// Now, with everything recorded.
  pub fn now() -> Self {
    Self::default()
  }

  /// What was true at `valid`, as known now.
  pub fn valid_at(valid: Timestamp) -> Self {
    Self {
      valid: Some(valid),
      recorded: None,
    }
  }

  /// What was true at `valid`, as known at `recorded`.
  pub fn at(valid: Timestamp, recorded: Hlc) -> Self {
    Self {
      valid: Some(valid),
      recorded: Some(recorded),
    }
  }

  /// This point, as known at `recorded` (only transactions recorded at or before it).
  #[must_use]
  pub fn recorded_at(mut self, recorded: Hlc) -> Self {
    self.recorded = Some(recorded);
    self
  }
}

/// A query: rules, a body and what to find, at a point in time.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
  pub(crate) find: Vec<HeadTerm>,
  pub(crate) body: Vec<Atom>,
  pub(crate) rules: Vec<Rule>,
  pub(crate) as_of: AsOf,
}

impl Query {
  /// A query for `find` (variables, or aggregates of variables), read now.
  pub fn find<H: Into<HeadTerm>>(find: impl IntoIterator<Item = H>) -> Self {
    Self {
      find: find.into_iter().map(Into::into).collect(),
      body: Vec::new(),
      rules: Vec::new(),
      as_of: AsOf::now(),
    }
  }

  /// Adds `atom` to the body.
  #[must_use]
  pub fn when(mut self, atom: Atom) -> Self {
    self.body.push(atom);
    self
  }

  /// Adds a rule the body (and other rules) may use.
  #[must_use]
  pub fn rule(mut self, rule: Rule) -> Self {
    self.rules.push(rule);
    self
  }

  /// Reads at `as_of`.
  #[must_use]
  pub fn as_of(mut self, as_of: AsOf) -> Self {
    self.as_of = as_of;
    self
  }

  /// The point the query reads.
  pub fn point(&self) -> AsOf {
    self.as_of
  }

  /// The column names of the answer.
  pub fn columns(&self) -> Vec<String> {
    self.find.iter().map(HeadTerm::column).collect()
  }
}

/// One answer: a datum per column.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Row(pub Vec<Datum>);

impl Row {
  /// The datum in column `i`.
  pub fn get(&self, i: usize) -> Option<&Datum> {
    self.0.get(i)
  }

  /// The data.
  pub fn data(&self) -> &[Datum] {
    &self.0
  }
}

/// A query's answer: distinct rows in a fixed order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rows {
  /// Column names (the query's `find`).
  pub columns: Vec<String>,
  /// Rows, sorted and distinct.
  pub rows: Vec<Row>,
}

impl Rows {
  /// Number of rows.
  pub fn len(&self) -> usize {
    self.rows.len()
  }

  /// Whether there are none.
  pub fn is_empty(&self) -> bool {
    self.rows.is_empty()
  }

  /// The rows.
  pub fn iter(&self) -> impl Iterator<Item = &Row> {
    self.rows.iter()
  }

  /// The index of column `name`.
  pub fn column(&self, name: &str) -> Option<usize> {
    self.columns.iter().position(|c| c == name)
  }

  /// Column `name` of every row.
  pub fn values<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a Datum> + 'a {
    let i = self.column(name);
    self
      .rows
      .iter()
      .filter_map(move |r| i.and_then(|i| r.get(i)))
  }

  /// The change from `self` to `next`: rows added and rows removed (both sorted).
  pub fn diff(&self, next: &Rows) -> (Vec<Row>, Vec<Row>) {
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    let (mut a, mut b) = (self.rows.iter().peekable(), next.rows.iter().peekable());
    loop {
      match (a.peek(), b.peek()) {
        (Some(x), Some(y)) => match x.cmp(y) {
          std::cmp::Ordering::Less => removed.extend(a.next().cloned()),
          std::cmp::Ordering::Greater => added.extend(b.next().cloned()),
          std::cmp::Ordering::Equal => {
            a.next();
            b.next();
          }
        },
        (Some(_), None) => removed.extend(a.next().cloned()),
        (None, Some(_)) => added.extend(b.next().cloned()),
        (None, None) => return (added, removed),
      }
    }
  }
}

/// A position in a graph's log, as a watch cursor (`0`: before the first transaction).
#[derive(
  Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Cursor(pub u64);

/// What changed in a watched query's answer up to `cursor`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change<T = Row> {
  /// The log position the answer is now at (resume after it).
  pub cursor: Cursor,
  /// Rows that joined the answer.
  pub added: Vec<T>,
  /// Rows that left it.
  pub removed: Vec<T>,
}

impl<T> Change<T> {
  /// Whether nothing changed.
  pub fn is_empty(&self) -> bool {
    self.added.is_empty() && self.removed.is_empty()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::id::{Id, TxId, WriterId};

  fn row(ns: &[i64]) -> Row {
    Row(ns.iter().map(|n| Datum::Value(Value::Int(*n))).collect())
  }

  #[test]
  fn diffs_are_exact() {
    let rows = |rs: &[&[i64]]| Rows {
      columns: vec!["n".into()],
      rows: rs.iter().map(|r| row(r)).collect(),
    };
    let a = rows(&[&[1], &[2], &[4]]);
    let b = rows(&[&[2], &[3], &[4], &[5]]);
    assert_eq!(a.diff(&b), (vec![row(&[3]), row(&[5])], vec![row(&[1])]));
    assert_eq!(b.diff(&a), (vec![row(&[1])], vec![row(&[3]), row(&[5])]));
    assert_eq!(a.diff(&a), (vec![], vec![]));
    assert_eq!(a.len(), 3);
    assert!(!a.is_empty() && Rows::default().is_empty());
    assert_eq!(a.iter().count(), 3);
    assert_eq!(a.column("n"), Some(0));
    assert_eq!(a.values("n").count(), 3);
    assert_eq!(a.values("x").count(), 0);
    assert_eq!(row(&[7]).get(0), Some(&Datum::Value(Value::Int(7))));
    assert_eq!(row(&[7]).data().len(), 1);
  }

  #[test]
  #[allow(
    clippy::needless_borrows_for_generic_args,
    reason = "the borrowed term conversions are under test"
  )]
  fn builders_build_atoms() {
    let w = WriterId::new("h").unwrap();
    let id = Id::new(TxId::new(w.clone(), Hlc::new(1, 0)), 1);
    let space = SpaceId::new(w, "fleet").unwrap();
    let e = edge(v("a"), "p", 1_i64).in_space(space.clone());
    assert!(matches!(
      e,
      Atom::Edge {
        space: Some(Term::Const(Datum::Space(_))),
        ..
      }
    ));
    assert!(matches!(not(e.clone()).in_space(v("s")), Atom::Not(_)));
    assert!(matches!(
      edge(v("a"), "bad name", v("b")),
      Atom::Edge {
        predicate: Term::Invalid(_),
        ..
      }
    ));
    assert!(matches!(
      kind(v("a"), "bad kind"),
      Atom::Edge {
        object: Term::Invalid(_),
        ..
      }
    ));
    assert!(matches!(
      kind(v("a"), Kind::new("K").unwrap()),
      Atom::Edge {
        object: Term::Const(_),
        ..
      }
    ));
    assert!(matches!(
      kind(v("a"), v("k")),
      Atom::Edge {
        object: Term::Var(_),
        ..
      }
    ));
    let s = edge_as(
      v("s"),
      &Ref::Entity(id.clone()),
      Pred::new("p").unwrap(),
      Ref::Statement(id.clone()),
    );
    assert!(matches!(s, Atom::Edge { stmt: Some(_), .. }));
    assert!(matches!(
      edge(&v("a"), &Pred::new("p").unwrap(), v("b")),
      Atom::Edge { .. }
    ));
    assert!(matches!(
      edge(v("a"), v("p"), Value::from("x")),
      Atom::Edge {
        predicate: Term::Var(_),
        ..
      }
    ));
    for a in [
      eq(v("a"), 1_i64),
      ne(v("a"), "x"),
      lt(v("a"), 1.5),
      le(v("a"), true),
      gt(v("a"), Timestamp(1)),
      ge(v("a"), String::from("s")),
    ] {
      assert!(matches!(a, Atom::Cmp { .. }));
    }
    assert!(matches!(valid_from(v("s"), v("t")), Atom::ValidFrom { .. }));
    assert!(matches!(
      rel("r", [Datum::Value(Value::Int(1))]),
      Atom::Rel { .. }
    ));
    assert!(matches!(rel("r", [1_i32]), Atom::Rel { .. }));
    assert_eq!(Term::from(space.clone()), Term::Const(Datum::Space(space)));
  }

  #[test]
  fn heads_name_their_columns() {
    let q = Query::find([
      HeadTerm::from(v("a")),
      count(v("b")),
      sum(v("c")),
      min(v("d")),
      max(v("e")),
      HeadTerm::from(&v("f")),
    ]);
    assert_eq!(
      q.columns(),
      ["a", "count(b)", "sum(c)", "min(d)", "max(e)", "f"]
    );
    assert_eq!(q.point(), AsOf::now());
    let q = q.as_of(AsOf::valid_at(Timestamp(3)).recorded_at(Hlc::new(4, 0)));
    assert_eq!(q.point(), AsOf::at(Timestamp(3), Hlc::new(4, 0)));
    assert_eq!(v("x").to_string(), "?x");
    assert_eq!(v("x").name(), "x");
  }

  #[test]
  fn data_convert_and_print() {
    let w = WriterId::new("h").unwrap();
    let id = Id::new(TxId::new(w.clone(), Hlc::new(1, 0)), 1);
    let r = Datum::from(Object::Ref(Ref::Entity(id)));
    assert!(r.as_ref().is_some() && r.as_value().is_none());
    assert_eq!(r.to_string(), "h@1.0#1");
    assert!(r.as_object().is_some());
    let val = Datum::from(Object::Value(Value::Int(2)));
    assert_eq!(val.as_value(), Some(&Value::Int(2)));
    assert!(val.as_ref().is_none());
    let p = Datum::Pred(Pred::new("p").unwrap());
    assert!(p.as_object().is_none());
    assert_eq!(p.to_string(), "p");
    assert_eq!(
      Datum::Space(SpaceId::new(w, "s").unwrap()).to_string(),
      "h/s"
    );
    let c: Change = Change {
      cursor: Cursor(1),
      added: vec![],
      removed: vec![],
    };
    assert!(c.is_empty());
  }
}
