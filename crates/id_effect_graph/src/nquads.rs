//! RDF 1.2 N-Quads export (ADR 0022 §3): the interop path.
//!
//! - every statement is a quad in its space's graph, and its id is a reifier:
//!   `<stmt> rdf:reifies <<( s p o )>>` in the same graph, with its valid time and transaction;
//! - a statement about a statement uses the reifier as its subject or object;
//! - `sys:kind` becomes `rdf:type`, kinds and predicates become IRIs under [`VOCAB`];
//! - each transaction is described once in the default graph (writer, record time, source).
//!
//! Names never need escaping (their alphabets are closed); literals are escaped as N-Quads
//! requires.

use std::fmt::Write as _;

use crate::id::{Id, TxId};
use crate::model::{Object, Pred, Ref, SpaceId, Timestamp, Value};
use crate::schema::SYS_KIND;
use crate::store::View;

/// The IRI prefix of the graph vocabulary (predicates, kinds, statement metadata).
pub const VOCAB: &str = "urn:id-effect:graph:";

const RDF_TYPE: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
const RDF_REIFIES: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

fn id_iri(id: &Id) -> String {
  format!(
    "<{VOCAB}id:{}:{}.{}:{}>",
    id.writer(),
    id.tx().hlc().wall,
    id.tx().hlc().logical,
    id.counter()
  )
}

fn tx_iri(tx: &TxId) -> String {
  format!(
    "<{VOCAB}tx:{}:{}.{}>",
    tx.writer(),
    tx.hlc().wall,
    tx.hlc().logical
  )
}

fn space_iri(space: &SpaceId) -> String {
  format!("<{VOCAB}space:{}/{}>", space.owner(), space.name())
}

fn pred_iri(p: &Pred) -> String {
  if p.as_str() == SYS_KIND {
    RDF_TYPE.to_owned()
  } else {
    format!("<{VOCAB}p:{p}>")
  }
}

fn vocab(term: &str) -> String {
  format!("<{VOCAB}{term}>")
}

fn escape(s: &str) -> String {
  let mut out = String::with_capacity(s.len() + 2);
  out.push('"');
  for c in s.chars() {
    match c {
      '"' => out.push_str("\\\""),
      '\\' => out.push_str("\\\\"),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      c => out.push(c),
    }
  }
  out.push('"');
  out
}

fn date_time(t: Timestamp) -> String {
  match id_effect::UtcDateTime::from_epoch_millis(t.millis()) {
    Some(dt) => format!("{}^^<{XSD}dateTime>", escape(&dt.inner().to_string())),
    None => format!("{}^^<{XSD}integer>", escape(&t.millis().to_string())),
  }
}

fn literal(v: &Value) -> String {
  match v {
    Value::Bool(b) => format!("\"{b}\"^^<{XSD}boolean>"),
    Value::Int(n) => format!("\"{n}\"^^<{XSD}integer>"),
    Value::Float(x) => format!("\"{:e}\"^^<{XSD}double>", x.0),
    Value::Str(s) => escape(s),
    Value::Time(t) => date_time(*t),
  }
}

fn ref_iri(r: &Ref) -> String {
  id_iri(r.id())
}

fn object(predicate: &Pred, o: &Object) -> String {
  match (predicate.as_str(), o) {
    (SYS_KIND, Object::Value(Value::Str(kind))) => format!("<{VOCAB}k:{kind}>"),
    (_, Object::Ref(r)) => ref_iri(r),
    (_, Object::Value(v)) => literal(v),
  }
}

/// The N-Quads of `view`: the statements it sees and the transactions that made them.
pub(crate) fn export(view: &View<'_>) -> String {
  let mut out = String::new();
  for tx in view.txs() {
    let t = tx_iri(&tx.id);
    let _ = writeln!(out, "{t} {RDF_TYPE} {} .", vocab("Transaction"));
    let _ = writeln!(
      out,
      "{t} {} {} .",
      vocab("writer"),
      escape(tx.writer().as_str())
    );
    let _ = writeln!(
      out,
      "{t} {} {} .",
      vocab("recorded"),
      escape(&tx.recorded().to_string())
    );
    let _ = writeln!(out, "{t} {} {} .", vocab("space"), space_iri(&tx.space));
    if tx.source != Value::Str(String::new()) {
      let _ = writeln!(out, "{t} {} {} .", vocab("source"), literal(&tx.source));
    }
  }
  for rec in view.all() {
    let s = &rec.stmt;
    let (subj, pred, obj, graph) = (
      ref_iri(&s.subject),
      pred_iri(&s.predicate),
      object(&s.predicate, &s.object),
      space_iri(&s.space),
    );
    let me = id_iri(&s.id);
    let _ = writeln!(out, "{subj} {pred} {obj} {graph} .");
    let _ = writeln!(
      out,
      "{me} {RDF_REIFIES} <<( {subj} {pred} {obj} )>> {graph} ."
    );
    if let Some(valid) = view.interval(rec) {
      let _ = writeln!(
        out,
        "{me} {} {} {graph} .",
        vocab("validFrom"),
        date_time(valid.from)
      );
      if let Some(to) = valid.to {
        let _ = writeln!(out, "{me} {} {} {graph} .", vocab("validTo"), date_time(to));
      }
    }
    let _ = writeln!(out, "{me} {} {} {graph} .", vocab("tx"), tx_iri(s.id.tx()));
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::draft::TxDraft;
  use crate::model::Interval;
  use crate::schema::PredDecl;
  use crate::store::Store;
  use crate::store::tests::{commit, now};

  #[test]
  fn statements_become_quads_with_reifiers() {
    let mut s = Store::default();
    let mut schema = TxDraft::schema();
    schema.declare_kind("Agent");
    schema.declare_predicate(PredDecl::new("says"));
    schema.declare_predicate(PredDecl::new("about"));
    commit(&mut s, "h", 1_700_000_000_000, schema).unwrap();
    let mut d = TxDraft::new("fleet").source("feed");
    let a = d.entity("Agent");
    let st = d.assert_during(
      a,
      "says",
      "line \"one\"\nback\\slash\r",
      Interval::between(Timestamp(1_700_000_000_000), Timestamp(1_700_000_060_000)),
    );
    d.assert(st, "about", true);
    d.assert(a, "about", 3_i64);
    d.assert(a, "about", 0.5);
    d.assert(a, "about", Timestamp(0));
    d.assert(a, "about", Timestamp(i64::MAX));
    d.assert(a, "about", st);
    commit(&mut s, "h", 1_700_000_000_001, d).unwrap();
    let nq = export(&s.view(crate::store::Point {
      valid: Timestamp(1_700_000_000_002),
      ..now()
    }));
    let lines: Vec<&str> = nq.lines().collect();
    assert!(lines.iter().all(|l| l.ends_with(" .")), "{nq}");
    assert!(nq.contains(&format!(
      "{RDF_TYPE} <{VOCAB}k:Agent> <{VOCAB}space:h/fleet> ."
    )));
    assert!(nq.contains("\"line \\\"one\\\"\\nback\\\\slash\\r\""));
    assert!(nq.contains(&format!(
      "{RDF_REIFIES} <<( <{VOCAB}id:h:1700000000001.0:1> {RDF_TYPE} <{VOCAB}k:Agent> )>>"
    )));
    assert!(nq.contains("\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>"));
    assert!(nq.contains("\"3\"^^<http://www.w3.org/2001/XMLSchema#integer>"));
    assert!(nq.contains("\"5e-1\"^^<http://www.w3.org/2001/XMLSchema#double>"));
    assert!(nq.contains("\"1970-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime>"));
    assert!(nq.contains(&format!(
      "\"{}\"^^<http://www.w3.org/2001/XMLSchema#integer>",
      i64::MAX
    )));
    assert!(nq.contains(&format!("{} \"2023-11-14T22:13:20Z\"", vocab("validFrom"))));
    assert!(nq.contains(&format!("{} \"2023-11-14T22:14:20Z\"", vocab("validTo"))));
    assert!(nq.contains(&format!(
      "<{VOCAB}tx:h:1700000000001.0> {} \"feed\" .",
      vocab("source")
    )));
    assert!(nq.contains(&format!(
      "<{VOCAB}tx:h:1700000000000.0> {} \"h\" .",
      vocab("writer")
    )));
    // The statement about a statement uses the reifier as its subject.
    assert!(nq.contains(&format!(
      "<{VOCAB}id:h:1700000000001.0:3> <{VOCAB}p:about> \"true\""
    )));
  }
}
