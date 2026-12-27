//! The graph on the SQL journal and snapshot tables (in-memory SQLite): it survives reopening
//! on the same database, from the snapshot and the tail.

use std::sync::Arc;

use id_effect::{Effect, Exit};
use id_effect_graph::{
  Cursor, Graph, GraphConfig, GraphError, PredDecl, Query, TxDraft, ValueType, WriterId, edge, v,
};
use id_effect_sql::SqlClient;
use id_effect_sql::sqlite::{SqlitePoolConfig, SqliteSqlClient, sqlite_pool_from_config};
use id_effect_tokio::TokioRuntime;

async fn run<A: Send + 'static>(eff: Effect<A, GraphError>) -> A {
  match TokioRuntime::current().expect("tokio").run(eff).await {
    Exit::Success(a) => a,
    Exit::Failure(cause) => panic!("graph failed: {cause:?}"),
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sql_graph_reopens_from_its_tables() {
  let pool = sqlite_pool_from_config(SqlitePoolConfig::memory())
    .await
    .expect("sqlite");
  let client: Arc<dyn SqlClient> = Arc::new(SqliteSqlClient::new(pool));
  let config = GraphConfig::new(WriterId::new("db-host").unwrap())
    .with_stream("fleet-graph")
    .snapshot_every(2);
  let g = run(Graph::sql(Arc::clone(&client), config.clone())).await;
  let mut schema = TxDraft::schema();
  schema.declare_kind("Host");
  schema.declare_predicate(
    PredDecl::new("name")
      .subject_kind("Host")
      .value(ValueType::Str),
  );
  run(g.transact(schema)).await;
  for name in ["mimir", "drakkar"] {
    let mut d = TxDraft::new("fleet");
    let h = d.entity("Host");
    d.assert(h, "name", name);
    run(g.transact(d)).await;
  }
  drop(g);
  let reopened = run(Graph::sql(client, config)).await;
  assert_eq!(reopened.head(), Cursor(3));
  let rows = run(reopened.query(Query::find([v("n")]).when(edge(v("_h"), "name", v("n"))))).await;
  let names: Vec<String> = rows.rows.iter().map(|r| r.0[0].to_string()).collect();
  assert_eq!(names, ["\"drakkar\"", "\"mimir\""]);
}
