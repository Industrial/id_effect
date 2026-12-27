//! The pure core: a grow-only set of transactions and the indexes projected from it
//! (subject, predicate, object, kind, valid time; ADR 0022 §4), the schema check, and views
//! as of a valid time, a record time and a log position.
//!
//! Nothing here does I/O; [`Graph`](crate::Graph) wraps it in effects.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::error::{GraphError, InvalidTx, SchemaViolation};
use crate::id::{Hlc, Id, TxId};
use crate::model::{Interval, Object, Pred, Ref, Statement, Timestamp, Tx, Value};
use crate::schema::{
  Cardinality, Domain, Range, SYS_KIND, SYS_KIND_DECL, SYS_PREDICATE_DECL, Schema,
};
use crate::scope::Scope;

/// A retraction as recorded: when it ends the statement, and when the store learnt it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RetractRec {
  pub(crate) at: Timestamp,
  pub(crate) pos: u64,
  pub(crate) recorded: Hlc,
}

/// A statement as held: the statement, the log position of its transaction, its retractions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StmtRec {
  pub(crate) stmt: Statement,
  pub(crate) pos: u64,
  pub(crate) retractions: Vec<RetractRec>,
}

impl StmtRec {
  /// Open now and forever, as far as everything recorded says (the schema check's "open").
  fn is_open(&self) -> bool {
    self.stmt.valid.to.is_none() && self.retractions.is_empty()
  }
}

/// The resolved point of a view: valid time, record-time bound, log-position bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Point {
  pub(crate) valid: Timestamp,
  pub(crate) recorded: Hlc,
  pub(crate) position: u64,
}

/// Transactions and indexes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Store {
  txs: Vec<Arc<Tx>>,
  by_tx: HashMap<TxId, u64>,
  stmts: HashMap<Id, StmtRec>,
  order: Vec<Id>,
  by_subject: HashMap<Ref, Vec<Id>>,
  by_pred: HashMap<Pred, Vec<Id>>,
  by_object: HashMap<Object, Vec<Id>>,
  by_kind: HashMap<String, Vec<Id>>,
  by_valid: BTreeMap<Timestamp, Vec<Id>>,
  /// Where valid intervals end: statements' `to` and retractions' `at` (live watches ask
  /// whether a boundary passed between two evaluations).
  ends: BTreeMap<Timestamp, Vec<Id>>,
  pending: HashMap<Id, Vec<RetractRec>>,
  schema_stmts: Vec<Id>,
  schema: Schema,
  clock: Hlc,
}

impl Store {
  /// The position of the last transaction (`0`: empty).
  pub(crate) fn head(&self) -> u64 {
    self.txs.len() as u64
  }

  /// The latest record time seen (local or merged).
  pub(crate) fn clock(&self) -> Hlc {
    self.clock
  }

  /// The schema in force.
  pub(crate) fn schema(&self) -> &Schema {
    &self.schema
  }

  /// The held transaction with `tx`'s id.
  pub(crate) fn get_tx(&self, tx: &TxId) -> Option<&Arc<Tx>> {
    let pos = *self.by_tx.get(tx)?;
    self.txs.get(usize::try_from(pos).ok()?.checked_sub(1)?)
  }

  /// The transactions after position `after`, with their positions (at most `limit`).
  pub(crate) fn txs_after(&self, after: u64, limit: usize) -> Vec<(u64, Arc<Tx>)> {
    let skip = usize::try_from(after).unwrap_or(usize::MAX);
    self
      .txs
      .iter()
      .enumerate()
      .skip(skip)
      .take(limit)
      .map(|(i, tx)| (i as u64 + 1, Arc::clone(tx)))
      .collect()
  }

  /// The statements whose valid interval starts or ends in `(after, upto]`.
  pub(crate) fn boundaries(&self, after: Timestamp, upto: Timestamp) -> Vec<&Id> {
    if after >= upto {
      return Vec::new();
    }
    let range = (
      std::ops::Bound::Excluded(after),
      std::ops::Bound::Included(upto),
    );
    let starts = self.by_valid.range(range).flat_map(|(_, ids)| ids);
    let ends = self.ends.range(range).flat_map(|(_, ids)| ids);
    starts.chain(ends).collect()
  }

  /// Every transaction in position order (snapshots).
  pub(crate) fn all_txs(&self) -> Vec<Tx> {
    self.txs.iter().map(|tx| (**tx).clone()).collect()
  }

  /// Adds `tx` at the next position. Pure bookkeeping: checks happen before.
  pub(crate) fn apply(&mut self, tx: Tx) {
    let pos = self.head() + 1;
    let recorded = tx.recorded();
    self.clock = self.clock.observe(recorded);
    self.by_tx.insert(tx.id.clone(), pos);
    let schema = tx.space.is_schema();
    for s in &tx.asserts {
      let id = s.id.clone();
      self
        .by_subject
        .entry(s.subject.clone())
        .or_default()
        .push(id.clone());
      self
        .by_pred
        .entry(s.predicate.clone())
        .or_default()
        .push(id.clone());
      self
        .by_object
        .entry(s.object.clone())
        .or_default()
        .push(id.clone());
      self
        .by_valid
        .entry(s.valid.from)
        .or_default()
        .push(id.clone());
      if let Some(to) = s.valid.to {
        self.ends.entry(to).or_default().push(id.clone());
      }
      if s.predicate.as_str() == SYS_KIND
        && let Object::Value(Value::Str(kind)) = &s.object
      {
        self
          .by_kind
          .entry(kind.clone())
          .or_default()
          .push(id.clone());
      }
      if schema {
        self.schema_stmts.push(id.clone());
      }
      let retractions = self.pending.remove(&id).unwrap_or_default();
      self.order.push(id.clone());
      self.stmts.insert(
        id,
        StmtRec {
          stmt: s.clone(),
          pos,
          retractions,
        },
      );
    }
    for r in &tx.retracts {
      self.ends.entry(r.at).or_default().push(r.statement.clone());
      let rec = RetractRec {
        at: r.at,
        pos,
        recorded,
      };
      match self.stmts.get_mut(&r.statement) {
        Some(s) => s.retractions.push(rec),
        // A merge can bring a retraction before the statement it ends.
        None => self
          .pending
          .entry(r.statement.clone())
          .or_default()
          .push(rec),
      }
    }
    self.txs.push(Arc::new(tx));
    if schema {
      self.schema = self.compile_schema(None, true).unwrap_or_default();
    }
  }

  /// The schema from the open schema statements (plus `extra`'s, for a tx under check).
  fn compile_schema(
    &self,
    extra: Option<(&Tx, &HashSet<&Id>)>,
    lenient: bool,
  ) -> Result<Schema, SchemaViolation> {
    let retracted = extra.map(|(_, r)| r);
    let held = self
      .schema_stmts
      .iter()
      .filter_map(|id| self.stmts.get(id))
      .filter(|rec| rec.is_open() && retracted.is_none_or(|r| !r.contains(&rec.stmt.id)))
      .map(|rec| &rec.stmt);
    let new = extra
      .into_iter()
      .flat_map(|(tx, _)| tx.asserts.iter())
      .filter(|s| s.valid.to.is_none());
    Schema::compile(held.chain(new), !lenient)
  }

  /// Checks that a merged transaction is consistent with itself and with what is held (no
  /// schema check: it was checked where it was written). `Ok(false)`: already held.
  pub(crate) fn check_merge(&self, tx: &Tx) -> Result<bool, GraphError> {
    if let Some(held) = self.get_tx(&tx.id) {
      return if **held == *tx {
        Ok(false)
      } else {
        Err(InvalidTx::Divergent(tx.id.to_string()).into())
      };
    }
    self.check_structure(tx)?;
    Ok(true)
  }

  /// Ownership and identity rules every transaction obeys.
  fn check_structure(&self, tx: &Tx) -> Result<(), GraphError> {
    if tx.space.owner() != tx.writer() {
      return Err(
        InvalidTx::NotOwner {
          writer: tx.writer().to_string(),
          space: tx.space.to_string(),
        }
        .into(),
      );
    }
    let inconsistent = |reason: String| -> GraphError {
      InvalidTx::Inconsistent {
        tx: tx.id.to_string(),
        reason,
      }
      .into()
    };
    let mut seen = HashSet::new();
    for s in &tx.asserts {
      if s.id.tx() != &tx.id {
        return Err(inconsistent(format!(
          "statement {} was minted elsewhere",
          s.id
        )));
      }
      if s.space != tx.space {
        return Err(inconsistent(format!(
          "statement {} is in space {}",
          s.id, s.space
        )));
      }
      if !seen.insert(&s.id) || self.stmts.contains_key(&s.id) {
        return Err(inconsistent(format!("statement {} is not new", s.id)));
      }
      if s.valid.to.is_some_and(|to| to < s.valid.from) {
        return Err(InvalidTx::EmptyInterval(s.id.to_string()).into());
      }
    }
    Ok(())
  }

  /// Checks a local transaction against the structure rules and the schema as of the
  /// transaction (ADR 0022 §2).
  pub(crate) fn check(&self, tx: &Tx) -> Result<(), GraphError> {
    self.check_structure(tx)?;
    let mut retracted: HashSet<&Id> = HashSet::new();
    for r in &tx.retracts {
      let Some(rec) = self.stmts.get(&r.statement) else {
        return Err(InvalidTx::UnknownStatement(r.statement.to_string()).into());
      };
      if rec.stmt.space != tx.space {
        return Err(
          InvalidTx::ForeignStatement {
            statement: r.statement.to_string(),
            space: rec.stmt.space.to_string(),
            tx_space: tx.space.to_string(),
          }
          .into(),
        );
      }
      if !rec.retractions.is_empty() || !retracted.insert(&r.statement) {
        return Err(InvalidTx::AlreadyRetracted(r.statement.to_string()).into());
      }
    }
    let local: HashMap<&Id, &Statement> = tx.asserts.iter().map(|s| (&s.id, s)).collect();
    if tx.space.is_schema() {
      return self.check_schema_tx(tx, &retracted);
    }
    let overlay = Overlay {
      store: self,
      local,
      retracted: &retracted,
    };
    for s in &tx.asserts {
      overlay.check_statement(s)?;
    }
    overlay.check_cardinality(tx)
  }

  fn check_schema_tx(&self, tx: &Tx, retracted: &HashSet<&Id>) -> Result<(), GraphError> {
    for s in &tx.asserts {
      if !s.predicate.is_reserved() {
        return Err(InvalidTx::Reserved(s.predicate.to_string()).into());
      }
      if s.predicate.as_str() == SYS_KIND
        && !matches!(&s.object, Object::Value(Value::Str(k)) if k == SYS_KIND_DECL || k == SYS_PREDICATE_DECL)
      {
        return Err(
          SchemaViolation::Malformed {
            reason: format!("statement {} declares neither a kind nor a predicate", s.id),
          }
          .into(),
        );
      }
    }
    self.compile_schema(Some((tx, retracted)), false)?;
    Ok(())
  }

  /// A view of the store at `point`.
  pub(crate) fn view(&self, point: Point) -> View<'_> {
    View {
      store: self,
      point,
      scope: None,
    }
  }

  /// The store as of `point`, limited to the spaces of `scope` (all spaces without one).
  pub(crate) fn view_in<'a>(&'a self, point: Point, scope: Option<&'a Scope>) -> View<'a> {
    View {
      store: self,
      point,
      scope,
    }
  }
}

/// The store plus a transaction under check.
struct Overlay<'a> {
  store: &'a Store,
  local: HashMap<&'a Id, &'a Statement>,
  retracted: &'a HashSet<&'a Id>,
}

/// What a reference turned out to be (for domain and range checks).
enum Found<'a> {
  Entity(Option<&'a str>),
  Statement(&'a Pred),
}

impl Found<'_> {
  fn describe(&self) -> String {
    match self {
      Self::Entity(Some(k)) => format!("an entity of kind {k}"),
      Self::Entity(None) => "an entity without a kind".to_owned(),
      Self::Statement(p) => format!("a `{p}` statement"),
    }
  }
}

impl<'a> Overlay<'a> {
  fn statement(&self, id: &Id) -> Option<&'a Statement> {
    self
      .local
      .get(id)
      .copied()
      .or_else(|| self.store.stmts.get(id).map(|r| &r.stmt))
  }

  /// The open kind of entity `id` after the transaction.
  fn kind_of(&self, id: &Id) -> Option<&'a str> {
    let as_kind = |s: &'a Statement| match (&s.predicate, &s.object) {
      (p, Object::Value(Value::Str(k))) if p.as_str() == SYS_KIND && s.valid.to.is_none() => {
        Some(k.as_str())
      }
      _ => None,
    };
    let subject = Ref::Entity(id.clone());
    let held = self.store.by_subject.get(&subject).into_iter().flatten();
    let held = held
      .filter_map(|sid| self.store.stmts.get(sid))
      .filter(|rec| rec.is_open() && !self.retracted.contains(&rec.stmt.id))
      .find_map(|rec| as_kind(&rec.stmt));
    held.or_else(|| {
      self
        .local
        .values()
        .filter(|s| s.subject == subject)
        .find_map(|s| as_kind(s))
    })
  }

  fn find(&self, r: &Ref) -> Result<Found<'a>, GraphError> {
    match r {
      Ref::Entity(id) => {
        let kind = self.kind_of(id);
        // Entities minted here have their kind statement in the transaction.
        let known = kind.is_some() || self.store.by_subject.contains_key(r);
        if known {
          Ok(Found::Entity(kind))
        } else {
          Err(InvalidTx::UnknownRef(r.to_string()).into())
        }
      }
      Ref::Statement(id) => self
        .statement(id)
        .map(|s| Found::Statement(&s.predicate))
        .ok_or_else(|| InvalidTx::UnknownRef(r.to_string()).into()),
    }
  }

  fn check_statement(&self, s: &Statement) -> Result<(), GraphError> {
    let schema = self.store.schema();
    if s.predicate.as_str() == SYS_KIND {
      let Object::Value(Value::Str(kind)) = &s.object else {
        return Err(
          SchemaViolation::Range {
            predicate: SYS_KIND.to_owned(),
            expected: "value:str".to_owned(),
            found: describe_object(&s.object),
          }
          .into(),
        );
      };
      if !schema.has_kind(kind) {
        return Err(SchemaViolation::UnknownKind { kind: kind.clone() }.into());
      }
      return match &s.subject {
        Ref::Entity(_) => Ok(()),
        Ref::Statement(_) => Err(
          SchemaViolation::Domain {
            predicate: SYS_KIND.to_owned(),
            expected: "an entity".to_owned(),
            found: s.subject.to_string(),
          }
          .into(),
        ),
      };
    }
    if s.predicate.is_reserved() {
      return Err(InvalidTx::Reserved(s.predicate.to_string()).into());
    }
    let Some(decl) = schema.predicate(&s.predicate) else {
      return Err(
        SchemaViolation::UnknownPredicate {
          predicate: s.predicate.to_string(),
        }
        .into(),
      );
    };
    let subject = self.find(&s.subject)?;
    let domain_ok = match (decl.domain(), &subject) {
      (Domain::Any, _) => true,
      (Domain::Kind(k), Found::Entity(Some(found))) => k.as_str() == *found,
      (Domain::Edge(p), Found::Statement(found)) => p == *found,
      _ => false,
    };
    if !domain_ok {
      return Err(
        SchemaViolation::Domain {
          predicate: s.predicate.to_string(),
          expected: decl.domain().to_string(),
          found: subject.describe(),
        }
        .into(),
      );
    }
    let range_ok = match (&s.object, decl.range()) {
      (Object::Ref(r), range) => {
        let object = self.find(r)?;
        let ok = match (range, &object) {
          (Range::Any, _) => true,
          (Range::Kind(k), Found::Entity(Some(found))) => k.as_str() == *found,
          (Range::Edge(p), Found::Statement(found)) => p == *found,
          _ => false,
        };
        ok.then_some(()).ok_or_else(|| object.describe())
      }
      (Object::Value(_), Range::Any) => Ok(()),
      (Object::Value(v), Range::Value(t)) if v.value_type() == *t => Ok(()),
      (o @ Object::Value(_), _) => Err(describe_object(o)),
    };
    range_ok.map_err(|found| {
      SchemaViolation::Range {
        predicate: s.predicate.to_string(),
        expected: decl.range().to_string(),
        found,
      }
      .into()
    })
  }

  fn check_cardinality(&self, tx: &Tx) -> Result<(), GraphError> {
    let schema = self.store.schema();
    let mut counted: HashSet<(&Ref, &Pred)> = HashSet::new();
    for s in tx.asserts.iter().filter(|s| s.valid.to.is_none()) {
      let one = s.predicate.as_str() == SYS_KIND
        || schema
          .predicate(&s.predicate)
          .is_some_and(|d| d.cardinality() == Cardinality::One);
      if !one || !counted.insert((&s.subject, &s.predicate)) {
        continue;
      }
      let held = self
        .store
        .by_subject
        .get(&s.subject)
        .into_iter()
        .flatten()
        .filter_map(|id| self.store.stmts.get(id))
        .filter(|rec| {
          rec.stmt.predicate == s.predicate
            && rec.is_open()
            && !self.retracted.contains(&rec.stmt.id)
        })
        .count();
      let new = tx
        .asserts
        .iter()
        .filter(|o| o.subject == s.subject && o.predicate == s.predicate && o.valid.to.is_none())
        .count();
      if held + new > 1 {
        return Err(
          SchemaViolation::Cardinality {
            predicate: s.predicate.to_string(),
            subject: s.subject.to_string(),
            count: held + new,
          }
          .into(),
        );
      }
    }
    Ok(())
  }
}

fn describe_object(o: &Object) -> String {
  match o {
    Object::Ref(r) => r.to_string(),
    Object::Value(v) => format!("value:{}", v.value_type().name()),
  }
}

/// The store as of a [`Point`]: a statement is visible when its transaction is at or before the
/// position and record time, and the valid time lies inside its interval as ended by the
/// retractions visible at that point.
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
  store: &'a Store,
  point: Point,
  scope: Option<&'a Scope>,
}

impl<'a> View<'a> {
  /// The valid time the view reads.
  pub(crate) fn valid(&self) -> Timestamp {
    self.point.valid
  }

  /// The statement's valid interval as the view sees it, if its transaction is visible.
  pub(crate) fn interval(&self, rec: &StmtRec) -> Option<Interval> {
    let p = self.point;
    if rec.pos > p.position || rec.stmt.id.tx().hlc() > p.recorded {
      return None;
    }
    let ended = rec
      .retractions
      .iter()
      .filter(|r| r.pos <= p.position && r.recorded <= p.recorded)
      .map(|r| r.at)
      .min();
    let to = match (rec.stmt.valid.to, ended) {
      (Some(a), Some(b)) => Some(a.min(b)),
      (a, b) => a.or(b),
    };
    Some(Interval {
      from: rec.stmt.valid.from,
      to,
    })
  }

  fn visible(&self, rec: &StmtRec) -> bool {
    self.scope.is_none_or(|s| s.contains(&rec.stmt.space))
      && self
        .interval(rec)
        .is_some_and(|i| i.contains(self.point.valid))
  }

  fn pick(&self, ids: Option<&'a Vec<Id>>) -> impl Iterator<Item = &'a StmtRec> + 'a {
    let view = *self;
    let stmts = &self.store.stmts;
    ids
      .into_iter()
      .flatten()
      .filter_map(move |id| stmts.get(id))
      .filter(move |rec| view.visible(rec))
  }

  /// The visible statement `id`.
  pub(crate) fn statement(&self, id: &Id) -> Option<&'a StmtRec> {
    self.store.stmts.get(id).filter(|rec| self.visible(rec))
  }

  /// Visible statements about `subject`.
  pub(crate) fn by_subject(&self, subject: &Ref) -> impl Iterator<Item = &'a StmtRec> + 'a {
    self.pick(self.store.by_subject.get(subject))
  }

  /// Visible statements with `predicate`.
  pub(crate) fn by_pred(&self, predicate: &Pred) -> impl Iterator<Item = &'a StmtRec> + 'a {
    self.pick(self.store.by_pred.get(predicate))
  }

  /// Visible statements with `object`.
  pub(crate) fn by_object(&self, object: &Object) -> impl Iterator<Item = &'a StmtRec> + 'a {
    self.pick(self.store.by_object.get(object))
  }

  /// Visible `sys:kind` statements naming `kind`.
  pub(crate) fn by_kind(&self, kind: &str) -> impl Iterator<Item = &'a StmtRec> + 'a {
    self.pick(self.store.by_kind.get(kind))
  }

  /// Visible statements whose valid time starts in `[from, to]`.
  pub(crate) fn by_valid_start(
    &self,
    from: Timestamp,
    to: Timestamp,
  ) -> impl Iterator<Item = &'a StmtRec> + 'a {
    let view = *self;
    let stmts = &self.store.stmts;
    self
      .store
      .by_valid
      .range(from..=to)
      .flat_map(|(_, ids)| ids.iter())
      .filter_map(move |id| stmts.get(id))
      .filter(move |rec| view.visible(rec))
  }

  /// Every visible statement, in the order the store learnt them.
  pub(crate) fn all(&self) -> impl Iterator<Item = &'a StmtRec> + 'a {
    let view = *self;
    let stmts = &self.store.stmts;
    self
      .store
      .order
      .iter()
      .filter_map(move |id| stmts.get(id))
      .filter(move |rec| view.visible(rec))
  }

  /// The visible transactions (for export), in position order.
  pub(crate) fn txs(&self) -> impl Iterator<Item = &'a Arc<Tx>> + 'a {
    let p = self.point;
    self
      .store
      .txs
      .iter()
      .take(usize::try_from(p.position).unwrap_or(usize::MAX))
      .filter(move |tx| tx.recorded() <= p.recorded)
  }
}

#[cfg(test)]
pub(crate) mod tests {
  use super::*;
  use crate::draft::TxDraft;
  use crate::id::WriterId;
  use crate::model::ValueType;
  use crate::schema::PredDecl;

  pub(crate) fn w(s: &str) -> WriterId {
    WriterId::new(s).unwrap()
  }

  /// Mints and applies `draft` as `writer` at wall time `wall`, checking it first.
  pub(crate) fn commit(
    store: &mut Store,
    writer: &str,
    wall: u64,
    draft: TxDraft,
  ) -> Result<(Tx, Vec<Id>), GraphError> {
    let hlc = store.clock().tick(wall);
    let (tx, ids) = draft.mint(&w(writer), hlc)?;
    store.check(&tx)?;
    store.apply(tx.clone());
    Ok((tx, ids))
  }

  pub(crate) fn fleet_schema() -> TxDraft {
    let mut s = TxDraft::schema();
    s.declare_kind("Agent");
    s.declare_kind("Req");
    s.declare_predicate(
      PredDecl::new("waits_for")
        .subject_kind("Agent")
        .object_kind("Req")
        .one(),
    );
    s.declare_predicate(
      PredDecl::new("command")
        .subject_edge("waits_for")
        .value(ValueType::Str),
    );
    s.declare_predicate(
      PredDecl::new("name")
        .subject_kind("Agent")
        .value(ValueType::Str),
    );
    s.declare_predicate(PredDecl::new("about").object_edge("waits_for"));
    s
  }

  pub(crate) fn now() -> Point {
    Point {
      valid: Timestamp::MAX,
      recorded: Hlc::MAX,
      position: u64::MAX,
    }
  }

  fn schema_store() -> Store {
    let mut s = Store::default();
    commit(&mut s, "h1", 10, fleet_schema()).unwrap();
    s
  }

  #[test]
  fn schema_transactions_declare_kinds() {
    let s = schema_store();
    assert!(s.schema().has_kind("Agent"));
    assert_eq!(s.head(), 1);
    assert_eq!(s.clock(), Hlc::new(10, 0));
  }

  #[test]
  fn valid_statements_are_accepted_and_indexed() {
    let mut s = schema_store();
    let mut d = TxDraft::new("fleet");
    let a = d.entity("Agent");
    let r = d.entity("Req");
    d.assert(a, "name", "claude");
    let e = d.assert(a, "waits_for", r);
    d.assert(e, "command", "ls");
    let (tx, ids) = commit(&mut s, "h1", 20, d).unwrap();
    let view = s.view(now());
    let agent = Ref::Entity(ids[0].clone());
    assert_eq!(view.by_subject(&agent).count(), 3);
    assert_eq!(view.by_pred(&Pred::new("waits_for").unwrap()).count(), 1);
    assert_eq!(view.by_kind("Agent").count(), 1);
    assert_eq!(view.by_object(&Object::Value(Value::from("ls"))).count(), 1);
    assert_eq!(view.by_valid_start(Timestamp(20), Timestamp(20)).count(), 5);
    assert!(view.statement(&tx.asserts[0].id).is_some());
    assert_eq!(view.all().count(), 5 + 24);
    assert_eq!(view.txs().count(), 2);
    assert!(s.get_tx(&tx.id).is_some());
    assert_eq!(s.txs_after(1, 10).len(), 1);
    assert_eq!(s.all_txs().len(), 2);
  }

  #[test]
  fn the_schema_refuses_what_it_does_not_declare() {
    let mut s = schema_store();
    type Case = Box<dyn Fn(&mut TxDraft)>;
    let cases: Vec<(Case, &str)> = vec![
      (
        Box::new(|d| {
          d.entity("Host");
        }),
        "kind `Host` is not declared",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          d.assert(a, "colour", "red");
        }),
        "predicate `colour` is not declared",
      ),
      (
        Box::new(|d| {
          let r = d.entity("Req");
          d.assert(r, "name", "x");
        }),
        "`name` expects a subject kind:Agent, found an entity of kind Req",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          d.assert(a, "name", 3_i64);
        }),
        "`name` expects an object value:str, found value:int",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          let b = d.entity("Agent");
          d.assert(a, "waits_for", b);
        }),
        "`waits_for` expects an object kind:Req, found an entity of kind Agent",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          d.assert(a, "waits_for", "text");
        }),
        "`waits_for` expects an object kind:Req, found value:str",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          let n = d.assert(a, "name", "x");
          d.assert(n, "command", "ls");
        }),
        "`command` expects a subject edge:waits_for, found a `name` statement",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          let n = d.assert(a, "name", "x");
          d.assert(a, "about", n);
        }),
        "`about` expects an object edge:waits_for, found a `name` statement",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          let r = d.entity("Req");
          let q = d.entity("Req");
          d.assert(a, "waits_for", r);
          d.assert(a, "waits_for", q);
        }),
        "`waits_for` allows one open statement per subject",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          d.assert(a, "sys:name", "x");
        }),
        "`sys:name` is reserved for schema spaces",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          let n = d.assert(a, "name", "x");
          d.assert(n, "sys:kind", "Agent");
        }),
        "`sys:kind` expects a subject an entity",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          d.assert(a, "sys:kind", 1_i64);
        }),
        "`sys:kind` expects an object value:str",
      ),
      (
        Box::new(|d| {
          let a = d.entity("Agent");
          d.assert(a, "sys:kind", "Req");
        }),
        "`sys:kind` allows one open statement",
      ),
    ];
    for (build, expected) in cases {
      let mut d = TxDraft::new("fleet");
      build(&mut d);
      let err = commit(&mut s, "h1", 30, d).unwrap_err();
      assert!(err.to_string().contains(expected), "{err} / {expected}");
    }
    assert_eq!(s.head(), 1, "nothing refused was applied");
  }

  #[test]
  fn references_must_exist() {
    let mut s = schema_store();
    let ghost = Id::new(TxId::new(w("h1"), Hlc::new(1, 0)), 99);
    let mut d = TxDraft::new("fleet");
    let a = d.entity("Agent");
    d.assert(a, "waits_for", Ref::Entity(ghost.clone()));
    assert!(matches!(
      commit(&mut s, "h1", 30, d),
      Err(GraphError::Invalid(InvalidTx::UnknownRef(_)))
    ));
    let mut d = TxDraft::new("fleet");
    d.assert(Ref::Statement(ghost.clone()), "command", "x");
    assert!(matches!(
      commit(&mut s, "h1", 30, d),
      Err(GraphError::Invalid(InvalidTx::UnknownRef(_)))
    ));
    let mut d = TxDraft::new("fleet");
    d.assert(Ref::Entity(ghost.clone()), "name", "x");
    assert!(matches!(
      commit(&mut s, "h1", 30, d),
      Err(GraphError::Invalid(InvalidTx::UnknownRef(_)))
    ));
    let mut d = TxDraft::new("fleet");
    d.retract(ghost);
    assert!(matches!(
      commit(&mut s, "h1", 30, d),
      Err(GraphError::Invalid(InvalidTx::UnknownStatement(_)))
    ));
  }

  #[test]
  fn cardinality_one_needs_the_old_statement_retracted() {
    let mut s = schema_store();
    let mut d = TxDraft::new("fleet");
    let a = d.entity("Agent");
    let r1 = d.entity("Req");
    d.entity("Req");
    d.assert(a, "waits_for", r1);
    let (tx, ids) = commit(&mut s, "h1", 20, d).unwrap();
    let edge = tx.asserts.last().unwrap().id.clone();
    let agent = Ref::Entity(ids[0].clone());
    let req2 = Ref::Entity(ids[4].clone());
    let mut d = TxDraft::new("fleet");
    d.assert(&agent, "waits_for", &req2);
    assert!(matches!(
      commit(&mut s, "h1", 30, d),
      Err(GraphError::Schema(SchemaViolation::Cardinality {
        count: 2,
        ..
      }))
    ));
    let mut d = TxDraft::new("fleet");
    d.retract(edge.clone());
    d.assert(&agent, "waits_for", &req2);
    commit(&mut s, "h1", 30, d).unwrap();
    // Retracting twice, in one transaction or later, is refused.
    let mut d = TxDraft::new("fleet");
    d.retract(edge.clone());
    assert!(matches!(
      commit(&mut s, "h1", 40, d),
      Err(GraphError::Invalid(InvalidTx::AlreadyRetracted(_)))
    ));
    // A statement with a closed interval does not count as open.
    let mut d = TxDraft::new("fleet");
    let b = d.entity("Agent");
    let r = d.entity("Req");
    d.assert_during(
      b,
      "waits_for",
      r,
      Interval::between(Timestamp(1), Timestamp(2)),
    );
    d.assert(b, "waits_for", r);
    commit(&mut s, "h1", 50, d).unwrap();
  }

  #[test]
  fn retracting_twice_in_one_transaction_is_refused() {
    let mut s = schema_store();
    let mut d = TxDraft::new("fleet");
    let a = d.entity("Agent");
    d.assert(a, "name", "x");
    let (tx, _) = commit(&mut s, "h1", 20, d).unwrap();
    let mut d = TxDraft::new("fleet");
    d.retract(tx.asserts[1].id.clone());
    d.retract(tx.asserts[1].id.clone());
    assert!(matches!(
      commit(&mut s, "h1", 30, d),
      Err(GraphError::Invalid(InvalidTx::AlreadyRetracted(_)))
    ));
  }

  #[test]
  fn writers_end_only_their_own_statements() {
    let mut s = schema_store();
    let mut d = TxDraft::new("fleet");
    let a = d.entity("Agent");
    d.assert(a, "name", "x");
    let (tx, _) = commit(&mut s, "h1", 20, d).unwrap();
    let mut d = TxDraft::new("fleet");
    d.retract(tx.asserts[1].id.clone());
    let err = commit(&mut s, "h2", 30, d).unwrap_err();
    assert!(
      matches!(err, GraphError::Invalid(InvalidTx::ForeignStatement { .. })),
      "{err}"
    );
    // Another writer's schema space declares kinds for everyone.
    let mut d = TxDraft::schema();
    d.declare_kind("Host");
    commit(&mut s, "h2", 40, d).unwrap();
    assert!(s.schema().has_kind("Host"));
  }

  #[test]
  fn schema_spaces_hold_only_schema() {
    let mut s = Store::default();
    let mut d = TxDraft::schema();
    let e = d.entity("Agent");
    d.assert(e, "sys:name", "x");
    assert!(matches!(
      commit(&mut s, "h1", 1, d),
      Err(GraphError::Schema(SchemaViolation::Malformed { .. }))
    ));
    let mut d = TxDraft::schema();
    let e = d.entity("sys:Kind");
    d.assert(e, "name", "x");
    assert!(matches!(
      commit(&mut s, "h1", 1, d),
      Err(GraphError::Invalid(InvalidTx::Reserved(_)))
    ));
    let mut d = TxDraft::schema();
    d.entity("sys:Kind");
    assert!(matches!(
      commit(&mut s, "h1", 1, d),
      Err(GraphError::Schema(SchemaViolation::Malformed { .. }))
    ));
    // A retracted kind declaration is gone.
    let mut d = TxDraft::schema();
    d.declare_kind("Agent");
    let (tx, _) = commit(&mut s, "h1", 2, d).unwrap();
    assert!(s.schema().has_kind("Agent"));
    let mut d = TxDraft::schema();
    d.retract(tx.asserts[0].id.clone());
    commit(&mut s, "h1", 3, d).unwrap();
    assert!(!s.schema().has_kind("Agent"));
  }

  #[test]
  fn structure_rules_hold_for_merges() {
    let mut s = schema_store();
    let (mut tx, _) = {
      let mut d = TxDraft::new("fleet");
      d.entity("Agent");
      d.mint(&w("h2"), Hlc::new(5, 0)).unwrap()
    };
    assert_eq!(s.check_merge(&tx), Ok(true));
    s.apply(tx.clone());
    assert_eq!(s.check_merge(&tx), Ok(false));
    let mut other = tx.clone();
    other.source = Value::from("changed");
    assert!(matches!(
      s.check_merge(&other),
      Err(GraphError::Invalid(InvalidTx::Divergent(_)))
    ));
    tx.id = TxId::new(w("h2"), Hlc::new(6, 0));
    assert!(matches!(
      s.check_merge(&tx),
      Err(GraphError::Invalid(InvalidTx::Inconsistent { .. }))
    ));
    let mut foreign = tx.clone();
    foreign.space = crate::model::SpaceId::new(w("h3"), "fleet").unwrap();
    assert!(matches!(
      s.check_merge(&foreign),
      Err(GraphError::Invalid(InvalidTx::NotOwner { .. }))
    ));
    let (mut wrong_space, _) = {
      let mut d = TxDraft::new("fleet");
      d.entity("Agent");
      d.mint(&w("h2"), Hlc::new(7, 0)).unwrap()
    };
    wrong_space.asserts[0].space = crate::model::SpaceId::new(w("h2"), "other").unwrap();
    assert!(matches!(
      s.check_merge(&wrong_space),
      Err(GraphError::Invalid(InvalidTx::Inconsistent { .. }))
    ));
    let (mut dup, _) = {
      let mut d = TxDraft::new("fleet");
      d.entity("Agent");
      d.mint(&w("h2"), Hlc::new(8, 0)).unwrap()
    };
    let first = dup.asserts[0].clone();
    dup.asserts.push(first);
    assert!(matches!(
      s.check_merge(&dup),
      Err(GraphError::Invalid(InvalidTx::Inconsistent { .. }))
    ));
    let (mut empty, _) = {
      let mut d = TxDraft::new("fleet");
      d.entity("Agent");
      d.mint(&w("h2"), Hlc::new(9, 0)).unwrap()
    };
    empty.asserts[0].valid = Interval::between(Timestamp(5), Timestamp(1));
    assert!(matches!(
      s.check_merge(&empty),
      Err(GraphError::Invalid(InvalidTx::EmptyInterval(_)))
    ));
  }

  #[test]
  fn retractions_that_arrive_first_wait_for_their_statement() {
    let mut s = Store::default();
    let (assert, _) = {
      let mut d = TxDraft::new("fleet");
      d.entity("Agent");
      d.mint(&w("h2"), Hlc::new(5, 0)).unwrap()
    };
    let (retract, _) = {
      let mut d = TxDraft::new("fleet");
      d.retract(assert.asserts[0].id.clone());
      d.mint(&w("h2"), Hlc::new(9, 0)).unwrap()
    };
    s.apply(retract);
    s.apply(assert.clone());
    let at = |valid, recorded| {
      s.view(Point {
        valid: Timestamp(valid),
        recorded,
        position: u64::MAX,
      })
      .statement(&assert.asserts[0].id)
      .is_some()
    };
    assert!(at(6, Hlc::MAX) && !at(9, Hlc::MAX));
    // Before the retraction was recorded, the statement was still open at 9.
    assert!(at(9, Hlc::new(8, 0)));
    assert!(!at(9, Hlc::new(4, 0)));
    assert!(!at(4, Hlc::MAX));
    let pos1 = s.view(Point {
      valid: Timestamp(9),
      recorded: Hlc::MAX,
      position: 1,
    });
    assert_eq!(
      pos1.all().count(),
      0,
      "position 1 holds only the retraction"
    );
    let pos2 = s.view(Point {
      valid: Timestamp(9),
      recorded: Hlc::MAX,
      position: 2,
    });
    assert_eq!(
      pos2.all().count(),
      0,
      "ended at 9 by the earlier retraction"
    );
  }

  #[test]
  fn views_see_intervals_ended_by_their_retractions() {
    let mut s = schema_store();
    let mut d = TxDraft::new("fleet");
    let a = d.entity("Agent");
    d.assert_during(
      a,
      "name",
      "x",
      Interval::between(Timestamp(0), Timestamp(100)),
    );
    let (tx, _) = commit(&mut s, "h1", 20, d).unwrap();
    let id = tx.asserts[1].id.clone();
    let mut d = TxDraft::new("fleet");
    d.retract_at(id.clone(), Timestamp(50));
    commit(&mut s, "h1", 60, d).unwrap();
    let rec = s.stmts.get(&id).unwrap();
    assert_eq!(
      s.view(now()).interval(rec),
      Some(Interval::between(Timestamp(0), Timestamp(50)))
    );
    let early = s.view(Point {
      valid: Timestamp(70),
      recorded: Hlc::new(30, 0),
      position: u64::MAX,
    });
    assert!(early.statement(&id).is_some());
    assert_eq!(early.valid(), Timestamp(70));
    let late = s.view(Point {
      valid: Timestamp(70),
      recorded: Hlc::MAX,
      position: u64::MAX,
    });
    assert!(late.statement(&id).is_none());
    // Retracting after the statement's own end keeps its own end.
    let mut d = TxDraft::new("fleet");
    let b = d.entity("Agent");
    d.assert_during(
      b,
      "name",
      "y",
      Interval::between(Timestamp(0), Timestamp(10)),
    );
    let (tx, _) = commit(&mut s, "h1", 70, d).unwrap();
    let mut d = TxDraft::new("fleet");
    d.retract_at(tx.asserts[1].id.clone(), Timestamp(40));
    commit(&mut s, "h1", 80, d).unwrap();
    let rec = s.stmts.get(&tx.asserts[1].id).unwrap();
    assert_eq!(
      s.view(now()).interval(rec),
      Some(Interval::between(Timestamp(0), Timestamp(10)))
    );
  }
}
