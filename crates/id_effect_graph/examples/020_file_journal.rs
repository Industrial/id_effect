//! Ex 020 — a durable graph in a directory: transactions go to a JSON-lines journal, a snapshot
//! is saved every two transactions, and reopening the directory replays snapshot plus tail. An
//! `as_of` query reads the graph as it was before a retraction, and the graph is exported as
//! RDF 1.2 N-Quads.
//!
//! ```bash
//! cargo run -p id_effect_graph --example 020_file_journal [DIR]
//! ```

use std::path::PathBuf;

use id_effect::{Effect, Exit};
use id_effect_graph::{
  AsOf, Graph, GraphConfig, GraphError, Hlc, PredDecl, Query, Timestamp, TxDraft, ValueType,
  WriterId, edge, v,
};

fn config() -> GraphConfig {
  GraphConfig::new(WriterId::new("host-1").expect("writer")).snapshot_every(2)
}

fn statuses() -> Query {
  Query::find([v("status")]).when(edge(v("_host"), "status", v("status")))
}

/// Writes a host whose status changes from "up" to "draining"; returns the record time of the
/// first status.
fn write(dir: PathBuf) -> Effect<Hlc, GraphError> {
  Graph::file(&dir, config()).flat_map(|graph| {
    let mut schema = TxDraft::schema();
    schema.declare_kind("Host");
    schema.declare_predicate(
      PredDecl::new("status")
        .subject_kind("Host")
        .value(ValueType::Str)
        .one(),
    );
    let mut up = TxDraft::new("fleet").valid_from(Timestamp(1_000));
    let host = up.entity("Host");
    let status = up.assert(host, "status", "up");
    let (g1, g2) = (graph.clone(), graph.clone());
    graph
      .transact(schema)
      .flat_map(move |_| g1.transact(up))
      .flat_map(move |receipt| {
        let (host, status) = (
          receipt.resolve(host).expect("host"),
          receipt.id(status).expect("status"),
        );
        let mut drain = TxDraft::new("fleet").valid_from(Timestamp(2_000));
        drain.retract(status);
        drain.assert(host, "status", "draining");
        let first = receipt.recorded();
        g2.transact(drain).map(move |_| first)
      })
  })
}

/// Reopens the directory: the answers now, at valid time 1500, and as recorded before the
/// retraction.
fn read(dir: PathBuf, first: Hlc) -> Effect<(u64, Vec<String>, Vec<String>, usize), GraphError> {
  Graph::file(&dir, config()).flat_map(move |graph| {
    let head = graph.head().0;
    let (g1, g2) = (graph.clone(), graph.clone());
    let text = |rows: id_effect_graph::Rows| {
      rows
        .rows
        .iter()
        .map(|r| r.0[0].to_string())
        .collect::<Vec<_>>()
    };
    graph.query(statuses()).flat_map(move |now| {
      g1.query(statuses().as_of(AsOf::at(Timestamp(2_500), first)))
        .flat_map(move |then| {
          g2.export_nquads(AsOf::now())
            .map(move |nq| (head, text(now), text(then), nq.lines().count()))
        })
    })
  })
}

fn main() {
  let dir = std::env::args()
    .nth(1)
    .map(PathBuf::from)
    .unwrap_or_else(|| {
      std::env::temp_dir().join(format!("id_effect_graph_020_{}", std::process::id()))
    });
  let program = write(dir.clone()).flat_map(move |first| read(dir, first));
  match program.block_on() {
    Exit::Success((head, now, then, quads)) => {
      println!("reopened at position {head}");
      println!("status now: {now:?}");
      println!("status at 2500 as recorded before the change: {then:?}");
      println!("{quads} N-Quads lines");
    }
    Exit::Failure(cause) => {
      eprintln!("failed: {cause:?}");
      std::process::exit(1);
    }
  }
}
