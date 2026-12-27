//! A temporal statement graph for [`id_effect`](https://github.com/Industrial/id_effect)
//! programs ([ADR 0022](https://github.com/Industrial/id_effect/blob/main/docs/adrs/0022-temporal-statement-graph.md)).
//!
//! | Idea | From | Here |
//! |------|------|------|
//! | every edge is a statement with an identity; statements about statements | OneGraph, RDF 1.2 | [`Statement`], [`Ref::Statement`], [`edge_as`] |
//! | immutable transactions, two times | Datomic, XTDB | [`Tx`], [`Interval`] (valid), [`Hlc`] (recorded), [`AsOf`] |
//! | spaces with one writer each, merge = set union | RDF named graphs | [`SpaceId`], [`Graph::merge`] |
//! | kinds with typed predicates, checked on write | TypeDB | [`TxDraft::declare_kind`], [`PredDecl`], [`SchemaViolation`] |
//! | Datalog with recursion, negation, aggregates | Datalog | [`Query`], [`Rule`], [`not`], [`count`] |
//!
//! The surface is three calls on the [`Graph`] capability, each an [`Effect`](id_effect::Effect)
//! (or a [`Stream`](id_effect::Stream)) that does nothing until it runs:
//!
//! ```text
//! graph.transact(draft)        // Effect<TxReceipt, GraphError>
//! graph.query(q)               // Effect<Rows, GraphError>
//! graph.watch(q, cursor)       // Stream<Change, GraphError>
//! ```
//!
//! and the same three as free functions over a `Graph` in the environment ([`transact`],
//! [`query`], [`watch`]), provided by a layer: [`Graph::memory_layer`], [`Graph::file_layer`],
//! [`Graph::sql_layer`]. The log is an `id_effect_events` event store, replayed on open from
//! the latest snapshot; the indexes are a projection of it. [`Graph::export_nquads`] writes RDF
//! 1.2 N-Quads. With feature `rpc`, `remote` serves the three calls to other processes
//! (`GraphServer`, `GraphClient`), each caller writing only its own spaces and reading its
//! [`Scope`].
//!
//! ## Example
//!
//! ```rust
//! use id_effect::Exit;
//! use id_effect_graph::{AsOf, Graph, GraphConfig, PredDecl, Query, Timestamp, TxDraft, WriterId, edge, kind, not, v};
//!
//! let me = WriterId::new("host-1").unwrap();
//! let program = Graph::memory(GraphConfig::new(me)).flat_map(|graph| {
//!   // Schema is statements: declaring kinds and predicates is a transaction.
//!   let mut schema = TxDraft::schema();
//!   schema.declare_kind("Agent");
//!   schema.declare_kind("PermissionRequest");
//!   schema.declare_predicate(PredDecl::new("waits_for").subject_kind("Agent").object_kind("PermissionRequest").one());
//!   schema.declare_predicate(PredDecl::new("answered").subject_kind("PermissionRequest"));
//!
//!   // Facts arrive in transactions, valid from 1000 ms.
//!   let mut facts = TxDraft::new("fleet").source("example").valid_from(Timestamp(1000));
//!   let agent = facts.entity("Agent");
//!   let request = facts.entity("PermissionRequest");
//!   facts.assert(agent, "waits_for", request);
//!
//!   // Agents waiting on a request nobody answered.
//!   let waiting = Query::find([v("agent")])
//!     .when(kind(v("agent"), "Agent"))
//!     .when(edge(v("agent"), "waits_for", v("req")))
//!     .when(not(edge(v("req"), "answered", v("_by"))));
//!   let before = waiting.clone().as_of(AsOf::valid_at(Timestamp(999)));
//!
//!   let (g1, g2, g3) = (graph.clone(), graph.clone(), graph.clone());
//!   graph
//!     .transact(schema)
//!     .flat_map(move |_| g1.transact(facts))
//!     .flat_map(move |_| g2.query(waiting))
//!     .flat_map(move |now| g3.query(before).map(move |then| (now.len(), then.len())))
//! });
//! assert!(matches!(program.block_on(), Exit::Success((1, 0))));
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(
  test,
  allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
  )
)]

mod draft;
mod error;
mod eval;
mod graph;
mod id;
mod live;
mod model;
pub mod nquads;
mod query;
#[cfg(feature = "rpc")]
pub mod remote;
pub mod schema;
mod scope;
mod snapshot;
mod store;

pub use draft::{DraftObject, IntoName, Node, Temp, TxDraft, TxReceipt};
pub use error::{GraphError, InvalidTx, NameError, QueryError, SchemaViolation};
pub use graph::{
  DEFAULT_STREAM, Graph, GraphConfig, GraphEnv, MergeReport, query, transact, watch,
};
pub use id::{Hlc, Id, IdParseError, MAX_NAME_LEN, TxId, WriterId};
pub use model::{
  Entity, F64, Interval, Kind, Object, Pred, Ref, Retraction, SCHEMA_SPACE, SpaceId, Statement,
  Timestamp, Tx, Value, ValueType,
};
pub use query::{
  AggOp, AsOf, Atom, Change, CmpOp, Cursor, Datum, HeadTerm, KindTerm, PredTerm, Query, Row, Rows,
  Rule, Term, Var, count, edge, edge_as, eq, ge, gt, kind, le, lt, max, min, ne, not, rel, sum, v,
  valid_from,
};
pub use schema::{Cardinality, Domain, PredDecl, Range, Schema};
pub use scope::Scope;
pub use snapshot::{FileSnapshotStore, GraphSnapshot};

/// Compiles and runs the README's example as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

/// Compiles and runs the book chapter's examples (part 6, "The statement graph").
#[cfg(doctest)]
#[doc = include_str!("../../id_effect/book/src/part6/ch32-10-statement-graph.md")]
struct BookChapterDoctests;
