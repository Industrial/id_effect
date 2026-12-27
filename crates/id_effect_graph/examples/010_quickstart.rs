//! Ex 010 — the three calls on an in-memory graph: declare a schema, transact facts, query
//! "who waits on what", and watch the answer change as a request is answered.
//!
//! ```bash
//! cargo run -p id_effect_graph --example 010_quickstart
//! ```

use id_effect::{Effect, Exit};
use id_effect_graph::{
  Change, Cursor, Graph, GraphConfig, GraphError, PredDecl, Query, Ref, TxDraft, ValueType,
  WriterId, edge, edge_as, kind, not, v,
};

fn schema() -> TxDraft {
  let mut s = TxDraft::schema();
  s.declare_kind("Agent");
  s.declare_kind("PermissionRequest");
  s.declare_predicate(
    PredDecl::new("name")
      .subject_kind("Agent")
      .value(ValueType::Str),
  );
  s.declare_predicate(
    PredDecl::new("waits_for")
      .subject_kind("Agent")
      .object_kind("PermissionRequest")
      .one(),
  );
  // A property of the edge itself: the command the agent wants to run.
  s.declare_predicate(
    PredDecl::new("command")
      .subject_edge("waits_for")
      .value(ValueType::Str),
  );
  s.declare_predicate(
    PredDecl::new("answered")
      .subject_kind("PermissionRequest")
      .value(ValueType::Bool),
  );
  s
}

fn waiting() -> Query {
  Query::find([v("name"), v("command")])
    .when(kind(v("agent"), "Agent"))
    .when(edge(v("agent"), "name", v("name")))
    .when(edge_as(v("wait"), v("agent"), "waits_for", v("req")))
    .when(edge(v("wait"), "command", v("command")))
    .when(not(edge(v("req"), "answered", v("_yes"))))
}

fn program() -> Effect<(usize, Vec<Change>), GraphError> {
  Graph::memory(GraphConfig::new(WriterId::new("host-1").expect("writer"))).flat_map(|graph| {
    let mut facts = TxDraft::new("fleet").source("quickstart");
    let agent = facts.entity("Agent");
    facts.assert(agent, "name", "claude-1");
    let request = facts.entity("PermissionRequest");
    let wait = facts.assert(agent, "waits_for", request);
    facts.assert(wait, "command", "cargo publish");
    let (g1, g2, g3, g4) = (graph.clone(), graph.clone(), graph.clone(), graph.clone());
    graph
      .transact(schema())
      .flat_map(move |_| g1.transact(facts))
      .flat_map(move |receipt| {
        let request = receipt.resolve(request).expect("minted");
        let at = Cursor(receipt.position);
        g2.query(waiting())
          .map(move |rows| (rows.len(), request, at))
      })
      .flat_map(move |(before, request, at): (usize, Ref, Cursor)| {
        let mut answer = TxDraft::new("fleet").source("operator");
        answer.assert(request, "answered", true);
        // A watch resumed at the cursor before the answer catches up with one change: the
        // row leaves. (Without a cursor, the first change is the whole current answer.)
        let changes = g3.watch(waiting(), Some(at)).take(1).run_collect();
        g4.transact(answer)
          .flat_map(move |_| changes)
          .map(move |changes| (before, changes))
      })
  })
}

fn main() {
  match program().block_on() {
    Exit::Success((before, changes)) => {
      println!("waiting before the answer: {before}");
      for change in changes {
        println!(
          "cursor {}: +{} -{}",
          change.cursor.0,
          change.added.len(),
          change.removed.len()
        );
      }
    }
    Exit::Failure(cause) => {
      eprintln!("failed: {cause:?}");
      std::process::exit(1);
    }
  }
}
