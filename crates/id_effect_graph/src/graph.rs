//! The [`Graph`] capability: `transact`, `query`, `watch` (ADR 0022 §5), its layers (memory,
//! file and SQL journals) and the replication calls (`transactions`, `merge`).
//!
//! The transaction log is an `id_effect_events` [`EventStore`] of [`Tx`] (one stream; a
//! transaction's version in it is its log position). The indexes are the pure [`Store`]
//! projected from that log and read by short synchronous steps; the log's head sits in an STM
//! cell, so watchers park until it moves. One transaction is written at a time (a one-permit
//! semaphore), and the journal append and the index update happen as one uninterruptible step.

use std::fmt;
use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};

use id_effect::stm::{Stm, TRef, commit};
use id_effect::{
  Effect, HCons, HList, HNil, Layer, Selector, Semaphore, Stream, WallClock, fail, hlist, need,
  succeed, suspend,
};
use id_effect_events::{
  EventStore, FileJournal, MemoryEventStore, Snapshot, SnapshotStore, SqlEventJournal,
  SqlSnapshotStore,
};
use id_effect_sql::SqlClient;

use crate::draft::{TxDraft, TxReceipt};
use crate::error::{GraphError, InvalidTx};
use crate::eval::Plan;
use crate::id::{Hlc, WriterId};
use crate::live::Live;
use crate::model::{Timestamp, Tx};
use crate::nquads;
use crate::query::{AsOf, Change, Cursor, Query, Rows};
use crate::schema::Schema;
use crate::scope::Scope;
use crate::snapshot::{FileSnapshotStore, GraphSnapshot};
use crate::store::{Point, Store};

/// The default name of the graph's stream in its journal.
pub const DEFAULT_STREAM: &str = "id_effect_graph";

/// How a [`Graph`] is opened: its writer, its stream, its snapshot cadence and its clock.
#[derive(Clone, Debug)]
pub struct GraphConfig {
  writer: WriterId,
  stream: String,
  snapshot_every: Option<u64>,
  clock: WallClock,
}

impl GraphConfig {
  /// A graph that writes as `writer`, on stream [`DEFAULT_STREAM`], without snapshots, on the
  /// system clock.
  pub fn new(writer: WriterId) -> Self {
    Self {
      writer,
      stream: DEFAULT_STREAM.to_owned(),
      snapshot_every: None,
      clock: WallClock::system(),
    }
  }

  /// The journal stream that holds the transactions.
  #[must_use]
  pub fn with_stream(mut self, stream: impl Into<String>) -> Self {
    self.stream = stream.into();
    self
  }

  /// Save a snapshot after every `n` transactions (needs a snapshot store; `0` turns it off).
  #[must_use]
  pub fn snapshot_every(mut self, n: u64) -> Self {
    self.snapshot_every = (n > 0).then_some(n);
    self
  }

  /// Read wall-clock time from `clock` (an anchored clock follows a `TestExecutor`'s virtual
  /// time).
  #[must_use]
  pub fn with_clock(mut self, clock: WallClock) -> Self {
    self.clock = clock;
    self
  }

  /// The writer.
  pub fn writer(&self) -> &WriterId {
    &self.writer
  }
}

/// What a [`Graph::merge`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeReport {
  /// Transactions added.
  pub added: usize,
  /// Transactions already held (or repeated in the batch).
  pub skipped: usize,
  /// The log position after the merge.
  pub head: Cursor,
}

type Log = Arc<dyn EventStore<Tx>>;
type Snapshots = Arc<dyn SnapshotStore<GraphSnapshot>>;

struct Inner {
  config: GraphConfig,
  store: RwLock<Store>,
  head: TRef<u64>,
  write: Semaphore,
  log: Log,
  snapshots: Option<Snapshots>,
}

/// The temporal statement graph capability (ADR 0022): cheap to clone, every clone is the same
/// graph.
///
/// ```
/// use id_effect::Exit;
/// use id_effect_graph::{Graph, GraphConfig, PredDecl, Query, TxDraft, ValueType, WriterId, edge, v};
///
/// let program = Graph::memory(GraphConfig::new(WriterId::new("host-1").unwrap())).flat_map(|graph| {
///   let mut schema = TxDraft::schema();
///   schema.declare_kind("Agent");
///   schema.declare_predicate(PredDecl::new("name").subject_kind("Agent").value(ValueType::Str));
///   let mut facts = TxDraft::new("fleet");
///   let agent = facts.entity("Agent");
///   facts.assert(agent, "name", "claude-1");
///   let q = Query::find([v("n")]).when(edge(v("_a"), "name", v("n")));
///   let (g1, g2) = (graph.clone(), graph.clone());
///   graph.transact(schema)
///     .flat_map(move |_| g1.transact(facts))
///     .flat_map(move |_| g2.query(q))
/// });
/// let Exit::Success(rows) = program.block_on() else { panic!() };
/// assert_eq!(rows.rows[0].0[0].to_string(), "\"claude-1\"");
/// ```
#[derive(Clone)]
pub struct Graph {
  inner: Arc<Inner>,
}

impl fmt::Debug for Graph {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("Graph")
      .field("writer", &self.inner.config.writer)
      .field("stream", &self.inner.config.stream)
      .field("head", &self.read().head())
      .finish_non_exhaustive()
  }
}

/// The environment the graph layers provide.
pub type GraphEnv = HCons<Graph, HNil>;

fn now_ms(clock: &WallClock) -> Effect<u64, GraphError> {
  clock
    .now::<GraphError, HNil>()
    .map(|t| u64::try_from(t.to_epoch_millis()).unwrap_or(0))
}

fn from_result<A: Send + 'static>(r: Result<A, GraphError>) -> Effect<A, GraphError> {
  match r {
    Ok(a) => succeed(a),
    Err(e) => fail(e),
  }
}

/// Rebuilds the store from a snapshot (if it agrees with the journal) and the log's tail.
fn replay(
  snapshot: Option<Snapshot<GraphSnapshot>>,
  tail: Vec<Tx>,
  latest: u64,
) -> Result<Store, GraphError> {
  let mut store = Store::default();
  if let Some(s) = snapshot {
    for tx in s.state.txs {
      store.apply(tx);
    }
  }
  for tx in tail {
    store.apply(tx);
  }
  if store.head() != latest {
    return Err(GraphError::Journal(format!(
      "replay reached position {} but the journal holds {latest}",
      store.head()
    )));
  }
  Ok(store)
}

impl Graph {
  /// Opens the graph stored in `log` (and `snapshots`): loads the latest snapshot that agrees
  /// with the journal, replays the transactions after it, and serves from there.
  pub fn open(
    config: GraphConfig,
    log: impl EventStore<Tx> + 'static,
    snapshots: Option<Arc<dyn SnapshotStore<GraphSnapshot>>>,
  ) -> Effect<Graph, GraphError> {
    let log: Log = Arc::new(log);
    let stream = config.stream.clone();
    let load = match &snapshots {
      Some(s) => s.load(&stream).map_err(GraphError::from),
      None => succeed(None),
    };
    let (log2, stream2) = (Arc::clone(&log), stream.clone());
    load
      .flat_map(move |snapshot| {
        log2
          .latest_version(&stream2)
          .map_err(GraphError::from)
          .map(move |latest| (snapshot, latest))
      })
      .flat_map(move |(snapshot, latest)| {
        // A snapshot that does not fit the journal (ahead of it, or the wrong size) is ignored.
        let snapshot =
          snapshot.filter(|s| s.version <= latest && s.state.txs.len() as u64 == s.version);
        let from = snapshot.as_ref().map_or(0, |s| s.version) + 1;
        log
          .read(&stream, from)
          .map_err(GraphError::from)
          .flat_map(move |events| {
            let tail = events.into_iter().map(|e| e.payload).collect();
            let store = replay(snapshot, tail, latest);
            from_result(store).flat_map(move |store| {
              let head = store.head();
              commit::<_, (), HNil>(TRef::make(head))
                .map_err(|()| GraphError::Journal("could not create the head cell".to_owned()))
                .map(move |head| Graph {
                  inner: Arc::new(Inner {
                    config,
                    store: RwLock::new(store),
                    head,
                    write: Semaphore::new(1),
                    log,
                    snapshots,
                  }),
                })
            })
          })
      })
  }

  /// A graph in memory (tests, caches, ephemeral agents).
  pub fn memory(config: GraphConfig) -> Effect<Graph, GraphError> {
    Self::open(config, MemoryEventStore::<Tx>::new(), None)
  }

  /// A graph in directory `dir`: the journal `graph.jsonl` and the snapshots `snapshots.json`
  /// (one writer process).
  pub fn file(dir: impl AsRef<Path>, config: GraphConfig) -> Effect<Graph, GraphError> {
    let dir = dir.as_ref().to_path_buf();
    suspend(
      move || match FileJournal::<Tx>::open(dir.join("graph.jsonl")) {
        Ok(journal) => {
          let snapshots: Snapshots = Arc::new(FileSnapshotStore::<GraphSnapshot>::new(
            dir.join("snapshots.json"),
          ));
          Self::open(config, journal, Some(snapshots))
        }
        Err(e) => fail(GraphError::from(e)),
      },
    )
  }

  /// A graph in a SQL database (PostgreSQL, SQLite): the `id_effect_events` journal and
  /// snapshot tables, created if missing.
  pub fn sql(client: Arc<dyn SqlClient>, config: GraphConfig) -> Effect<Graph, GraphError> {
    let journal = SqlEventJournal::<Tx>::new(Arc::clone(&client));
    let snapshots = SqlSnapshotStore::<GraphSnapshot>::new(client);
    let (j, s) = (journal.clone(), snapshots.clone());
    journal
      .create_table()
      .flat_map(move |()| s.create_table())
      .map_err(GraphError::from)
      .flat_map(move |()| {
        let snapshots: Snapshots = Arc::new(snapshots);
        Self::open(config, j, Some(snapshots))
      })
  }

  /// A layer providing [`Graph::memory`].
  pub fn memory_layer(config: GraphConfig) -> Layer<GraphEnv, GraphError> {
    Layer::effect(move || Self::memory(config.clone()).map(|g| hlist![g]))
  }

  /// A layer providing [`Graph::file`].
  pub fn file_layer(dir: impl AsRef<Path>, config: GraphConfig) -> Layer<GraphEnv, GraphError> {
    let dir = dir.as_ref().to_path_buf();
    Layer::effect(move || Self::file(&dir, config.clone()).map(|g| hlist![g]))
  }

  /// A layer providing [`Graph::sql`].
  pub fn sql_layer(client: Arc<dyn SqlClient>, config: GraphConfig) -> Layer<GraphEnv, GraphError> {
    Layer::effect(move || Self::sql(Arc::clone(&client), config.clone()).map(|g| hlist![g]))
  }

  fn read(&self) -> std::sync::RwLockReadGuard<'_, Store> {
    self
      .inner
      .store
      .read()
      .unwrap_or_else(PoisonError::into_inner)
  }

  /// The writer this graph writes as.
  pub fn writer(&self) -> &WriterId {
    &self.inner.config.writer
  }

  /// The log position of the last transaction (`Cursor(0)`: empty).
  pub fn head(&self) -> Cursor {
    Cursor(self.read().head())
  }

  /// The latest record time seen.
  pub fn clock(&self) -> Hlc {
    self.read().clock()
  }

  /// The schema in force.
  pub fn schema(&self) -> Schema {
    self.read().schema().clone()
  }

  /// Commits `draft` as this graph's writer, into its space `draft.space()`.
  pub fn transact(&self, draft: TxDraft) -> Effect<TxReceipt, GraphError> {
    let writer = self.inner.config.writer.clone();
    self.transact_as(writer, draft)
  }

  /// Commits `draft` as `writer` (a server writing for an authenticated remote writer, whose
  /// space it is; the caller has checked that `writer` may write it).
  pub fn transact_as(&self, writer: WriterId, draft: TxDraft) -> Effect<TxReceipt, GraphError> {
    let g = self.clone();
    let step = now_ms(&self.inner.config.clock).flat_map(move |now| {
      let minted = {
        let store = g.read();
        let hlc = store.clock().tick(now);
        draft
          .mint(&writer, hlc)
          .map_err(GraphError::from)
          .and_then(|(tx, ids)| store.check(&tx).map(|()| (tx, ids, store.head())))
      };
      from_result(minted).flat_map(move |(tx, ids, head)| {
        let receipt_tx = tx.id.clone();
        g.append(head, vec![tx])
          .map(move |position| TxReceipt::new(receipt_tx, position, ids))
      })
    });
    self.inner.write.with_permit(step)
  }

  /// Appends `txs` after position `expected`, then indexes them and moves the head. Runs under
  /// the write permit; the append and the index update are one uninterruptible step.
  fn append(&self, expected: u64, txs: Vec<Tx>) -> Effect<u64, GraphError> {
    let g = self.clone();
    let n = txs.len() as u64;
    let applied = txs.clone();
    self
      .inner
      .log
      .append_expected(&self.inner.config.stream, expected, &txs)
      .map_err(GraphError::from)
      .flat_map(move |_| {
        let position = {
          let mut store = g
            .inner
            .store
            .write()
            .unwrap_or_else(PoisonError::into_inner);
          for tx in applied {
            store.apply(tx);
          }
          store.head()
        };
        let snapshot = g.snapshot_due(expected, n);
        commit::<_, GraphError, HNil>(g.inner.head.write_stm(position))
          .flat_map(move |()| snapshot)
          .map(move |()| position)
      })
      .uninterruptible()
  }

  /// A snapshot when the cadence is crossed by positions `after+1 ..= after+n` (best effort: a
  /// failed save is skipped, the next one retries).
  fn snapshot_due(&self, after: u64, n: u64) -> Effect<(), GraphError> {
    let crossed = self
      .inner
      .config
      .snapshot_every
      .is_some_and(|every| (after + n) / every > after / every);
    if crossed {
      self.snapshot().catch(|_| succeed(()))
    } else {
      succeed(())
    }
  }

  /// Saves a snapshot of every transaction held now (no-op without a snapshot store).
  pub fn snapshot(&self) -> Effect<(), GraphError> {
    let Some(snapshots) = self.inner.snapshots.clone() else {
      return succeed(());
    };
    let snapshot = {
      let store = self.read();
      Snapshot {
        stream_id: self.inner.config.stream.clone(),
        version: store.head(),
        state: GraphSnapshot {
          txs: store.all_txs(),
        },
      }
    };
    suspend(move || snapshots.save(&snapshot).map_err(GraphError::from))
  }

  /// Adds transactions written elsewhere (set union: transactions already held are skipped, so
  /// merging is commutative and idempotent). They are checked for consistency, not against
  /// the schema: they were checked where they were written.
  pub fn merge(&self, txs: Vec<Tx>) -> Effect<MergeReport, GraphError> {
    let g = self.clone();
    let step = suspend(move || {
      let checked = {
        let store = g.read();
        let mut fresh: Vec<Tx> = Vec::new();
        let mut skipped = 0;
        let mut result = Ok(());
        for tx in txs {
          match store.check_merge(&tx) {
            Ok(true) if !fresh.iter().any(|f| f.id == tx.id) => fresh.push(tx),
            Ok(true) => match fresh.iter().find(|f| f.id == tx.id) {
              Some(f) if *f != tx => {
                result = Err(InvalidTx::Divergent(tx.id.to_string()).into());
                break;
              }
              _ => skipped += 1,
            },
            Ok(false) => skipped += 1,
            Err(e) => {
              result = Err(e);
              break;
            }
          }
        }
        result.map(|()| (fresh, skipped, store.head()))
      };
      from_result(checked).flat_map(move |(fresh, skipped, head)| {
        let added = fresh.len();
        if fresh.is_empty() {
          return succeed(MergeReport {
            added,
            skipped,
            head: Cursor(head),
          });
        }
        g.append(head, fresh).map(move |position| MergeReport {
          added,
          skipped,
          head: Cursor(position),
        })
      })
    });
    self.inner.write.with_permit(step)
  }

  /// The transactions after `after`, at most `limit`, with their positions (what another
  /// graph [`merge`](Self::merge)s to catch up).
  pub fn transactions(&self, after: Cursor, limit: usize) -> Effect<Vec<(Cursor, Tx)>, GraphError> {
    let g = self.clone();
    suspend(move || {
      let txs = g.read().txs_after(after.0, limit);
      succeed(
        txs
          .into_iter()
          .map(|(p, tx)| (Cursor(p), (*tx).clone()))
          .collect(),
      )
    })
  }

  /// The point `as_of` resolves to now (valid time "now" is the later of the clock and the
  /// newest record time, so a statement just written is visible at once).
  fn point(store: &Store, as_of: AsOf, now: u64, position: u64) -> Point {
    let now = Timestamp::of_hlc(Hlc::new(now, 0)).max(Timestamp::of_hlc(store.clock()));
    Point {
      valid: as_of.valid.unwrap_or(now),
      recorded: as_of.recorded.unwrap_or(Hlc::MAX),
      position,
    }
  }

  /// Runs `query` at its point in time.
  pub fn query(&self, query: Query) -> Effect<Rows, GraphError> {
    self.query_scoped(None, query)
  }

  /// Runs `query` seeing only the spaces of `scope` (a remote reader's).
  pub fn query_in(&self, scope: Scope, query: Query) -> Effect<Rows, GraphError> {
    self.query_scoped(Some(Arc::new(scope)), query)
  }

  fn query_scoped(&self, scope: Option<Arc<Scope>>, query: Query) -> Effect<Rows, GraphError> {
    let g = self.clone();
    now_ms(&self.inner.config.clock).flat_map(move |now| {
      let rows = Plan::new(&query)
        .map_err(GraphError::from)
        .and_then(|plan| {
          let store = g.read();
          let point = Self::point(&store, query.point(), now, store.head());
          Ok(plan.run(&store.view_in(point, scope.as_deref()))?)
        });
      from_result(rows)
    })
  }

  /// The graph as RDF 1.2 N-Quads at `as_of` ([`nquads`](crate::nquads)).
  pub fn export_nquads(&self, as_of: AsOf) -> Effect<String, GraphError> {
    let g = self.clone();
    now_ms(&self.inner.config.clock).map(move |now| {
      let store = g.read();
      let point = Self::point(&store, as_of, now, store.head());
      nquads::export(&store.view(point))
    })
  }

  /// The answer to `query` and then its changes, one [`Change`] per transaction that changes
  /// it, resumable after a cursor.
  ///
  /// Without `after` the first change adds the whole current answer. With `after` (the cursor
  /// of the last change a caller saw) it is the difference between the answer at that position
  /// and now, so a reconnecting caller catches up without a full reload. The stream never ends;
  /// it fails only with a [`GraphError::Query`] (a query that cannot be planned) or
  /// [`InvalidTx::CursorAhead`].
  ///
  /// The watch is incremental (ADR 0022 §6 step 2): for a query without negation or aggregates
  /// (recursion included), a transaction that only adds statements is applied to the kept
  /// answer, and only the statements it adds are joined. A retraction, a negation, an aggregate
  /// or an interval boundary that valid time "now" passed re-evaluates the query and emits the
  /// difference. The changes are the same either way.
  pub fn watch(&self, query: Query, after: Option<Cursor>) -> Stream<Change, GraphError> {
    watch_stream(succeed(self.clone()), None, query, after)
  }

  /// [`watch`](Self::watch) in any environment `R` (a server's call environment).
  #[cfg_attr(not(feature = "rpc"), allow(dead_code))]
  pub(crate) fn watch_env<R: Send + Sync + 'static>(
    &self,
    scope: Option<Scope>,
    query: Query,
    after: Option<Cursor>,
  ) -> Stream<Change, GraphError, R> {
    watch_stream(succeed(self.clone()), scope.map(Arc::new), query, after)
  }

  /// [`watch`](Self::watch) seeing only the spaces of `scope` (a remote reader's).
  pub fn watch_in(
    &self,
    scope: Scope,
    query: Query,
    after: Option<Cursor>,
  ) -> Stream<Change, GraphError> {
    watch_stream(succeed(self.clone()), Some(Arc::new(scope)), query, after)
  }

  /// The first change of a watch, and the live answer it continues from.
  fn first_change(
    &self,
    scope: Option<Arc<Scope>>,
    query: &Query,
    after: Option<Cursor>,
  ) -> Effect<(Change, Live), GraphError> {
    let (g, query) = (self.clone(), query.clone());
    now_ms(&self.inner.config.clock).flat_map(move |now| {
      let first = Plan::new(&query)
        .map_err(GraphError::from)
        .and_then(|plan| {
          let store = g.read();
          let head = store.head();
          let as_of = query.point();
          let at_head = Self::point(&store, as_of, now, head);
          match after {
            None => {
              let live = Live::start(plan, scope, &store, at_head)?;
              let change = Change {
                cursor: Cursor(head),
                added: live.rows().rows.clone(),
                removed: Vec::new(),
              };
              Ok((change, live))
            }
            Some(c) if c.0 > head => Err(InvalidTx::CursorAhead { cursor: c.0, head }.into()),
            Some(c) => {
              let mut live =
                Live::start(plan, scope, &store, Self::point(&store, as_of, now, c.0))?;
              let (added, removed, _) = live.advance(&store, at_head)?;
              let change = Change {
                cursor: Cursor(head),
                added,
                removed,
              };
              Ok((change, live))
            }
          }
        });
      from_result(first)
    })
  }

  /// Waits until the head passes the live answer's position, then the change since it
  /// (looping over transactions that do not change the answer).
  fn next_change(&self, as_of: AsOf, live: Live) -> Effect<(Change, Live), GraphError> {
    let g = self.clone();
    let cursor = live.point().position;
    let moved = self.inner.head.read_stm::<GraphError>().flat_map(move |h| {
      if h > cursor {
        Stm::succeed(h)
      } else {
        Stm::retry()
      }
    });
    commit::<_, GraphError, HNil>(moved)
      .flat_map({
        let clock = self.inner.config.clock.clone();
        move |_| now_ms(&clock)
      })
      .flat_map(move |now| {
        let mut live = live;
        let step = {
          let store = g.read();
          let head = store.head();
          live
            .advance(&store, Self::point(&store, as_of, now, head))
            .map(|(added, removed, _)| (head, added, removed))
            .map_err(GraphError::from)
        };
        from_result(step).flat_map(move |(head, added, removed)| {
          if added.is_empty() && removed.is_empty() {
            g.next_change(as_of, live)
          } else {
            succeed((
              Change {
                cursor: Cursor(head),
                added,
                removed,
              },
              live,
            ))
          }
        })
      })
  }
}

enum WatchState<R> {
  Start(
    Effect<Graph, GraphError, R>,
    Option<Arc<Scope>>,
    Query,
    Option<Cursor>,
  ),
  Live(Graph, AsOf, Box<Live>),
}

/// A watch over the graph `graph` yields (a ready value, or read from `R`).
fn watch_stream<R: Send + Sync + 'static>(
  graph: Effect<Graph, GraphError, R>,
  scope: Option<Arc<Scope>>,
  query: Query,
  after: Option<Cursor>,
) -> Stream<Change, GraphError, R> {
  Stream::unfold_effect(
    WatchState::Start(graph, scope, query, after),
    |state| match state {
      WatchState::Start(graph, scope, query, after) => graph.flat_map(move |g| {
        let as_of = query.point();
        g.first_change(scope, &query, after)
          .map(move |(change, live)| Some((change, WatchState::Live(g, as_of, Box::new(live)))))
          .any_env::<R>()
      }),
      WatchState::Live(g, as_of, live) => g
        .next_change(as_of, *live)
        .map(move |(change, live)| Some((change, WatchState::Live(g, as_of, Box::new(live)))))
        .any_env::<R>(),
    },
  )
}

/// [`Graph::transact`] via the [`Graph`] in `R`.
pub fn transact<R, I>(draft: TxDraft) -> Effect<TxReceipt, GraphError, R>
where
  R: Selector<Graph, I> + HList + Send + Sync + 'static,
{
  need::<Graph>().flat_map(move |g| g.transact(draft).any_env::<R>())
}

/// [`Graph::query`] via the [`Graph`] in `R`.
pub fn query<R, I>(query: Query) -> Effect<Rows, GraphError, R>
where
  R: Selector<Graph, I> + HList + Send + Sync + 'static,
{
  need::<Graph>().flat_map(move |g| g.query(query).any_env::<R>())
}

/// [`Graph::watch`] via the [`Graph`] in `R`: `Stream<Change, GraphError, R>`.
pub fn watch<R, I>(query: Query, after: Option<Cursor>) -> Stream<Change, GraphError, R>
where
  R: Selector<Graph, I> + HList + Send + Sync + 'static,
{
  watch_stream(need::<Graph>().map(|g| (*g).clone()), None, query, after)
}
