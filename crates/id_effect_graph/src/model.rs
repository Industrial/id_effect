//! The data model (ADR 0022 §1): spaces, predicates, kinds, values, statements and transactions.
//!
//! ```text
//! Entity    { id: Id, kind: Kind }                       // the statement (id, sys:kind, kind)
//! Statement { id, subject: Ref, predicate: Pred, object: Ref | Value, space: SpaceId, valid: Interval }
//! Tx        { id: TxId (writer, recorded), space, source: Value, asserts, retracts }
//! ```
//!
//! Every value here is plain data; nothing does I/O.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::NameError;
use crate::id::{Hlc, Id, TxId, WriterId, check_name};

/// The name of the spaces that hold schema statements (ADR 0022 §2): every writer may declare
/// kinds and predicates in its own `schema` space.
pub const SCHEMA_SPACE: &str = "schema";

/// A named graph with exactly one writer, its owner (ADR 0022 §1, RDF named graphs).
///
/// The owner is part of the identity, so two writers can never share a space and merging two
/// stores needs no conflict resolution. Text form: `owner/name`.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpaceId {
  owner: WriterId,
  name: Arc<str>,
}

impl SpaceId {
  /// The space `name` written by `owner`. Names use the writer-id alphabet.
  ///
  /// # Errors
  ///
  /// [`NameError`] when `name` is not a valid space name.
  pub fn new(owner: WriterId, name: impl AsRef<str>) -> Result<Self, NameError> {
    let name = name.as_ref();
    check_name("space name", name, b"._-")?;
    Ok(Self {
      owner,
      name: Arc::from(name),
    })
  }

  /// `owner`'s schema space ([`SCHEMA_SPACE`]).
  pub fn schema(owner: WriterId) -> Self {
    Self {
      owner,
      name: Arc::from(SCHEMA_SPACE),
    }
  }

  /// The single writer of the space.
  pub fn owner(&self) -> &WriterId {
    &self.owner
  }

  /// The space's name within its owner.
  pub fn name(&self) -> &str {
    &self.name
  }

  /// Whether this is a schema space.
  pub fn is_schema(&self) -> bool {
    &*self.name == SCHEMA_SPACE
  }
}

impl fmt::Debug for SpaceId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "SpaceId({self})")
  }
}

impl fmt::Display for SpaceId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}/{}", self.owner, self.name)
  }
}

impl FromStr for SpaceId {
  type Err = NameError;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    let err = || NameError {
      what: "space id",
      name: s.to_owned(),
    };
    let (owner, name) = s.split_once('/').ok_or_else(err)?;
    Self::new(WriterId::new(owner).map_err(|_| err())?, name).map_err(|_| err())
  }
}

impl Serialize for SpaceId {
  fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(self)
  }
}

impl<'de> Deserialize<'de> for SpaceId {
  fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
    let text = String::deserialize(d)?;
    text.parse().map_err(serde::de::Error::custom)
  }
}

macro_rules! name_type {
  ($(#[$doc:meta])* $ty:ident, $what:literal) => {
    $(#[$doc])*
    #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct $ty(Arc<str>);

    impl $ty {
      /// Validates `name`: 1 to [`MAX_NAME_LEN`](crate::MAX_NAME_LEN) bytes of ASCII letters,
      /// digits, `_`, `.`, `-` and `:`. The `sys:` prefix is reserved for the built-in schema.
      ///
      /// # Errors
      ///
      /// [`NameError`] when `name` is outside the alphabet.
      pub fn new(name: impl AsRef<str>) -> Result<Self, NameError> {
        let name = name.as_ref();
        check_name($what, name, b"_.-:")?;
        Ok(Self(Arc::from(name)))
      }

      /// A built-in name (`sys:` prefix), known valid.
      pub(crate) fn builtin(name: &'static str) -> Self {
        Self(Arc::from(name))
      }

      /// The name as text.
      pub fn as_str(&self) -> &str {
        &self.0
      }

      /// Whether the name is reserved for the built-in schema (`sys:` prefix).
      pub fn is_reserved(&self) -> bool {
        self.0.starts_with("sys:")
      }
    }

    impl fmt::Debug for $ty {
      fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", stringify!($ty), self.0)
      }
    }

    impl fmt::Display for $ty {
      fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
      }
    }

    impl FromStr for $ty {
      type Err = NameError;

      fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
      }
    }

    impl Serialize for $ty {
      fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
      }
    }

    impl<'de> Deserialize<'de> for $ty {
      fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Self::new(text).map_err(serde::de::Error::custom)
      }
    }
  };
}

name_type!(
  /// A predicate: the name of a relation between a subject and an object (`waits_for`).
  Pred,
  "predicate"
);
name_type!(
  /// The kind of an entity (`Agent`), declared in a schema space.
  Kind,
  "kind"
);

/// What a statement is about: an entity, or another statement (RDF 1.2 triple terms), so that
/// properties of an edge and claims about an edge are ordinary statements.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ref {
  /// An entity.
  Entity(Id),
  /// A statement.
  Statement(Id),
}

impl Ref {
  /// The referenced id.
  pub fn id(&self) -> &Id {
    match self {
      Self::Entity(id) | Self::Statement(id) => id,
    }
  }
}

impl fmt::Display for Ref {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Entity(id) => write!(f, "entity {id}"),
      Self::Statement(id) => write!(f, "statement {id}"),
    }
  }
}

/// A point in valid time: milliseconds since the Unix epoch (UTC).
#[derive(
  Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct Timestamp(pub i64);

impl Timestamp {
  /// The earliest point.
  pub const MIN: Self = Self(i64::MIN);
  /// The latest point.
  pub const MAX: Self = Self(i64::MAX);

  /// Milliseconds since the Unix epoch.
  pub const fn millis(self) -> i64 {
    self.0
  }

  /// The valid time of a record-time reading (its wall clock).
  pub fn of_hlc(hlc: Hlc) -> Self {
    Self(i64::try_from(hlc.wall).unwrap_or(i64::MAX))
  }
}

/// A float that is totally ordered and hashable (by [`f64::total_cmp`] and its bits), so it can
/// sit in indexes and rows.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct F64(pub f64);

impl PartialEq for F64 {
  fn eq(&self, other: &Self) -> bool {
    self.0.total_cmp(&other.0) == Ordering::Equal
  }
}

impl Eq for F64 {}

impl PartialOrd for F64 {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for F64 {
  fn cmp(&self, other: &Self) -> Ordering {
    self.0.total_cmp(&other.0)
  }
}

impl Hash for F64 {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.0.to_bits().hash(state);
  }
}

/// A literal object of a statement.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
  /// A boolean.
  Bool(bool),
  /// A signed integer.
  Int(i64),
  /// A float (totally ordered).
  Float(F64),
  /// Text.
  Str(String),
  /// A point in time.
  Time(Timestamp),
}

impl Value {
  /// The value's type.
  pub fn value_type(&self) -> ValueType {
    match self {
      Self::Bool(_) => ValueType::Bool,
      Self::Int(_) => ValueType::Int,
      Self::Float(_) => ValueType::Float,
      Self::Str(_) => ValueType::Str,
      Self::Time(_) => ValueType::Time,
    }
  }

  /// The text of a [`Value::Str`].
  pub fn as_str(&self) -> Option<&str> {
    match self {
      Self::Str(s) => Some(s),
      _ => None,
    }
  }

  /// The integer of a [`Value::Int`].
  pub fn as_int(&self) -> Option<i64> {
    match self {
      Self::Int(n) => Some(*n),
      _ => None,
    }
  }
}

impl fmt::Display for Value {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Bool(b) => write!(f, "{b}"),
      Self::Int(n) => write!(f, "{n}"),
      Self::Float(x) => write!(f, "{}", x.0),
      Self::Str(s) => write!(f, "{s:?}"),
      Self::Time(t) => write!(f, "@{}", t.0),
    }
  }
}

impl From<bool> for Value {
  fn from(b: bool) -> Self {
    Self::Bool(b)
  }
}

impl From<i64> for Value {
  fn from(n: i64) -> Self {
    Self::Int(n)
  }
}

impl From<i32> for Value {
  fn from(n: i32) -> Self {
    Self::Int(i64::from(n))
  }
}

impl From<f64> for Value {
  fn from(x: f64) -> Self {
    Self::Float(F64(x))
  }
}

impl From<&str> for Value {
  fn from(s: &str) -> Self {
    Self::Str(s.to_owned())
  }
}

impl From<String> for Value {
  fn from(s: String) -> Self {
    Self::Str(s)
  }
}

impl From<Timestamp> for Value {
  fn from(t: Timestamp) -> Self {
    Self::Time(t)
  }
}

/// The type of a [`Value`] (the range of a value predicate).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
  /// [`Value::Bool`].
  Bool,
  /// [`Value::Int`].
  Int,
  /// [`Value::Float`].
  Float,
  /// [`Value::Str`].
  Str,
  /// [`Value::Time`].
  Time,
}

impl ValueType {
  /// The type's name in schema statements (`bool`, `int`, `float`, `str`, `time`).
  pub fn name(self) -> &'static str {
    match self {
      Self::Bool => "bool",
      Self::Int => "int",
      Self::Float => "float",
      Self::Str => "str",
      Self::Time => "time",
    }
  }

  /// The type named `name` ([`name`](Self::name)).
  pub fn from_name(name: &str) -> Option<Self> {
    Some(match name {
      "bool" => Self::Bool,
      "int" => Self::Int,
      "float" => Self::Float,
      "str" => Self::Str,
      "time" => Self::Time,
      _ => return None,
    })
  }
}

/// The object of a statement: a reference or a literal.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Object {
  /// An entity or a statement.
  Ref(Ref),
  /// A literal.
  Value(Value),
}

impl From<Ref> for Object {
  fn from(r: Ref) -> Self {
    Self::Ref(r)
  }
}

impl From<Value> for Object {
  fn from(v: Value) -> Self {
    Self::Value(v)
  }
}

/// When a statement is true, as its writer says: from `from` (inclusive) until `to` (exclusive;
/// `None`: open).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Interval {
  /// Start (inclusive).
  pub from: Timestamp,
  /// End (exclusive); `None` while the statement holds.
  pub to: Option<Timestamp>,
}

impl Interval {
  /// Open from `from`.
  pub const fn from(from: Timestamp) -> Self {
    Self { from, to: None }
  }

  /// From `from` until `to`.
  pub const fn between(from: Timestamp, to: Timestamp) -> Self {
    Self { from, to: Some(to) }
  }

  /// Whether `t` lies inside.
  pub fn contains(&self, t: Timestamp) -> bool {
    self.from <= t && self.to.is_none_or(|to| t < to)
  }
}

/// A statement: `subject predicate object`, with its own identity, its space and its valid time.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Statement {
  /// The statement's identity (a [`Ref::Statement`] names it).
  pub id: Id,
  /// What it is about.
  pub subject: Ref,
  /// The relation.
  pub predicate: Pred,
  /// The other end.
  pub object: Object,
  /// The space it belongs to (its transaction's).
  pub space: SpaceId,
  /// When it is true.
  pub valid: Interval,
}

/// The end of a statement's valid time, stated by a later transaction. Nothing is deleted.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Retraction {
  /// The statement that stops being true.
  pub statement: Id,
  /// When it stops (valid time).
  pub at: Timestamp,
}

/// An immutable transaction: one writer, one space, one record time.
///
/// Writer and record time are the parts of [`Tx::id`]; source is stated once per transaction.
/// The store is a grow-only set of transactions, so merging two stores is a set union.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Tx {
  /// Identity: writer and record time.
  pub id: TxId,
  /// The one space it writes (owned by the writer).
  pub space: SpaceId,
  /// Where the facts came from (free-form: a feed name, a command, a file).
  pub source: Value,
  /// Statements it asserts (their ids are minted by this transaction).
  pub asserts: Vec<Statement>,
  /// Statements it ends.
  pub retracts: Vec<Retraction>,
}

impl Tx {
  /// The writer.
  pub fn writer(&self) -> &WriterId {
    self.id.writer()
  }

  /// The record time.
  pub fn recorded(&self) -> Hlc {
    self.id.hlc()
  }
}

/// An entity as seen in a view: its id and kind (the object of its `sys:kind` statement).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entity {
  /// The entity.
  pub id: Id,
  /// Its kind.
  pub kind: Kind,
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::collections::hash_map::DefaultHasher;

  fn w(s: &str) -> WriterId {
    WriterId::new(s).unwrap()
  }

  #[test]
  fn spaces_carry_their_owner() {
    let s = SpaceId::new(w("h1"), "fleet").unwrap();
    assert_eq!(s.to_string(), "h1/fleet");
    assert_eq!(s.owner(), &w("h1"));
    assert_eq!(s.name(), "fleet");
    assert!(!s.is_schema());
    assert!(SpaceId::schema(w("h1")).is_schema());
    assert_eq!("h1/fleet".parse::<SpaceId>().unwrap(), s);
    for bad in ["h1", "h1/", "/x", "h 1/x", "h1/a/b"] {
      assert!(bad.parse::<SpaceId>().is_err(), "{bad}");
    }
    assert_eq!(format!("{s:?}"), "SpaceId(h1/fleet)");
  }

  #[test]
  fn names_are_validated_and_sys_is_reserved() {
    let p = Pred::new("waits_for").unwrap();
    assert!(!p.is_reserved());
    assert!(Pred::new("sys:kind").unwrap().is_reserved());
    assert!(Pred::new("waits for").is_err());
    assert!(Kind::new("").is_err());
    assert_eq!("Agent".parse::<Kind>().unwrap().as_str(), "Agent");
    assert_eq!(format!("{p:?} {p}"), "Pred(waits_for) waits_for");
    let json = serde_json::to_string(&p).unwrap();
    assert_eq!(serde_json::from_str::<Pred>(&json).unwrap(), p);
    assert!(serde_json::from_str::<Pred>("\"a b\"").is_err());
  }

  #[test]
  fn floats_are_totally_ordered_and_hash_by_bits() {
    let hash = |x: F64| {
      let mut h = DefaultHasher::new();
      x.hash(&mut h);
      h.finish()
    };
    assert_eq!(F64(f64::NAN), F64(f64::NAN));
    assert!(F64(1.0) < F64(2.0));
    assert_eq!(F64(1.0).partial_cmp(&F64(1.0)), Some(Ordering::Equal));
    assert_eq!(hash(F64(1.5)), hash(F64(1.5)));
  }

  #[test]
  fn values_convert_and_print() {
    assert_eq!(Value::from(true).value_type(), ValueType::Bool);
    assert_eq!(Value::from(3_i32), Value::Int(3));
    assert_eq!(Value::from(3_i64).as_int(), Some(3));
    assert_eq!(Value::from(1.5).value_type(), ValueType::Float);
    assert_eq!(Value::from("a").as_str(), Some("a"));
    assert_eq!(Value::from(String::from("b")).as_int(), None);
    assert_eq!(Value::from(Timestamp(5)).value_type(), ValueType::Time);
    assert_eq!(Value::Int(1).as_str(), None);
    let shown: Vec<String> = [
      Value::Bool(false),
      Value::Int(-2),
      Value::from(0.5),
      Value::from("x"),
      Value::Time(Timestamp(9)),
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    assert_eq!(shown, ["false", "-2", "0.5", "\"x\"", "@9"]);
    for t in [
      ValueType::Bool,
      ValueType::Int,
      ValueType::Float,
      ValueType::Str,
      ValueType::Time,
    ] {
      assert_eq!(ValueType::from_name(t.name()), Some(t));
    }
    assert_eq!(ValueType::from_name("blob"), None);
  }

  #[test]
  fn intervals_are_half_open() {
    let i = Interval::between(Timestamp(10), Timestamp(20));
    assert!(i.contains(Timestamp(10)));
    assert!(i.contains(Timestamp(19)));
    assert!(!i.contains(Timestamp(20)));
    assert!(!i.contains(Timestamp(9)));
    assert!(Interval::from(Timestamp(0)).contains(Timestamp::MAX));
    assert_eq!(Timestamp::of_hlc(Hlc::new(42, 1)).millis(), 42);
    assert_eq!(Timestamp::of_hlc(Hlc::MAX), Timestamp::MAX);
  }

  #[test]
  fn refs_name_their_id() {
    let id = Id::new(TxId::new(w("h"), Hlc::new(1, 0)), 1);
    assert_eq!(Ref::Entity(id.clone()).id(), &id);
    assert_eq!(Ref::Statement(id.clone()).to_string(), "statement h@1.0#1");
    assert_eq!(Ref::Entity(id).to_string(), "entity h@1.0#1");
  }
}
