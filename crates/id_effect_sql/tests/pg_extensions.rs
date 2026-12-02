//! PostgreSQL extensions of 0.13.1 (e10), live: array and pgvector values, `-- no-transaction`
//! migrations (`CREATE INDEX CONCURRENTLY`), `PgSqlClient::copy_in`, and the TimescaleDB preset
//! (features `migrate`, `pg`).
//!
//! One `pgvector/pgvector` container per test binary (`id_effect_test::Shared<Postgres>`), a
//! fresh database per test. Without Docker the tests print `SKIP` and pass, unless
//! `ID_EFFECT_REQUIRE_PG=1` or `ID_EFFECT_REQUIRE_DOCKER=1` (CI).
#![cfg(all(feature = "migrate", feature = "pg"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use id_effect::{Cause, Effect, Exit, Stream};
use id_effect_sql::migrate::Migrator;
use id_effect_sql::pg::{COPY_BATCH_ROWS, PgPoolConfig, PgSqlClient, pg_pool_from_config};
use id_effect_sql::{
  FromSqlValue, SqlArray, SqlClient, SqlError, SqlType, SqlValue, ToSqlValue, Vector,
};
use id_effect_test::{ContainerError, Postgres, PostgresContainer, Shared, docker_available};
use id_effect_tokio::TokioRuntime;

static PGVECTOR: Shared<Postgres> = Shared::new(Postgres::pgvector);
static TIMESCALE: Shared<Postgres> = Shared::new(Postgres::timescaledb);

fn required() -> bool {
  ["ID_EFFECT_REQUIRE_PG", "ID_EFFECT_REQUIRE_DOCKER"]
    .iter()
    .any(|var| std::env::var(var).is_ok_and(|v| v == "1"))
}

async fn run<A: Send + 'static>(eff: Effect<A, SqlError>) -> Result<A, SqlError> {
  match TokioRuntime::current().expect("tokio").run(eff).await {
    Exit::Success(a) => Ok(a),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(c) => panic!("unexpected cause: {c:?}"),
  }
}

async fn connect(url: &str) -> PgSqlClient {
  let pool = pg_pool_from_config(PgPoolConfig::from_url(url))
    .await
    .expect("pool");
  PgSqlClient::new(pool)
}

async fn container(shared: &'static Shared<Postgres>, test: &str) -> Option<PostgresContainer> {
  if let Err(e) = docker_available() {
    assert!(!required(), "{test}: PostgreSQL cannot start: {e}");
    eprintln!("SKIP {test}: {e} (ID_EFFECT_REQUIRE_PG=1 to require it)");
    return None;
  }
  let runtime = TokioRuntime::current().expect("tokio");
  match runtime.run(shared.get::<ContainerError, _>()).await {
    Exit::Success(pg) => Some(pg),
    other => panic!("{test}: PostgreSQL container: {other:?}"),
  }
}

/// A client on a fresh database of `shared`'s container, or `None` (skip).
async fn fresh_db(shared: &'static Shared<Postgres>, test: &str) -> Option<PgSqlClient> {
  let pg = container(shared, test).await?;
  static NEXT: AtomicUsize = AtomicUsize::new(0);
  let database = format!(
    "ext_{}_{}",
    std::process::id(),
    NEXT.fetch_add(1, Ordering::Relaxed)
  );
  let admin = connect(&pg.url()).await;
  run(admin.execute(&format!("CREATE DATABASE {database}"), &[]))
    .await
    .expect("CREATE DATABASE");
  let _ = TokioRuntime::current()
    .expect("tokio")
    .run(admin.close())
    .await;
  Some(connect(&pg.url_for(&database)).await)
}

#[tokio::test(flavor = "multi_thread")]
async fn arrays_round_trip_with_their_element_types_and_nulls() {
  let Some(db) = fresh_db(&PGVECTOR, "arrays").await else {
    return;
  };
  run(db.execute(
    "CREATE TABLE a (ints INT4[], tags TEXT[], at TIMESTAMPTZ[], ids UUID[], empty INT8[])",
    &[],
  ))
  .await
  .unwrap();
  let at = id_effect_sql::jiff::Timestamp::from_second(1_700_000_000).unwrap();
  let id = id_effect_sql::uuid::Uuid::from_u128(7);
  let row = [
    SqlArray::of([Some(1_i32), None, Some(3)]).to_sql_value(),
    SqlArray::of(["a b".to_owned(), "c,\"d\"".to_owned()]).to_sql_value(),
    SqlArray::of([at]).to_sql_value(),
    SqlArray::of([id]).to_sql_value(),
    SqlArray::of(Vec::<i64>::new()).to_sql_value(),
  ];
  run(db.execute("INSERT INTO a VALUES ($1, $2, $3, $4, $5)", &row))
    .await
    .unwrap();
  let rows = run(db.query("SELECT ints, tags, at, ids, empty FROM a", &[]))
    .await
    .unwrap();
  let r = &rows[0];
  let ints = r.get::<SqlArray>("ints").unwrap();
  assert_eq!(ints.element(), SqlType::I32);
  assert_eq!(
    ints.decode::<Option<i32>>().unwrap(),
    [Some(1), None, Some(3)]
  );
  assert_eq!(
    r.get::<SqlArray>("tags")
      .unwrap()
      .decode::<String>()
      .unwrap(),
    ["a b", "c,\"d\""]
  );
  assert_eq!(
    r.get::<SqlArray>("at")
      .unwrap()
      .decode::<id_effect_sql::jiff::Timestamp>()
      .unwrap(),
    [at]
  );
  assert_eq!(
    r.get::<SqlArray>("ids")
      .unwrap()
      .decode::<id_effect_sql::uuid::Uuid>()
      .unwrap(),
    [id]
  );
  let empty = r.get::<SqlArray>("empty").unwrap();
  assert_eq!((empty.element(), empty.items().len()), (SqlType::I64, 0));
  // `= ANY($1)` with a bound array.
  let any = run(db.query("SELECT count(*)::INT8 AS n FROM a WHERE 3 = ANY(ints)", &[]))
    .await
    .unwrap();
  assert_eq!(any[0].get::<i64>("n").unwrap(), 1);
  let bound = run(db.query(
    "SELECT 2 = ANY($1) AS hit",
    &[SqlArray::of([1_i32, 2]).to_sql_value()],
  ))
  .await
  .unwrap();
  assert!(bound[0].get::<bool>("hit").unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn vectors_round_trip_and_order_by_distance() {
  let Some(db) = fresh_db(&PGVECTOR, "vectors").await else {
    return;
  };
  run(db.execute("CREATE EXTENSION IF NOT EXISTS vector", &[]))
    .await
    .unwrap();
  run(db.execute(
    "CREATE TABLE items (id INT8 PRIMARY KEY, embedding vector(3))",
    &[],
  ))
  .await
  .unwrap();
  for (id, v) in [
    (1_i64, [1.0, 0.0, 0.0]),
    (2, [0.0, 1.0, 0.0]),
    (3, [0.9, 0.1, 0.0]),
  ] {
    run(db.execute(
      "INSERT INTO items VALUES ($1, $2)",
      &[SqlValue::I64(id), Vector(v.to_vec()).to_sql_value()],
    ))
    .await
    .unwrap();
  }
  let rows = run(db.query(
    "SELECT id, embedding FROM items ORDER BY embedding <-> $1 LIMIT 2",
    &[SqlValue::Vector(vec![1.0, 0.0, 0.0])],
  ))
  .await
  .unwrap();
  let ids: Vec<i64> = rows.iter().map(|r| r.get::<i64>("id").unwrap()).collect();
  assert_eq!(ids, [1, 3]);
  assert_eq!(
    rows[1].value("embedding").unwrap().sql_type(),
    SqlType::Vector
  );
  assert_eq!(
    Vector::from_sql_value(rows[0].value("embedding").unwrap()).unwrap(),
    Vector(vec![1.0, 0.0, 0.0])
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vector_without_the_extension_is_a_typed_error() {
  let Some(db) = fresh_db(&PGVECTOR, "vector_missing").await else {
    return;
  };
  let err = run(db.query("SELECT $1 AS v", &[SqlValue::Vector(vec![1.0])]))
    .await
    .unwrap_err();
  assert_eq!(
    err,
    SqlError::ExtensionMissing {
      extension: "vector".into()
    }
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_no_transaction_migration_creates_an_index_concurrently() {
  let Some(db) = fresh_db(&PGVECTOR, "no_tx_migration").await else {
    return;
  };
  let migrator = Migrator::from_files([
    ("0001_t.sql", "CREATE TABLE t (id INT8, name TEXT)"),
    (
      "0002_t_name.up.sql",
      "-- no-transaction\nCREATE INDEX CONCURRENTLY IF NOT EXISTS t_name ON t (name)",
    ),
    (
      "0002_t_name.down.sql",
      "-- no-transaction\nDROP INDEX CONCURRENTLY IF EXISTS t_name",
    ),
  ])
  .unwrap();
  let client: Arc<dyn SqlClient> = Arc::new(db.clone());
  let applied = TokioRuntime::current()
    .unwrap()
    .run(migrator.run_on(Arc::clone(&client)))
    .await;
  assert!(
    matches!(applied, Exit::Success(ref v) if v == &[1, 2]),
    "{applied:?}"
  );
  let index = "SELECT count(*)::INT8 AS n FROM pg_indexes WHERE indexname = 't_name'";
  let n = |rows: Vec<id_effect_sql::SqlRow>| rows[0].get::<i64>("n").unwrap();
  assert_eq!(n(run(db.query(index, &[])).await.unwrap()), 1);
  // Recorded under the lock: a second run applies nothing.
  let again = TokioRuntime::current()
    .unwrap()
    .run(migrator.run_on(Arc::clone(&client)))
    .await;
  assert!(
    matches!(again, Exit::Success(ref v) if v.is_empty()),
    "{again:?}"
  );
  // And the no-transaction down script drops it concurrently.
  let reverted = TokioRuntime::current()
    .unwrap()
    .run(migrator.revert_on(client, 1))
    .await;
  assert!(
    matches!(reverted, Exit::Success(ref v) if v == &[2]),
    "{reverted:?}"
  );
  assert_eq!(n(run(db.query(index, &[])).await.unwrap()), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn copy_in_loads_a_stream_in_batches_and_aborts_on_failure() {
  let Some(db) = fresh_db(&PGVECTOR, "copy_in").await else {
    return;
  };
  run(db.execute(
    "CREATE TABLE events (id INT8, name TEXT, payload BYTEA, tags TEXT[])",
    &[],
  ))
  .await
  .unwrap();
  let total = COPY_BATCH_ROWS * 3 + 7;
  let rows = Stream::from_iterable((0..total).map(|i| {
    vec![
      SqlValue::I64(i as i64),
      if i % 10 == 0 {
        SqlValue::Null
      } else {
        SqlValue::Text(format!("e\t{i}\n"))
      },
      SqlValue::Bytes(vec![0, 1, 255]),
      SqlArray::of(["x y".to_owned()]).to_sql_value(),
    ]
  }));
  let copied = run(db.copy_in("events", &["id", "name", "payload", "tags"], rows))
    .await
    .unwrap();
  assert_eq!(copied, total as u64);
  let check = run(db.query(
    "SELECT count(*)::INT8 AS n, count(name)::INT8 AS named FROM events",
    &[],
  ))
  .await
  .unwrap();
  assert_eq!(check[0].get::<i64>("n").unwrap(), total as i64);
  assert_eq!(
    check[0].get::<i64>("named").unwrap(),
    (total - total.div_ceil(10)) as i64
  );
  let one = run(db.query("SELECT name, payload, tags FROM events WHERE id = 1", &[]))
    .await
    .unwrap();
  assert_eq!(one[0].get::<String>("name").unwrap(), "e\t1\n");
  assert_eq!(one[0].get::<Vec<u8>>("payload").unwrap(), [0, 1, 255]);
  assert_eq!(
    one[0]
      .get::<SqlArray>("tags")
      .unwrap()
      .decode::<String>()
      .unwrap(),
    ["x y"]
  );

  // A stream failing after a full batch has been sent: nothing of this copy is committed.
  run(db.execute("TRUNCATE events", &[])).await.unwrap();
  let failing = Stream::from_iterable((0..COPY_BATCH_ROWS * 2).map(|i| {
    vec![
      SqlValue::I64(i as i64),
      SqlValue::Null,
      SqlValue::Null,
      SqlValue::Null,
    ]
  }))
  .concat(Stream::fail(SqlError::Unsupported(
    "producer failed".into(),
  )));
  let err = run(db.copy_in("events", &["id", "name", "payload", "tags"], failing))
    .await
    .unwrap_err();
  assert_eq!(err, SqlError::Unsupported("producer failed".into()));
  let left = run(db.query("SELECT count(*)::INT8 AS n FROM events", &[]))
    .await
    .unwrap();
  assert_eq!(left[0].get::<i64>("n").unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_timescaledb_preset_creates_a_hypertable() {
  let Some(db) = fresh_db(&TIMESCALE, "timescaledb").await else {
    return;
  };
  run(db.execute("CREATE EXTENSION IF NOT EXISTS timescaledb", &[]))
    .await
    .unwrap();
  run(db.execute(
    "CREATE TABLE metrics (at TIMESTAMPTZ NOT NULL, value FLOAT8)",
    &[],
  ))
  .await
  .unwrap();
  let made = run(db.query(
    "SELECT create_hypertable('metrics', 'at')::TEXT AS made",
    &[],
  ))
  .await
  .unwrap();
  assert!(made[0].get::<String>("made").unwrap().contains("metrics"));
}
