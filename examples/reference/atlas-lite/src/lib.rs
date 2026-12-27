//! Atlas Lite: a small agent-fleet graph on `id_effect_graph`, reached through the kit's
//! `graph` feature (`id_effect_kit::statement_graph`).
//!
//! Hosts run agents, agents open sessions, sessions ask an operator for permission. Every
//! [`Event`] of the feed becomes one transaction, valid from the time the event happened, so
//! the graph answers both "what is waiting on me now" ([`waiting_on`]) and "what was waiting on
//! me then" ([`waiting_on_at`]), and how many requests each host has open ([`open_per_host`]).
//!
//! ```
//! use atlas_lite::{Event, open, record_all, waiting_on};
//! use id_effect_kit::id_effect::Exit;
//!
//! let program = open("atlas-1").flat_map(|atlas| {
//!   let feed = vec![
//!     Event::host("mimir", 1_000),
//!     Event::agent("claude-1", "mimir", 1_010),
//!     Event::session("s-1", "claude-1", 1_020),
//!     Event::ask("req-1", "s-1", "tom", "cargo publish", 1_030),
//!   ];
//!   let a = atlas.clone();
//!   record_all(&atlas, feed).flat_map(move |()| waiting_on(&a, "tom"))
//! });
//! let Exit::Success(waiting) = program.block_on() else { panic!() };
//! assert_eq!(waiting[0].command, "cargo publish");
//! assert_eq!(waiting[0].host, "mimir");
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::fmt;

use id_effect_kit::id_effect::{Effect, fail, succeed};
use id_effect_kit::statement_graph::{
  AsOf, Datum, Graph, GraphConfig, GraphError, PredDecl, Query, Ref, Rows, Rule, Term, Timestamp,
  TxDraft, TxReceipt, Value, ValueType, WriterId, count, edge, kind, not, rel, v,
};

/// The space the fleet's facts live in.
pub const SPACE: &str = "fleet";

/// What can go wrong in Atlas Lite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AtlasError {
  /// The graph refused or failed.
  Graph(GraphError),
  /// An event names something the graph does not hold (a session of an unknown agent, …).
  Unknown {
    /// What was looked up (`Host`, `Agent`, `Session`, `PermissionRequest`).
    what: &'static str,
    /// Its key.
    key: String,
  },
  /// A writer name that is not a valid [`WriterId`].
  Writer(String),
}

impl fmt::Display for AtlasError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Graph(e) => write!(f, "graph: {e}"),
      Self::Unknown { what, key } => write!(f, "unknown {what} {key:?}"),
      Self::Writer(w) => write!(f, "{w:?} is not a writer name"),
    }
  }
}

impl std::error::Error for AtlasError {}

impl From<GraphError> for AtlasError {
  fn from(e: GraphError) -> Self {
    Self::Graph(e)
  }
}

/// The schema, as one transaction into the writer's schema space.
pub fn schema() -> TxDraft {
  let mut s = TxDraft::schema().source("atlas-lite");
  for k in ["Host", "Agent", "Session", "PermissionRequest"] {
    s.declare_kind(k);
  }
  // Every entity carries a key, unique per kind by convention of the feed.
  s.declare_predicate(PredDecl::new("key").value(ValueType::Str).one());
  s.declare_predicate(
    PredDecl::new("runs_on")
      .subject_kind("Agent")
      .object_kind("Host")
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("of_agent")
      .subject_kind("Session")
      .object_kind("Agent")
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("ended")
      .subject_kind("Session")
      .value(ValueType::Bool)
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("in_session")
      .subject_kind("PermissionRequest")
      .object_kind("Session")
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("command")
      .subject_kind("PermissionRequest")
      .value(ValueType::Str)
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("operator")
      .subject_kind("PermissionRequest")
      .value(ValueType::Str)
      .one(),
  );
  s.declare_predicate(
    PredDecl::new("decision")
      .subject_kind("PermissionRequest")
      .value(ValueType::Str)
      .one(),
  );
  s
}

/// One thing that happened in the fleet, at `at` (epoch milliseconds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
  /// When it happened: the transaction's valid time.
  pub at: Timestamp,
  /// What happened.
  pub what: What,
}

/// The kinds of [`Event`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
  /// A host joined.
  Host {
    /// Its key.
    host: String,
  },
  /// An agent started on a host.
  Agent {
    /// Its key.
    agent: String,
    /// The host's key.
    host: String,
  },
  /// An agent opened a session.
  Session {
    /// Its key.
    session: String,
    /// The agent's key.
    agent: String,
  },
  /// A session asked an operator to allow a command.
  Ask {
    /// The request's key.
    request: String,
    /// The session's key.
    session: String,
    /// The operator asked.
    operator: String,
    /// The command.
    command: String,
  },
  /// The operator decided.
  Decide {
    /// The request's key.
    request: String,
    /// `allow` or `deny`.
    decision: String,
  },
  /// A session ended (its open requests stop waiting).
  End {
    /// The session's key.
    session: String,
  },
}

impl Event {
  /// A host `host` joined at `at`.
  pub fn host(host: &str, at: i64) -> Self {
    Self::new(at, What::Host { host: host.into() })
  }

  /// Agent `agent` started on `host` at `at`.
  pub fn agent(agent: &str, host: &str, at: i64) -> Self {
    Self::new(
      at,
      What::Agent {
        agent: agent.into(),
        host: host.into(),
      },
    )
  }

  /// `agent` opened `session` at `at`.
  pub fn session(session: &str, agent: &str, at: i64) -> Self {
    Self::new(
      at,
      What::Session {
        session: session.into(),
        agent: agent.into(),
      },
    )
  }

  /// `session` asked `operator` to allow `command` at `at`.
  pub fn ask(request: &str, session: &str, operator: &str, command: &str, at: i64) -> Self {
    Self::new(
      at,
      What::Ask {
        request: request.into(),
        session: session.into(),
        operator: operator.into(),
        command: command.into(),
      },
    )
  }

  /// The operator decided `request` at `at`.
  pub fn decide(request: &str, decision: &str, at: i64) -> Self {
    Self::new(
      at,
      What::Decide {
        request: request.into(),
        decision: decision.into(),
      },
    )
  }

  /// `session` ended at `at`.
  pub fn end(session: &str, at: i64) -> Self {
    Self::new(
      at,
      What::End {
        session: session.into(),
      },
    )
  }

  fn new(at: i64, what: What) -> Self {
    Self {
      at: Timestamp(at),
      what,
    }
  }
}

/// A permission request waiting on an operator.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Waiting {
  /// The host the asking agent runs on.
  pub host: String,
  /// The asking agent.
  pub agent: String,
  /// The request's key.
  pub request: String,
  /// The command it wants to run.
  pub command: String,
}

/// An in-memory Atlas writing as `writer`, with its schema in place.
pub fn open(writer: &str) -> Effect<Graph, AtlasError> {
  let Ok(writer) = WriterId::new(writer) else {
    return fail(AtlasError::Writer(writer.to_owned()));
  };
  Graph::memory(GraphConfig::new(writer))
    .flat_map(|graph| {
      let g = graph.clone();
      graph.transact(schema()).map(move |_| g)
    })
    .map_err(AtlasError::from)
}

/// The entity of kind `what` whose key is `key`.
fn find(graph: &Graph, what: &'static str, key: &str) -> Effect<Ref, AtlasError> {
  let q = Query::find([v("e")])
    .when(kind(v("e"), what))
    .when(edge(v("e"), "key", key));
  let key = key.to_owned();
  graph
    .query(q)
    .map_err(AtlasError::from)
    .flat_map(
      move |rows| match rows.rows.first().and_then(|r| r.0[0].as_ref()) {
        Some(r) => succeed(r.clone()),
        None => fail(AtlasError::Unknown { what, key }),
      },
    )
}

/// A new entity of kind `what` with `key`, plus an edge `pred` to `target`, if any.
fn create(
  graph: &Graph,
  at: Timestamp,
  what: &str,
  key: &str,
  link: Option<(&str, Ref)>,
) -> Effect<TxReceipt, AtlasError> {
  let mut d = TxDraft::new(SPACE).source("atlas-lite").valid_from(at);
  let e = d.entity(what);
  d.assert(e, "key", key);
  if let Some((pred, target)) = link {
    d.assert(e, pred, target);
  }
  graph.transact(d).map_err(AtlasError::from)
}

/// Records one event as one transaction.
pub fn record(graph: &Graph, event: Event) -> Effect<TxReceipt, AtlasError> {
  let (g, at) = (graph.clone(), event.at);
  match event.what {
    What::Host { host } => create(graph, at, "Host", &host, None),
    What::Agent { agent, host } => find(graph, "Host", &host)
      .flat_map(move |h| create(&g, at, "Agent", &agent, Some(("runs_on", h)))),
    What::Session { session, agent } => find(graph, "Agent", &agent)
      .flat_map(move |a| create(&g, at, "Session", &session, Some(("of_agent", a)))),
    What::Ask {
      request,
      session,
      operator,
      command,
    } => find(graph, "Session", &session).flat_map(move |s| {
      let mut d = TxDraft::new(SPACE).source("atlas-lite").valid_from(at);
      let r = d.entity("PermissionRequest");
      d.assert(r, "key", request);
      d.assert(r, "in_session", s);
      d.assert(r, "operator", operator);
      d.assert(r, "command", command);
      g.transact(d).map_err(AtlasError::from)
    }),
    What::Decide { request, decision } => {
      find(graph, "PermissionRequest", &request).flat_map(move |r| {
        let mut d = TxDraft::new(SPACE).source("atlas-lite").valid_from(at);
        d.assert(r, "decision", decision);
        g.transact(d).map_err(AtlasError::from)
      })
    }
    What::End { session } => find(graph, "Session", &session).flat_map(move |s| {
      let mut d = TxDraft::new(SPACE).source("atlas-lite").valid_from(at);
      d.assert(s, "ended", true);
      g.transact(d).map_err(AtlasError::from)
    }),
  }
}

/// Records `events` in order.
pub fn record_all(graph: &Graph, events: Vec<Event>) -> Effect<(), AtlasError> {
  let mut program = succeed::<(), AtlasError, _>(());
  for event in events {
    let g = graph.clone();
    program = program.flat_map(move |()| record(&g, event).map(|_| ()));
  }
  program
}

/// The open requests as a rule, `open(req, operator)`: asked, not decided, session not ended.
fn open_rule() -> Rule {
  Rule::new("open", [v("req"), v("op")])
    .when(kind(v("req"), "PermissionRequest"))
    .when(edge(v("req"), "operator", v("op")))
    .when(edge(v("req"), "in_session", v("s")))
    .when(not(edge(v("req"), "decision", v("_d"))))
    .when(not(edge(v("s"), "ended", true)))
}

/// The query behind [`waiting_on`] and [`waiting_on_at`].
pub fn waiting_query(operator: &str) -> Query {
  Query::find([v("host"), v("agent"), v("request"), v("command")])
    .rule(open_rule())
    .when(rel("open", [Term::from(v("req")), Term::from(operator)]))
    .when(edge(v("req"), "key", v("request")))
    .when(edge(v("req"), "command", v("command")))
    .when(edge(v("req"), "in_session", v("s")))
    .when(edge(v("s"), "of_agent", v("a")))
    .when(edge(v("a"), "key", v("agent")))
    .when(edge(v("a"), "runs_on", v("h")))
    .when(edge(v("h"), "key", v("host")))
}

fn text(d: &Datum) -> String {
  d.as_value()
    .and_then(Value::as_str)
    .map(str::to_owned)
    .unwrap_or_default()
}

/// The rows of [`waiting_query`] as [`Waiting`], sorted.
pub fn to_waiting(rows: &Rows) -> Vec<Waiting> {
  let mut out: Vec<Waiting> = rows
    .iter()
    .map(|r| Waiting {
      host: text(&r.0[0]),
      agent: text(&r.0[1]),
      request: text(&r.0[2]),
      command: text(&r.0[3]),
    })
    .collect();
  out.sort();
  out
}

/// What is waiting on `operator` now.
pub fn waiting_on(graph: &Graph, operator: &str) -> Effect<Vec<Waiting>, AtlasError> {
  graph
    .query(waiting_query(operator))
    .map(|rows| to_waiting(&rows))
    .map_err(AtlasError::from)
}

/// What was waiting on `operator` at valid time `at`.
pub fn waiting_on_at(
  graph: &Graph,
  operator: &str,
  at: Timestamp,
) -> Effect<Vec<Waiting>, AtlasError> {
  graph
    .query(waiting_query(operator).as_of(AsOf::valid_at(at)))
    .map(|rows| to_waiting(&rows))
    .map_err(AtlasError::from)
}

/// How many requests are open per host now: `(host, count)`, sorted by host.
pub fn open_per_host(graph: &Graph) -> Effect<Vec<(String, i64)>, AtlasError> {
  let q = Query::find([v("host").into(), count(v("req"))])
    .rule(open_rule())
    .when(rel("open", [v("req"), v("_op")]))
    .when(edge(v("req"), "in_session", v("s")))
    .when(edge(v("s"), "of_agent", v("a")))
    .when(edge(v("a"), "runs_on", v("h")))
    .when(edge(v("h"), "key", v("host")));
  graph.query(q).map_err(AtlasError::from).map(|rows| {
    let mut out: Vec<(String, i64)> = rows
      .iter()
      .map(|r| {
        (
          text(&r.0[0]),
          r.0[1].as_value().and_then(Value::as_int).unwrap_or(0),
        )
      })
      .collect();
    out.sort();
    out
  })
}

/// The scripted feed `atlas-lite` replays: two hosts, three agents, four requests, one decided
/// and one whose session ended.
pub fn demo_feed() -> Vec<Event> {
  vec![
    Event::host("mimir", 1_000),
    Event::host("drakkar", 1_000),
    Event::agent("claude-1", "mimir", 1_100),
    Event::agent("claude-2", "mimir", 1_100),
    Event::agent("claude-3", "drakkar", 1_100),
    Event::session("s-1", "claude-1", 1_200),
    Event::session("s-2", "claude-2", 1_200),
    Event::session("s-3", "claude-3", 1_200),
    Event::ask("req-1", "s-1", "tom", "cargo publish", 2_000),
    Event::ask("req-2", "s-2", "tom", "git push", 2_100),
    Event::ask("req-3", "s-3", "tom", "nix build", 2_200),
    Event::ask("req-4", "s-3", "ops", "systemctl restart", 2_300),
    Event::decide("req-1", "allow", 3_000),
    Event::end("s-2", 3_100),
  ]
}

/// Compiles and runs the README example as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
