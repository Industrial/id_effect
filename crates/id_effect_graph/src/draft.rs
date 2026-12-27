//! Building transactions: [`TxDraft`] collects assertions and retractions with placeholders
//! ([`Temp`]) for the entities and statements it creates; [`Graph::transact`](crate::Graph::transact)
//! mints their ids and returns them in the [`TxReceipt`].
//!
//! A draft is a plain value: building it does nothing, and names are checked when it is
//! committed (the first invalid name fails the transaction with [`InvalidTx::Name`]).

use serde::{Deserialize, Serialize};

use crate::error::{InvalidTx, NameError};
use crate::id::{Hlc, Id, TxId, WriterId};
use crate::model::{
  Interval, Kind, Object, Pred, Ref, Retraction, SpaceId, Statement, Timestamp, Tx, Value,
};
use crate::schema::SYS_KIND;

/// A placeholder for an entity or statement a draft creates, resolved by its [`TxReceipt`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Temp {
  n: u32,
  statement: bool,
}

impl Temp {
  /// The counter the minted id will carry.
  pub fn counter(self) -> u32 {
    self.n
  }

  /// Whether the placeholder stands for a statement (otherwise an entity).
  pub fn is_statement(self) -> bool {
    self.statement
  }
}

/// A subject or object reference in a draft: an existing [`Ref`] or a [`Temp`] of this draft.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Node {
  /// Something the graph already holds.
  Ref(Ref),
  /// Something this draft creates.
  Temp(Temp),
}

impl From<Ref> for Node {
  fn from(r: Ref) -> Self {
    Self::Ref(r)
  }
}

impl From<&Ref> for Node {
  fn from(r: &Ref) -> Self {
    Self::Ref(r.clone())
  }
}

impl From<Temp> for Node {
  fn from(t: Temp) -> Self {
    Self::Temp(t)
  }
}

/// The object of a drafted statement.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftObject {
  /// A reference.
  Node(Node),
  /// A literal.
  Value(Value),
}

impl<T: Into<Value>> From<T> for DraftObject {
  fn from(v: T) -> Self {
    Self::Value(v.into())
  }
}

impl From<Node> for DraftObject {
  fn from(n: Node) -> Self {
    Self::Node(n)
  }
}

impl From<Temp> for DraftObject {
  fn from(t: Temp) -> Self {
    Self::Node(Node::Temp(t))
  }
}

impl From<Ref> for DraftObject {
  fn from(r: Ref) -> Self {
    Self::Node(Node::Ref(r))
  }
}

impl From<&Ref> for DraftObject {
  fn from(r: &Ref) -> Self {
    Self::Node(Node::Ref(r.clone()))
  }
}

/// A name a draft accepts: a validated [`Pred`] / [`Kind`] or text checked at commit.
pub trait IntoName<T> {
  /// The validated name.
  ///
  /// # Errors
  ///
  /// [`NameError`] when the text is outside the alphabet.
  fn into_name(self) -> Result<T, NameError>;
}

impl IntoName<Pred> for Pred {
  fn into_name(self) -> Result<Pred, NameError> {
    Ok(self)
  }
}

impl IntoName<Pred> for &Pred {
  fn into_name(self) -> Result<Pred, NameError> {
    Ok(self.clone())
  }
}

impl IntoName<Kind> for Kind {
  fn into_name(self) -> Result<Kind, NameError> {
    Ok(self)
  }
}

impl IntoName<Kind> for &Kind {
  fn into_name(self) -> Result<Kind, NameError> {
    Ok(self.clone())
  }
}

macro_rules! text_names {
  ($($text:ty),*) => {$(
    impl IntoName<Pred> for $text {
      fn into_name(self) -> Result<Pred, NameError> {
        Pred::new(self)
      }
    }

    impl IntoName<Kind> for $text {
      fn into_name(self) -> Result<Kind, NameError> {
        Kind::new(self)
      }
    }
  )*};
}

text_names!(&str, String, &String);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftAssert {
  temp: Temp,
  subject: Node,
  predicate: Pred,
  object: DraftObject,
  valid: Option<Interval>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftRetract {
  statement: Id,
  at: Option<Timestamp>,
}

/// A transaction under construction for one space of the committing writer.
///
/// ```
/// use id_effect_graph::TxDraft;
///
/// let mut tx = TxDraft::new("fleet").source("feed");
/// let agent = tx.entity("Agent");
/// let request = tx.entity("PermissionRequest");
/// let edge = tx.assert(agent, "waits_for", request);
/// tx.assert(edge, "command", "rm -rf target");
/// assert_eq!(tx.len(), 4);
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxDraft {
  space: String,
  source: Value,
  asserts: Vec<DraftAssert>,
  retracts: Vec<DraftRetract>,
  valid_from: Option<Timestamp>,
  next: u32,
  error: Option<NameError>,
}

impl TxDraft {
  /// A draft for the committing writer's space `space` (created by its first transaction).
  pub fn new(space: impl Into<String>) -> Self {
    Self {
      space: space.into(),
      source: Value::Str(String::new()),
      asserts: Vec::new(),
      retracts: Vec::new(),
      valid_from: None,
      next: 0,
      error: None,
    }
  }

  /// A draft for the committing writer's schema space.
  pub fn schema() -> Self {
    Self::new(crate::model::SCHEMA_SPACE)
  }

  /// Where the facts come from (stated once for the transaction).
  #[must_use]
  pub fn source(mut self, source: impl Into<Value>) -> Self {
    self.source = source.into();
    self
  }

  /// The valid-time start of assertions without their own interval, and the time of
  /// retractions without their own (default: the transaction's record time).
  #[must_use]
  pub fn valid_from(mut self, at: Timestamp) -> Self {
    self.valid_from = Some(at);
    self
  }

  /// The space name.
  pub fn space(&self) -> &str {
    &self.space
  }

  /// Number of assertions and retractions.
  pub fn len(&self) -> usize {
    self.asserts.len() + self.retracts.len()
  }

  /// Whether the draft asserts and retracts nothing.
  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }

  fn temp(&mut self, statement: bool) -> Temp {
    self.next += 1;
    Temp {
      n: self.next,
      statement,
    }
  }

  fn name<T>(&mut self, name: impl IntoName<T>, fallback: impl FnOnce() -> T) -> T {
    match name.into_name() {
      Ok(name) => name,
      Err(e) => {
        self.error.get_or_insert(e);
        fallback()
      }
    }
  }

  /// A new entity of `kind` (its `sys:kind` statement).
  pub fn entity(&mut self, kind: impl IntoName<Kind>) -> Temp {
    let kind = self.name(kind, || Kind::builtin("sys:invalid"));
    let entity = self.temp(false);
    let temp = self.temp(true);
    self.asserts.push(DraftAssert {
      temp,
      subject: Node::Temp(entity),
      predicate: Pred::builtin(SYS_KIND),
      object: DraftObject::Value(Value::Str(kind.as_str().to_owned())),
      valid: None,
    });
    entity
  }

  /// Asserts `subject predicate object`, valid from the draft's start; the placeholder names
  /// the new statement (to state properties of the edge).
  pub fn assert(
    &mut self,
    subject: impl Into<Node>,
    predicate: impl IntoName<Pred>,
    object: impl Into<DraftObject>,
  ) -> Temp {
    self.push_assert(subject.into(), predicate, object.into(), None)
  }

  /// Like [`assert`](Self::assert), true during `valid`.
  pub fn assert_during(
    &mut self,
    subject: impl Into<Node>,
    predicate: impl IntoName<Pred>,
    object: impl Into<DraftObject>,
    valid: Interval,
  ) -> Temp {
    self.push_assert(subject.into(), predicate, object.into(), Some(valid))
  }

  fn push_assert(
    &mut self,
    subject: Node,
    predicate: impl IntoName<Pred>,
    object: DraftObject,
    valid: Option<Interval>,
  ) -> Temp {
    let predicate = self.name(predicate, || Pred::builtin("sys:invalid"));
    let temp = self.temp(true);
    self.asserts.push(DraftAssert {
      temp,
      subject,
      predicate,
      object,
      valid,
    });
    temp
  }

  /// Ends `statement` at the draft's start.
  pub fn retract(&mut self, statement: Id) {
    self.retracts.push(DraftRetract {
      statement,
      at: None,
    });
  }

  /// Ends `statement` at `at`.
  pub fn retract_at(&mut self, statement: Id, at: Timestamp) {
    self.retracts.push(DraftRetract {
      statement,
      at: Some(at),
    });
  }

  /// The transaction `writer` records at `hlc`: ids minted, placeholders resolved, default
  /// valid times filled in. Pure; the schema is checked separately.
  pub(crate) fn mint(self, writer: &WriterId, hlc: Hlc) -> Result<(Tx, Vec<Id>), InvalidTx> {
    if let Some(e) = self.error {
      return Err(InvalidTx::Name(e));
    }
    let space = SpaceId::new(writer.clone(), &self.space)?;
    let tx_id = TxId::new(writer.clone(), hlc);
    let start = self.valid_from.unwrap_or_else(|| Timestamp::of_hlc(hlc));
    // Each assertion takes one counter, each new entity two (itself and its kind statement):
    // a draft that claims more (one decoded from the wire) is refused before ids are minted.
    if self.next as usize > 2 * self.asserts.len() {
      return Err(InvalidTx::UnknownTemp(self.next));
    }
    let ids: Vec<Id> = (1..=self.next).map(|n| Id::new(tx_id.clone(), n)).collect();
    let resolve = |node: Node| -> Result<Ref, InvalidTx> {
      match node {
        Node::Ref(r) => Ok(r),
        Node::Temp(t) => {
          let id = ids
            .get((t.n as usize).wrapping_sub(1))
            .cloned()
            .ok_or(InvalidTx::UnknownTemp(t.n))?;
          Ok(if t.statement {
            Ref::Statement(id)
          } else {
            Ref::Entity(id)
          })
        }
      }
    };
    let mut asserts = Vec::with_capacity(self.asserts.len());
    for a in self.asserts {
      let object = match a.object {
        DraftObject::Value(v) => Object::Value(v),
        DraftObject::Node(n) => Object::Ref(resolve(n)?),
      };
      let valid = a.valid.unwrap_or(Interval::from(start));
      let id = Id::new(tx_id.clone(), a.temp.n);
      if valid.to.is_some_and(|to| to < valid.from) {
        return Err(InvalidTx::EmptyInterval(id.to_string()));
      }
      asserts.push(Statement {
        id,
        subject: resolve(a.subject)?,
        predicate: a.predicate,
        object,
        space: space.clone(),
        valid,
      });
    }
    let retracts = self
      .retracts
      .into_iter()
      .map(|r| Retraction {
        statement: r.statement,
        at: r.at.unwrap_or(start),
      })
      .collect();
    let tx = Tx {
      id: tx_id,
      space,
      source: self.source,
      asserts,
      retracts,
    };
    Ok((tx, ids))
  }
}

/// What a committed transaction got: its id, its log position and the ids of its placeholders.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxReceipt {
  /// The transaction.
  pub tx: TxId,
  /// Its position in this graph's log (a watch cursor).
  pub position: u64,
  ids: Vec<Id>,
}

impl TxReceipt {
  pub(crate) fn new(tx: TxId, position: u64, ids: Vec<Id>) -> Self {
    Self { tx, position, ids }
  }

  /// The record time (for [`AsOf::recorded_at`](crate::AsOf::recorded_at)).
  pub fn recorded(&self) -> Hlc {
    self.tx.hlc()
  }

  /// The id minted for `temp`.
  ///
  /// # Errors
  ///
  /// [`InvalidTx::UnknownTemp`] when `temp` belongs to another draft (counter out of range).
  pub fn id(&self, temp: Temp) -> Result<Id, InvalidTx> {
    self
      .ids
      .get((temp.n as usize).wrapping_sub(1))
      .cloned()
      .ok_or(InvalidTx::UnknownTemp(temp.n))
  }

  /// The reference minted for `temp` (an entity or a statement).
  ///
  /// # Errors
  ///
  /// [`InvalidTx::UnknownTemp`] as for [`id`](Self::id).
  pub fn resolve(&self, temp: Temp) -> Result<Ref, InvalidTx> {
    let id = self.id(temp)?;
    Ok(if temp.statement {
      Ref::Statement(id)
    } else {
      Ref::Entity(id)
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn w() -> WriterId {
    WriterId::new("h1").unwrap()
  }

  #[test]
  fn minting_resolves_placeholders_and_fills_valid_times() {
    let mut d = TxDraft::new("fleet").source("feed");
    assert!(d.is_empty());
    let a = d.entity("Agent");
    let e = d.assert(a, "status", "idle");
    d.assert(e, "since", Timestamp(3));
    d.assert_during(
      a,
      "slot",
      1_i64,
      Interval::between(Timestamp(5), Timestamp(6)),
    );
    assert_eq!(d.space(), "fleet");
    assert_eq!(d.len(), 4);
    let (tx, ids) = d.mint(&w(), Hlc::new(100, 0)).unwrap();
    assert_eq!(ids.len(), 5);
    assert_eq!(tx.source, Value::from("feed"));
    assert_eq!(tx.space.to_string(), "h1/fleet");
    assert_eq!(tx.asserts[0].predicate.as_str(), SYS_KIND);
    assert_eq!(tx.asserts[0].subject, Ref::Entity(ids[0].clone()));
    assert_eq!(tx.asserts[0].valid, Interval::from(Timestamp(100)));
    assert_eq!(tx.asserts[2].subject, Ref::Statement(ids[2].clone()));
    assert_eq!(tx.asserts[3].valid.to, Some(Timestamp(6)));
    assert!(a.counter() == 1 && !a.is_statement() && e.is_statement());
  }

  #[test]
  fn the_first_bad_name_fails_the_mint() {
    let mut d = TxDraft::new("fleet");
    let a = d.entity("Bad Kind");
    d.assert(a, "bad pred", 1_i64);
    let err = d.mint(&w(), Hlc::new(1, 0)).unwrap_err();
    assert_eq!(
      err,
      InvalidTx::Name(NameError {
        what: "kind",
        name: "Bad Kind".into()
      })
    );
    let bad_space = TxDraft::new("a/b").mint(&w(), Hlc::new(1, 0));
    assert!(matches!(bad_space, Err(InvalidTx::Name(_))));
  }

  #[test]
  fn foreign_placeholders_and_empty_intervals_are_refused() {
    let mut other = TxDraft::new("x");
    other.entity("A");
    other.entity("A");
    let foreign = other.entity("A");
    let mut d = TxDraft::new("fleet");
    d.assert(foreign, "p", 1_i64);
    assert_eq!(
      d.mint(&w(), Hlc::new(1, 0)).unwrap_err(),
      InvalidTx::UnknownTemp(5)
    );
    let mut d = TxDraft::new("fleet");
    let a = d.entity("A");
    d.assert_during(a, "p", 1_i64, Interval::between(Timestamp(5), Timestamp(4)));
    assert!(matches!(
      d.mint(&w(), Hlc::new(1, 0)),
      Err(InvalidTx::EmptyInterval(_))
    ));
  }

  #[test]
  fn retractions_default_to_the_draft_start() {
    let id = Id::new(TxId::new(w(), Hlc::new(1, 0)), 1);
    let mut d = TxDraft::new("fleet").valid_from(Timestamp(50));
    d.retract(id.clone());
    d.retract_at(id.clone(), Timestamp(70));
    let (tx, _) = d.mint(&w(), Hlc::new(100, 0)).unwrap();
    assert_eq!(tx.retracts[0].at, Timestamp(50));
    assert_eq!(tx.retracts[1].at, Timestamp(70));
    assert_eq!(TxDraft::schema().space(), "schema");
  }

  #[test]
  fn receipts_resolve_placeholders() {
    let mut d = TxDraft::new("fleet");
    let a = d.entity(Kind::new("A").unwrap());
    let s = d.assert(
      a,
      Pred::new("p").unwrap(),
      Ref::Entity(Id::new(TxId::new(w(), Hlc::new(1, 0)), 1)),
    );
    let (tx, ids) = d.mint(&w(), Hlc::new(9, 0)).unwrap();
    let r = TxReceipt::new(tx.id.clone(), 1, ids);
    assert_eq!(r.recorded(), Hlc::new(9, 0));
    assert!(matches!(r.resolve(a), Ok(Ref::Entity(_))));
    assert!(matches!(r.resolve(s), Ok(Ref::Statement(_))));
    let mut big = TxDraft::new("x");
    for _ in 0..5 {
      big.entity("A");
    }
    let far = big.entity("A");
    assert_eq!(r.id(far), Err(InvalidTx::UnknownTemp(11)));
  }

  #[test]
  fn objects_and_nodes_convert() {
    let r = Ref::Entity(Id::new(TxId::new(w(), Hlc::new(1, 0)), 1));
    assert_eq!(Node::from(&r), Node::Ref(r.clone()));
    assert_eq!(
      DraftObject::from(&r),
      DraftObject::Node(Node::Ref(r.clone()))
    );
    assert_eq!(
      DraftObject::from(Node::Ref(r.clone())),
      DraftObject::Node(Node::Ref(r))
    );
    let p: Result<Pred, _> = (&String::from("p")).into_name();
    assert!(p.is_ok());
    let k: Result<Kind, _> = String::from("K").into_name();
    assert!(k.is_ok());
    let pk: Result<Pred, _> = (&Pred::new("q").unwrap()).into_name();
    assert!(pk.is_ok());
    let kk: Result<Kind, _> = (&Kind::new("K").unwrap()).into_name();
    assert!(kk.is_ok());
  }

  #[test]
  fn drafts_cross_the_wire_and_forged_counters_are_refused() {
    let mut d = TxDraft::new("fleet")
      .source("remote")
      .valid_from(Timestamp(5));
    let a = d.entity("Agent");
    let s = d.assert(a, "name", "x");
    d.assert(s, "confidence", 0.5);
    d.assert(a, "not a name!", "x");
    let json = serde_json::to_string(&d).unwrap();
    let back: TxDraft = serde_json::from_str(&json).unwrap();
    assert_eq!(back, d);
    // The name error crosses too, and fails the mint as it would have locally.
    assert!(matches!(
      back.mint(&w(), Hlc::new(9, 0)),
      Err(InvalidTx::Name(_))
    ));
    let mut forged: serde_json::Value = serde_json::to_value(TxDraft::new("fleet")).unwrap();
    forged["next"] = serde_json::json!(u32::MAX);
    let forged: TxDraft = serde_json::from_value(forged).unwrap();
    assert_eq!(
      forged.mint(&w(), Hlc::new(9, 0)),
      Err(InvalidTx::UnknownTemp(u32::MAX))
    );
    let receipt = TxReceipt::new(TxId::new(w(), Hlc::new(1, 0)), 3, vec![]);
    let back: TxReceipt = serde_json::from_str(&serde_json::to_string(&receipt).unwrap()).unwrap();
    assert_eq!(back, receipt);
  }
}
