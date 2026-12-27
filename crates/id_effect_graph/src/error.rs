//! The one error type of the graph ([`GraphError`]), split by what the caller does next.

use id_effect_events::EventStoreError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A name (writer id, space, predicate, kind) outside its alphabet.
#[derive(Clone, Debug, PartialEq, Eq, Hash, thiserror::Error)]
#[error("invalid {what} `{name}`")]
pub struct NameError {
  /// What was being named (`writer id`, `predicate`, ...).
  pub what: &'static str,
  /// The text refused.
  pub name: String,
}

/// What a [`NameError`] names, as `&'static str` (the wire carries it as text).
const NAMED: [&str; 6] = [
  "predicate",
  "kind",
  "space name",
  "space id",
  "writer id",
  "name",
];

impl Serialize for NameError {
  fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    (self.what, &self.name).serialize(s)
  }
}

impl<'de> Deserialize<'de> for NameError {
  fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
    let (what, name): (String, String) = Deserialize::deserialize(d)?;
    let what = NAMED
      .iter()
      .find(|w| **w == what)
      .copied()
      .unwrap_or("name");
    Ok(Self { what, name })
  }
}

/// A statement the schema refuses (ADR 0022 §2). Fix the statement or declare the schema.
#[derive(Clone, Debug, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum SchemaViolation {
  /// The predicate is not declared in any schema space.
  #[error("predicate `{predicate}` is not declared")]
  UnknownPredicate {
    /// The predicate.
    predicate: String,
  },
  /// The kind is not declared in any schema space.
  #[error("kind `{kind}` is not declared")]
  UnknownKind {
    /// The kind.
    kind: String,
  },
  /// The subject does not fit the predicate's domain.
  #[error("`{predicate}` expects a subject {expected}, found {found}")]
  Domain {
    /// The predicate.
    predicate: String,
    /// The domain, as declared (`kind:Agent`, `edge:waits_for`).
    expected: String,
    /// What the subject is.
    found: String,
  },
  /// The object does not fit the predicate's range.
  #[error("`{predicate}` expects an object {expected}, found {found}")]
  Range {
    /// The predicate.
    predicate: String,
    /// The range, as declared (`kind:PermissionRequest`, `value:str`).
    expected: String,
    /// What the object is.
    found: String,
  },
  /// A predicate of cardinality one would have two open statements on one subject. Retract
  /// the open one in the same transaction.
  #[error("`{predicate}` allows one open statement per subject; {subject} would have {count}")]
  Cardinality {
    /// The predicate.
    predicate: String,
    /// The subject.
    subject: String,
    /// The number of open statements the transaction would leave.
    count: usize,
  },
  /// A schema statement that does not declare a kind or predicate correctly.
  #[error("malformed schema declaration: {reason}")]
  Malformed {
    /// What is wrong.
    reason: String,
  },
}

/// A transaction or merge that is malformed, independent of the schema.
#[derive(Clone, Debug, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidTx {
  /// A name in the draft is outside its alphabet.
  #[error(transparent)]
  Name(#[from] NameError),
  /// The draft names a placeholder it did not create.
  #[error("placeholder {0} was not created by this draft")]
  UnknownTemp(u32),
  /// A placeholder for a statement used where an entity is needed, or the other way round.
  #[error("placeholder {0} is used as the wrong kind of reference")]
  TempKind(u32),
  /// A reference to an entity or statement the graph does not hold.
  #[error("unknown {0}")]
  UnknownRef(String),
  /// A retraction of a statement the graph does not hold.
  #[error("cannot retract unknown statement {0}")]
  UnknownStatement(String),
  /// A retraction of a statement in another space (only a space's writer ends its statements).
  #[error("statement {statement} belongs to space {space}, not {tx_space}")]
  ForeignStatement {
    /// The statement.
    statement: String,
    /// Its space.
    space: String,
    /// The transaction's space.
    tx_space: String,
  },
  /// A retraction of a statement that is already retracted.
  #[error("statement {0} is already retracted")]
  AlreadyRetracted(String),
  /// A statement whose valid time ends before it starts.
  #[error("statement {0} ends before it starts")]
  EmptyInterval(String),
  /// A transaction for a space its writer does not own (single writer per space).
  #[error("writer {writer} cannot write space {space}")]
  NotOwner {
    /// The writer.
    writer: String,
    /// The space.
    space: String,
  },
  /// A merged transaction whose statements do not belong to it (wrong id, space or duplicate).
  #[error("transaction {tx} is inconsistent: {reason}")]
  Inconsistent {
    /// The transaction.
    tx: String,
    /// What is wrong.
    reason: String,
  },
  /// A merged transaction with the id of a different one already held.
  #[error("transaction {0} differs from the one already held with that id")]
  Divergent(String),
  /// A reserved `sys:` name outside a schema space, or a non-schema statement in one.
  #[error("`{0}` is reserved for schema spaces")]
  Reserved(String),
  /// A watch cursor past the log's head (from another graph, or a store that lost its tail).
  #[error("cursor {cursor} is past the head {head}")]
  CursorAhead {
    /// The cursor.
    cursor: u64,
    /// The head.
    head: u64,
  },
}

/// A query the engine cannot plan.
#[derive(Clone, Debug, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum QueryError {
  /// A name in the query is outside its alphabet.
  #[error(transparent)]
  Name(#[from] NameError),
  /// A body atom names a relation no rule defines.
  #[error("relation `{0}` has no rule")]
  UnknownRelation(String),
  /// A relation used with two arities.
  #[error("relation `{relation}` has arity {expected}, used with {found}")]
  Arity {
    /// The relation.
    relation: String,
    /// Its arity (from its first rule).
    expected: usize,
    /// The arity found.
    found: usize,
  },
  /// A variable that no positive atom binds (in a head, a negation or a comparison).
  #[error("variable `{var}` in {place} is not bound by a positive atom")]
  Unsafe {
    /// The variable.
    var: String,
    /// Where it occurs.
    place: String,
  },
  /// Negation or aggregation inside a recursive cycle (not stratifiable).
  #[error("relation `{0}` depends on itself through negation or an aggregate")]
  Unstratifiable(String),
  /// An aggregate the values cannot feed (sum of text, ...).
  #[error("aggregate {aggregate} cannot use {found}")]
  Aggregate {
    /// The aggregate.
    aggregate: String,
    /// The value found.
    found: String,
  },
  /// A query with nothing to find.
  #[error("a query needs at least one atom")]
  Empty,
}

/// Every failure of the graph, one variant per caller response.
///
/// Non-exhaustive: match it with a wildcard arm.
#[derive(Clone, Debug, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum GraphError {
  /// The schema refused a statement: fix the data or declare the schema.
  #[error("schema: {0}")]
  Schema(#[from] SchemaViolation),
  /// The transaction or merge is malformed: a bug in the caller, do not retry.
  #[error("invalid transaction: {0}")]
  Invalid(#[from] InvalidTx),
  /// The query cannot be planned: fix the query.
  #[error("query: {0}")]
  Query(#[from] QueryError),
  /// Another process appended to the same journal: reopen the graph (one process per journal).
  #[error("journal moved from {expected} to {found}: another process writes this journal")]
  Conflict {
    /// The head this graph expected.
    expected: u64,
    /// The head found.
    found: u64,
  },
  /// The journal or snapshot store failed: retry later, or stop.
  #[error("journal: {0}")]
  Journal(String),
  /// The caller may not write this space (capability scope).
  #[error("{writer} may not write space {space}")]
  Forbidden {
    /// The writer.
    writer: String,
    /// The space.
    space: String,
  },
}

impl From<EventStoreError> for GraphError {
  fn from(e: EventStoreError) -> Self {
    match e {
      EventStoreError::VersionConflict {
        expected, actual, ..
      } => Self::Conflict {
        expected,
        found: actual,
      },
      other => Self::Journal(other.to_string()),
    }
  }
}

impl From<NameError> for GraphError {
  fn from(e: NameError) -> Self {
    Self::Invalid(InvalidTx::Name(e))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn journal_errors_map_by_caller_response() {
    let conflict = EventStoreError::VersionConflict {
      stream_id: "g".into(),
      expected: 2,
      actual: 3,
    };
    assert_eq!(
      GraphError::from(conflict),
      GraphError::Conflict {
        expected: 2,
        found: 3
      }
    );
    assert_eq!(
      GraphError::from(EventStoreError::Io("disk".into())).to_string(),
      "journal: io error: disk"
    );
  }

  #[test]
  fn messages_name_the_problem() {
    let name = NameError {
      what: "predicate",
      name: "a b".into(),
    };
    assert_eq!(
      GraphError::from(name.clone()).to_string(),
      "invalid transaction: invalid predicate `a b`"
    );
    assert_eq!(
      GraphError::from(QueryError::from(name)).to_string(),
      "query: invalid predicate `a b`"
    );
    let card = SchemaViolation::Cardinality {
      predicate: "status".into(),
      subject: "entity h@1.0#1".into(),
      count: 2,
    };
    assert_eq!(
      GraphError::from(card).to_string(),
      "schema: `status` allows one open statement per subject; entity h@1.0#1 would have 2"
    );
    assert_eq!(
      GraphError::Conflict {
        expected: 1,
        found: 2
      }
      .to_string(),
      "journal moved from 1 to 2: another process writes this journal"
    );
    assert_eq!(
      GraphError::Forbidden {
        writer: "a".into(),
        space: "b/x".into()
      }
      .to_string(),
      "a may not write space b/x"
    );
  }
}
