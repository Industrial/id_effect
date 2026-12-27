//! Identities minted without coordination: writers, hybrid logical clocks, transaction and
//! statement ids (ADR 0022 §1, "Ids without coordination").
//!
//! An [`Id`] is `(writer, HLC, counter)`: the [`TxId`] of the transaction that minted it (its
//! writer and record time) and its counter inside that transaction. Two writers never mint the
//! same id, and one writer never mints the same HLC twice, so ids need no central allocator.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::NameError;

/// Longest writer id or name, in bytes.
pub const MAX_NAME_LEN: usize = 128;

/// Checks `s` against the name alphabet: 1 to [`MAX_NAME_LEN`] bytes of ASCII letters, digits and
/// `extra`. Names are pasted into N-Quads IRIs unescaped, so the alphabet is closed.
pub(crate) fn check_name(what: &'static str, s: &str, extra: &[u8]) -> Result<(), NameError> {
  if s.is_empty() || s.len() > MAX_NAME_LEN {
    return Err(NameError {
      what,
      name: s.to_owned(),
    });
  }
  if s
    .bytes()
    .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
  {
    Ok(())
  } else {
    Err(NameError {
      what,
      name: s.to_owned(),
    })
  }
}

/// The principal that writes a space: one writer per space (ADR 0022 §1).
///
/// 1 to [`MAX_NAME_LEN`] bytes of ASCII letters, digits, `.`, `_` and `-`.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WriterId(Arc<str>);

impl WriterId {
  /// The writer of the built-in system names (never a real writer).
  pub const SYSTEM: &'static str = "system";

  /// Validates `id` as a writer id.
  ///
  /// # Errors
  ///
  /// [`NameError`] when `id` is empty, too long or has a character outside the alphabet.
  pub fn new(id: impl AsRef<str>) -> Result<Self, NameError> {
    let id = id.as_ref();
    check_name("writer id", id, b"._-")?;
    Ok(Self(Arc::from(id)))
  }

  /// The id as text.
  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl fmt::Debug for WriterId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "WriterId({})", self.0)
  }
}

impl fmt::Display for WriterId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.0)
  }
}

impl FromStr for WriterId {
  type Err = NameError;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    Self::new(s)
  }
}

/// A hybrid logical clock reading: wall-clock milliseconds since the Unix epoch, and a logical
/// counter that orders readings within one millisecond (and past a clock that went backwards).
///
/// Ordered by `(wall, logical)`.
#[derive(
  Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct Hlc {
  /// Milliseconds since the Unix epoch.
  pub wall: u64,
  /// Orders readings that share `wall`.
  pub logical: u32,
}

impl Hlc {
  /// The reading `(wall, logical)`.
  pub const fn new(wall: u64, logical: u32) -> Self {
    Self { wall, logical }
  }

  /// The reading after `self` at wall-clock time `now_ms`: `now_ms` if the wall clock moved
  /// past `self`, otherwise `self` with the next logical count (so readings strictly increase
  /// even when the wall clock stalls or goes backwards).
  #[must_use]
  pub fn tick(self, now_ms: u64) -> Self {
    if now_ms > self.wall {
      Self::new(now_ms, 0)
    } else {
      Self::new(self.wall, self.logical.saturating_add(1))
    }
  }

  /// The later of `self` and `other` (a clock observing another writer's reading).
  #[must_use]
  pub fn observe(self, other: Self) -> Self {
    self.max(other)
  }

  /// The greatest reading (a bound that includes everything recorded).
  pub const MAX: Self = Self::new(u64::MAX, u32::MAX);
}

impl fmt::Display for Hlc {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}.{}", self.wall, self.logical)
  }
}

impl FromStr for Hlc {
  type Err = IdParseError;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    let err = || IdParseError(s.to_owned());
    let (wall, logical) = s.split_once('.').ok_or_else(err)?;
    Ok(Self::new(
      wall.parse().map_err(|_| err())?,
      logical.parse().map_err(|_| err())?,
    ))
  }
}

/// A transaction's identity: its writer and its record time.
///
/// Ordered by record time, then writer, so the order is the same on every host.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TxId {
  writer: WriterId,
  hlc: Hlc,
}

impl TxId {
  /// The transaction `writer` recorded at `hlc`.
  pub fn new(writer: WriterId, hlc: Hlc) -> Self {
    Self { writer, hlc }
  }

  /// The writer.
  pub fn writer(&self) -> &WriterId {
    &self.writer
  }

  /// The record time.
  pub fn hlc(&self) -> Hlc {
    self.hlc
  }
}

impl PartialOrd for TxId {
  fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for TxId {
  fn cmp(&self, other: &Self) -> std::cmp::Ordering {
    self
      .hlc
      .cmp(&other.hlc)
      .then_with(|| self.writer.cmp(&other.writer))
  }
}

impl fmt::Debug for TxId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "TxId({self})")
  }
}

/// `writer@wall.logical`.
impl fmt::Display for TxId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}@{}", self.writer, self.hlc)
  }
}

impl FromStr for TxId {
  type Err = IdParseError;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    let err = || IdParseError(s.to_owned());
    let (writer, hlc) = s.split_once('@').ok_or_else(err)?;
    Ok(Self::new(
      WriterId::new(writer).map_err(|_| err())?,
      hlc.parse().map_err(|_| err())?,
    ))
  }
}

/// The identity of an entity or a statement: the transaction that minted it and its counter
/// inside that transaction (`(writer, HLC, counter)`).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id {
  tx: TxId,
  n: u32,
}

impl Id {
  /// The `n`th id minted by transaction `tx`.
  pub fn new(tx: TxId, n: u32) -> Self {
    Self { tx, n }
  }

  /// The transaction that minted the id.
  pub fn tx(&self) -> &TxId {
    &self.tx
  }

  /// The writer that minted the id.
  pub fn writer(&self) -> &WriterId {
    &self.tx.writer
  }

  /// The id's counter within its transaction.
  pub fn counter(&self) -> u32 {
    self.n
  }
}

impl fmt::Debug for Id {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "Id({self})")
  }
}

/// `writer@wall.logical#counter`.
impl fmt::Display for Id {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}#{}", self.tx, self.n)
  }
}

impl FromStr for Id {
  type Err = IdParseError;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    let err = || IdParseError(s.to_owned());
    let (tx, n) = s.rsplit_once('#').ok_or_else(err)?;
    Ok(Self::new(tx.parse()?, n.parse().map_err(|_| err())?))
  }
}

/// Text that is not an id of the expected shape.
#[derive(Clone, Debug, PartialEq, Eq, Hash, thiserror::Error)]
#[error("`{0}` is not a graph id")]
pub struct IdParseError(pub String);

/// Serializes as its `Display` text, deserializes with `FromStr` (compact journal lines).
macro_rules! serde_as_text {
  ($ty:ty) => {
    impl Serialize for $ty {
      fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
      }
    }

    impl<'de> Deserialize<'de> for $ty {
      fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map_err(serde::de::Error::custom)
      }
    }
  };
}

serde_as_text!(WriterId);
serde_as_text!(TxId);
serde_as_text!(Id);

#[cfg(test)]
mod tests {
  use super::*;

  fn w(s: &str) -> WriterId {
    WriterId::new(s).unwrap()
  }

  #[test]
  fn writer_ids_are_validated() {
    assert_eq!(w("host-1.agent_2").as_str(), "host-1.agent_2");
    for bad in ["", "a b", "a/b", "a@b", "ü", &"x".repeat(MAX_NAME_LEN + 1)] {
      let err = WriterId::new(bad).unwrap_err();
      assert_eq!(err.what, "writer id");
    }
    assert_eq!("ok".parse::<WriterId>().unwrap(), w("ok"));
    assert_eq!(format!("{:?}", w("ok")), "WriterId(ok)");
  }

  #[test]
  fn hlc_ticks_forward_even_when_the_wall_clock_stalls() {
    let a = Hlc::new(10, 0);
    assert_eq!(a.tick(20), Hlc::new(20, 0));
    assert_eq!(a.tick(10), Hlc::new(10, 1));
    assert_eq!(a.tick(5), Hlc::new(10, 1));
    assert_eq!(Hlc::new(1, u32::MAX).tick(0), Hlc::new(1, u32::MAX));
    assert_eq!(a.observe(Hlc::new(12, 3)), Hlc::new(12, 3));
    assert_eq!(Hlc::new(12, 3).observe(a), Hlc::new(12, 3));
    assert!(Hlc::new(1, 9) < Hlc::new(2, 0));
  }

  #[test]
  fn ids_round_trip_through_text_and_json() {
    let tx = TxId::new(w("h1"), Hlc::new(1700, 2));
    let id = Id::new(tx.clone(), 7);
    assert_eq!(id.to_string(), "h1@1700.2#7");
    assert_eq!(id.to_string().parse::<Id>().unwrap(), id);
    assert_eq!(tx.to_string().parse::<TxId>().unwrap(), tx);
    assert_eq!(id.writer(), &w("h1"));
    assert_eq!(id.tx(), &tx);
    assert_eq!(id.counter(), 7);
    let json = serde_json::to_string(&id).unwrap();
    assert_eq!(json, "\"h1@1700.2#7\"");
    assert_eq!(serde_json::from_str::<Id>(&json).unwrap(), id);
    assert!(serde_json::from_str::<Id>("\"nope\"").is_err());
    assert_eq!(format!("{id:?}"), "Id(h1@1700.2#7)");
    assert_eq!(format!("{tx:?}"), "TxId(h1@1700.2)");
  }

  #[test]
  fn malformed_ids_are_refused() {
    for bad in [
      "",
      "h1",
      "h1@1",
      "h1@x.1",
      "h1@1.x",
      "@1.1",
      "h1@1.1#x",
      "h 1@1.1#1",
    ] {
      assert!(bad.parse::<Id>().is_err(), "{bad}");
    }
    assert!("1".parse::<Hlc>().is_err());
    assert_eq!(
      "x".parse::<TxId>().unwrap_err().to_string(),
      "`x` is not a graph id"
    );
  }

  #[test]
  fn tx_ids_order_by_record_time_then_writer() {
    let a = TxId::new(w("b"), Hlc::new(1, 0));
    let b = TxId::new(w("a"), Hlc::new(2, 0));
    let c = TxId::new(w("b"), Hlc::new(2, 0));
    assert!(a < b && b < c);
    assert_eq!(a.partial_cmp(&b), Some(std::cmp::Ordering::Less));
  }
}
