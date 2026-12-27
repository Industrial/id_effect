//! Kinds are schema, and schema is statements (ADR 0022 §2).
//!
//! A kind or predicate is declared by an entity in a schema space (`<writer>/schema`):
//!
//! ```text
//! (k, sys:kind, "sys:Kind")       (k, sys:name, "Agent")
//! (p, sys:kind, "sys:Predicate")  (p, sys:name, "waits_for")
//! (p, sys:domain, "kind:Agent")   (p, sys:range, "kind:PermissionRequest")
//! (p, sys:cardinality, "one")
//! ```
//!
//! Adding a kind is a transaction, not a migration. The schema in force is every open
//! declaration in every schema space; when two declare the same name, the later transaction
//! wins. [`TxDraft::declare_kind`] and [`TxDraft::declare_predicate`] write these statements.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::draft::{IntoName, Temp, TxDraft};
use crate::error::{NameError, SchemaViolation};
use crate::id::{Id, TxId};
use crate::model::{Kind, Object, Pred, Ref, Statement, Value, ValueType};

/// An entity's kind (every entity has exactly one open `sys:kind` statement).
pub const SYS_KIND: &str = "sys:kind";
/// A declaration's name.
pub const SYS_NAME: &str = "sys:name";
/// A predicate's domain.
pub const SYS_DOMAIN: &str = "sys:domain";
/// A predicate's range.
pub const SYS_RANGE: &str = "sys:range";
/// A predicate's cardinality.
pub const SYS_CARDINALITY: &str = "sys:cardinality";
/// The kind of kind declarations.
pub const SYS_KIND_DECL: &str = "sys:Kind";
/// The kind of predicate declarations.
pub const SYS_PREDICATE_DECL: &str = "sys:Predicate";

/// What a predicate's subject must be.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Domain {
  /// Anything.
  Any,
  /// An entity of this kind.
  Kind(Kind),
  /// A statement with this predicate (a property of an edge).
  Edge(Pred),
}

/// What a predicate's object must be.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Range {
  /// Anything.
  Any,
  /// An entity of this kind.
  Kind(Kind),
  /// A statement with this predicate.
  Edge(Pred),
  /// A literal of this type.
  Value(ValueType),
}

/// How many open statements a predicate allows per subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cardinality {
  /// At most one open at a time (retract the old one in the transaction that asserts the new).
  One,
  /// Any number.
  Many,
}

impl fmt::Display for Domain {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Any => f.write_str("any"),
      Self::Kind(k) => write!(f, "kind:{k}"),
      Self::Edge(p) => write!(f, "edge:{p}"),
    }
  }
}

impl fmt::Display for Range {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Any => f.write_str("any"),
      Self::Kind(k) => write!(f, "kind:{k}"),
      Self::Edge(p) => write!(f, "edge:{p}"),
      Self::Value(t) => write!(f, "value:{}", t.name()),
    }
  }
}

impl Domain {
  fn parse(text: &str) -> Option<Self> {
    if text == "any" {
      return Some(Self::Any);
    }
    let (tag, name) = text.split_once(':')?;
    match tag {
      "kind" => Kind::new(name).ok().map(Self::Kind),
      "edge" => Pred::new(name).ok().map(Self::Edge),
      _ => None,
    }
  }
}

impl Range {
  fn parse(text: &str) -> Option<Self> {
    if let Some(t) = text.strip_prefix("value:") {
      return ValueType::from_name(t).map(Self::Value);
    }
    Some(match Domain::parse(text)? {
      Domain::Any => Self::Any,
      Domain::Kind(k) => Self::Kind(k),
      Domain::Edge(p) => Self::Edge(p),
    })
  }
}

impl Cardinality {
  fn name(self) -> &'static str {
    match self {
      Self::One => "one",
      Self::Many => "many",
    }
  }
}

/// A predicate declaration (builder): name, domain, range, cardinality.
///
/// ```
/// use id_effect_graph::{PredDecl, TxDraft, ValueType};
///
/// let mut schema = TxDraft::schema();
/// schema.declare_kind("Agent");
/// schema.declare_kind("PermissionRequest");
/// schema.declare_predicate(
///   PredDecl::new("waits_for").subject_kind("Agent").object_kind("PermissionRequest").one(),
/// );
/// schema.declare_predicate(PredDecl::new("command").subject_edge("waits_for").value(ValueType::Str));
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredDecl {
  name: Pred,
  domain: Domain,
  range: Range,
  cardinality: Cardinality,
  error: Option<NameError>,
}

impl PredDecl {
  /// `name`: any subject, any object, many per subject.
  pub fn new(name: impl IntoName<Pred>) -> Self {
    let mut error = None;
    let name = name.into_name().unwrap_or_else(|e| {
      error = Some(e);
      Pred::builtin("sys:invalid")
    });
    Self {
      name,
      domain: Domain::Any,
      range: Range::Any,
      cardinality: Cardinality::Many,
      error,
    }
  }

  fn keep<T>(&mut self, name: impl IntoName<T>, fallback: impl FnOnce() -> T) -> T {
    name.into_name().unwrap_or_else(|e| {
      self.error.get_or_insert(e);
      fallback()
    })
  }

  /// Subjects must be entities of `kind`.
  #[must_use]
  pub fn subject_kind(mut self, kind: impl IntoName<Kind>) -> Self {
    let kind = self.keep(kind, || Kind::builtin("sys:invalid"));
    self.domain = Domain::Kind(kind);
    self
  }

  /// Subjects must be statements with `predicate` (properties of an edge).
  #[must_use]
  pub fn subject_edge(mut self, predicate: impl IntoName<Pred>) -> Self {
    let pred = self.keep(predicate, || Pred::builtin("sys:invalid"));
    self.domain = Domain::Edge(pred);
    self
  }

  /// Objects must be entities of `kind`.
  #[must_use]
  pub fn object_kind(mut self, kind: impl IntoName<Kind>) -> Self {
    let kind = self.keep(kind, || Kind::builtin("sys:invalid"));
    self.range = Range::Kind(kind);
    self
  }

  /// Objects must be statements with `predicate`.
  #[must_use]
  pub fn object_edge(mut self, predicate: impl IntoName<Pred>) -> Self {
    let pred = self.keep(predicate, || Pred::builtin("sys:invalid"));
    self.range = Range::Edge(pred);
    self
  }

  /// Objects must be literals of type `ty`.
  #[must_use]
  pub fn value(mut self, ty: ValueType) -> Self {
    self.range = Range::Value(ty);
    self
  }

  /// At most one open statement per subject.
  #[must_use]
  pub fn one(mut self) -> Self {
    self.cardinality = Cardinality::One;
    self
  }

  /// The predicate.
  pub fn name(&self) -> &Pred {
    &self.name
  }

  /// The domain.
  pub fn domain(&self) -> &Domain {
    &self.domain
  }

  /// The range.
  pub fn range(&self) -> &Range {
    &self.range
  }

  /// The cardinality.
  pub fn cardinality(&self) -> Cardinality {
    self.cardinality
  }
}

impl TxDraft {
  /// Declares `kind` (in a draft for a schema space, [`TxDraft::schema`]).
  pub fn declare_kind(&mut self, kind: impl IntoName<Kind>) -> Temp {
    let name = kind.into_name().map(|k| k.as_str().to_owned());
    let decl = self.entity(SYS_KIND_DECL);
    match name {
      Ok(name) => {
        self.assert(decl, SYS_NAME, name);
      }
      Err(e) => {
        self.assert(decl, SYS_NAME, e.name);
      }
    }
    decl
  }

  /// Declares a predicate (in a draft for a schema space, [`TxDraft::schema`]).
  pub fn declare_predicate(&mut self, decl: PredDecl) -> Temp {
    let entity = self.entity(SYS_PREDICATE_DECL);
    let name = match decl.error {
      Some(e) => e.name,
      None => decl.name.as_str().to_owned(),
    };
    self.assert(entity, SYS_NAME, name);
    self.assert(entity, SYS_DOMAIN, decl.domain.to_string());
    self.assert(entity, SYS_RANGE, decl.range.to_string());
    self.assert(entity, SYS_CARDINALITY, decl.cardinality.name());
    entity
  }
}

/// The schema in force: declared kinds and predicates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schema {
  kinds: BTreeMap<Kind, TxId>,
  predicates: BTreeMap<Pred, (TxId, PredDecl)>,
}

/// One declaration entity's statements.
#[derive(Default)]
struct Parts<'a> {
  kind: Option<&'a str>,
  name: Option<&'a str>,
  domain: Option<&'a str>,
  range: Option<&'a str>,
  cardinality: Option<&'a str>,
}

impl Schema {
  /// Whether `kind` is declared.
  pub fn has_kind(&self, kind: &str) -> bool {
    Kind::new(kind).is_ok_and(|k| self.kinds.contains_key(&k))
  }

  /// The declaration of `predicate`.
  pub fn predicate(&self, predicate: &Pred) -> Option<&PredDecl> {
    self.predicates.get(predicate).map(|(_, d)| d)
  }

  /// Declared kinds, by name.
  pub fn kinds(&self) -> impl Iterator<Item = &Kind> {
    self.kinds.keys()
  }

  /// Declared predicates, by name.
  pub fn predicates(&self) -> impl Iterator<Item = &PredDecl> {
    self.predicates.values().map(|(_, d)| d)
  }

  /// The schema declared by `statements` (open schema-space statements). `strict`: a malformed
  /// declaration is an error (checking a schema transaction); otherwise it is skipped
  /// (replaying a log).
  pub(crate) fn compile<'a>(
    statements: impl Iterator<Item = &'a Statement>,
    strict: bool,
  ) -> Result<Self, SchemaViolation> {
    let mut parts: HashMap<&'a Id, Parts<'a>> = HashMap::new();
    for s in statements {
      let Ref::Entity(entity) = &s.subject else {
        if strict {
          return Err(malformed(format!(
            "schema statement {} is about a statement",
            s.id
          )));
        }
        continue;
      };
      let text = match &s.object {
        Object::Value(Value::Str(t)) => t.as_str(),
        _ => {
          if strict {
            return Err(malformed(format!("schema statement {} is not text", s.id)));
          }
          continue;
        }
      };
      let p = parts.entry(entity).or_default();
      let slot = match s.predicate.as_str() {
        SYS_KIND => &mut p.kind,
        SYS_NAME => &mut p.name,
        SYS_DOMAIN => &mut p.domain,
        SYS_RANGE => &mut p.range,
        SYS_CARDINALITY => &mut p.cardinality,
        other => {
          if strict {
            return Err(malformed(format!("`{other}` is not a schema predicate")));
          }
          continue;
        }
      };
      *slot = Some(text);
    }
    let mut schema = Self::default();
    let mut entities: Vec<_> = parts.into_iter().collect();
    // Later declarations win: apply in transaction order.
    entities.sort_by(|a, b| a.0.cmp(b.0));
    for (entity, p) in entities {
      match Self::declaration(entity, &p) {
        Ok(Some(Decl::Kind(kind))) => {
          schema.kinds.insert(kind, entity.tx().clone());
        }
        Ok(Some(Decl::Pred(decl))) => {
          schema
            .predicates
            .insert(decl.name.clone(), (entity.tx().clone(), decl));
        }
        Ok(None) => {}
        Err(e) if strict => return Err(e),
        Err(_) => {}
      }
    }
    Ok(schema)
  }

  fn declaration(entity: &Id, p: &Parts<'_>) -> Result<Option<Decl>, SchemaViolation> {
    let Some(kind) = p.kind else {
      // Statements about an entity whose kind statement was retracted: no declaration.
      return Ok(None);
    };
    let name = p
      .name
      .ok_or_else(|| malformed(format!("declaration {entity} has no sys:name")))?;
    match kind {
      SYS_KIND_DECL => Kind::new(name)
        .map(|k| Some(Decl::Kind(k)))
        .map_err(|e| malformed(e.to_string())),
      SYS_PREDICATE_DECL => {
        let name = Pred::new(name).map_err(|e| malformed(e.to_string()))?;
        if name.is_reserved() {
          return Err(malformed(format!("`{name}` is reserved")));
        }
        let domain = match p.domain {
          None => Domain::Any,
          Some(t) => Domain::parse(t).ok_or_else(|| malformed(format!("bad domain `{t}`")))?,
        };
        let range = match p.range {
          None => Range::Any,
          Some(t) => Range::parse(t).ok_or_else(|| malformed(format!("bad range `{t}`")))?,
        };
        let cardinality = match p.cardinality {
          None | Some("many") => Cardinality::Many,
          Some("one") => Cardinality::One,
          Some(t) => return Err(malformed(format!("bad cardinality `{t}`"))),
        };
        Ok(Some(Decl::Pred(PredDecl {
          name,
          domain,
          range,
          cardinality,
          error: None,
        })))
      }
      other => Err(malformed(format!("`{other}` is not a declaration kind"))),
    }
  }
}

enum Decl {
  Kind(Kind),
  Pred(PredDecl),
}

fn malformed(reason: String) -> SchemaViolation {
  SchemaViolation::Malformed { reason }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::id::{Hlc, WriterId};

  fn compile(draft: TxDraft, strict: bool) -> Result<Schema, SchemaViolation> {
    let (tx, _) = draft
      .mint(&WriterId::new("h").unwrap(), Hlc::new(1, 0))
      .unwrap();
    Schema::compile(tx.asserts.iter(), strict)
  }

  #[test]
  fn declarations_compile_into_the_schema() {
    let mut d = TxDraft::schema();
    d.declare_kind("Agent");
    d.declare_kind("Req");
    d.declare_predicate(
      PredDecl::new("waits_for")
        .subject_kind("Agent")
        .object_kind("Req")
        .one(),
    );
    d.declare_predicate(
      PredDecl::new("command")
        .subject_edge("waits_for")
        .value(ValueType::Str),
    );
    d.declare_predicate(PredDecl::new("about").object_edge("waits_for"));
    let s = compile(d, true).unwrap();
    assert!(s.has_kind("Agent") && s.has_kind("Req") && !s.has_kind("Host"));
    assert!(!s.has_kind("bad kind"));
    assert_eq!(s.kinds().count(), 2);
    assert_eq!(s.predicates().count(), 3);
    let w = s.predicate(&Pred::new("waits_for").unwrap()).unwrap();
    assert_eq!(w.domain().to_string(), "kind:Agent");
    assert_eq!(w.range().to_string(), "kind:Req");
    assert_eq!(w.cardinality(), Cardinality::One);
    assert_eq!(w.name().as_str(), "waits_for");
    let c = s.predicate(&Pred::new("command").unwrap()).unwrap();
    assert_eq!(c.domain(), &Domain::Edge(Pred::new("waits_for").unwrap()));
    assert_eq!(c.range().to_string(), "value:str");
    let a = s.predicate(&Pred::new("about").unwrap()).unwrap();
    assert_eq!(a.range().to_string(), "edge:waits_for");
    assert_eq!(a.domain().to_string(), "any");
    assert_eq!(Range::Any.to_string(), "any");
  }

  #[test]
  fn text_forms_round_trip() {
    for t in ["any", "kind:A", "edge:p"] {
      assert_eq!(Domain::parse(t).unwrap().to_string(), t);
      assert_eq!(Range::parse(t).unwrap().to_string(), t);
    }
    assert_eq!(Range::parse("value:int").unwrap().to_string(), "value:int");
    for bad in ["x", "kind:", "edge:a b", "thing:x", "value:blob"] {
      assert!(Range::parse(bad).is_none(), "{bad}");
    }
    assert!(Domain::parse("value:int").is_none());
  }

  #[test]
  fn malformed_declarations_fail_strictly_and_are_skipped_leniently() {
    let mut d = TxDraft::schema();
    let p = d.entity(SYS_PREDICATE_DECL);
    d.assert(p, SYS_NAME, "p");
    d.assert(p, SYS_DOMAIN, "nonsense");
    d.declare_kind("Ok");
    assert!(matches!(
      compile(d.clone(), true),
      Err(SchemaViolation::Malformed { .. })
    ));
    let lenient = compile(d, false).unwrap();
    assert!(lenient.has_kind("Ok"));
    assert_eq!(lenient.predicates().count(), 0);

    type Case = Box<dyn Fn(&mut TxDraft)>;
    let cases: Vec<Case> = vec![
      Box::new(|d| {
        d.entity(SYS_KIND_DECL);
      }),
      Box::new(|d| {
        let e = d.entity(SYS_PREDICATE_DECL);
        d.assert(e, SYS_NAME, "sys:own");
      }),
      Box::new(|d| {
        let e = d.entity(SYS_PREDICATE_DECL);
        d.assert(e, SYS_NAME, "p");
        d.assert(e, SYS_CARDINALITY, "two");
      }),
      Box::new(|d| {
        let e = d.entity(SYS_PREDICATE_DECL);
        d.assert(e, SYS_NAME, "p");
        d.assert(e, SYS_RANGE, "value:blob");
      }),
      Box::new(|d| {
        let e = d.entity("sys:Other");
        d.assert(e, SYS_NAME, "p");
      }),
      Box::new(|d| {
        let e = d.entity(SYS_KIND_DECL);
        d.assert(e, SYS_NAME, "bad name");
      }),
      Box::new(|d| {
        let e = d.entity(SYS_KIND_DECL);
        d.assert(e, "sys:other", "x");
      }),
      Box::new(|d| {
        let e = d.entity(SYS_KIND_DECL);
        d.assert(e, SYS_NAME, 3_i64);
      }),
      Box::new(|d| {
        let e = d.entity(SYS_KIND_DECL);
        let s = d.assert(e, SYS_NAME, "K");
        d.assert(s, SYS_NAME, "K");
      }),
      Box::new(|d| {
        let e = d.entity(SYS_PREDICATE_DECL);
        d.assert(e, SYS_NAME, "bad name");
      }),
    ];
    for case in cases {
      let mut d = TxDraft::schema();
      case(&mut d);
      assert!(
        matches!(
          compile(d.clone(), true),
          Err(SchemaViolation::Malformed { .. })
        ),
        "{d:?}"
      );
      assert!(compile(d, false).is_ok());
    }
  }

  #[test]
  fn invalid_names_in_declarations_are_kept_for_the_checker() {
    let mut d = TxDraft::schema();
    d.declare_kind("bad kind");
    d.declare_predicate(PredDecl::new("bad pred"));
    assert!(compile(d, true).is_err());
    let decl = PredDecl::new("p")
      .subject_kind("bad kind")
      .object_kind("x y")
      .subject_edge("a b")
      .object_edge("c d");
    assert_eq!(decl.error.as_ref().unwrap().name, "bad kind");
    let mut d = TxDraft::schema();
    d.declare_predicate(decl);
    assert!(compile(d, true).is_err());
  }

  #[test]
  fn later_declarations_win() {
    let w = WriterId::new("h").unwrap();
    let mut first = TxDraft::schema();
    first.declare_predicate(PredDecl::new("p").value(ValueType::Int));
    let (a, _) = first.mint(&w, Hlc::new(1, 0)).unwrap();
    let mut second = TxDraft::schema();
    second.declare_predicate(PredDecl::new("p").value(ValueType::Str).one());
    let (b, _) = second.mint(&w, Hlc::new(2, 0)).unwrap();
    let all: Vec<&Statement> = b.asserts.iter().chain(a.asserts.iter()).collect();
    let s = Schema::compile(all.into_iter(), true).unwrap();
    let p = s.predicate(&Pred::new("p").unwrap()).unwrap();
    assert_eq!(p.range(), &Range::Value(ValueType::Str));
    assert_eq!(p.cardinality(), Cardinality::One);
  }
}
