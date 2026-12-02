//! `PgNotifications` live (feature `pg`, e11): notify-to-subscriber latency, resubscribe after
//! the listening connection is killed, and the wake-up feed.
//!
//! One `postgres` container per test binary. Without Docker the tests print `SKIP` and pass,
//! unless `ID_EFFECT_REQUIRE_PG=1` or `ID_EFFECT_REQUIRE_DOCKER=1` (CI).
#![cfg(feature = "pg")]

use std::time::{Duration, Instant};

use id_effect::{Cause, Effect, Exit, HNil, Never, WakeSignal, sync};
use id_effect_sql::pg::{
  Notification, PgNotifications, PgPoolConfig, PgSqlClient, pg_pool_from_config,
};
use id_effect_sql::{SqlClient, SqlValue};
use id_effect_test::{ContainerError, Postgres, Shared, docker_available};
use id_effect_tokio::TokioRuntime;
use tokio::sync::mpsc;

static PG: Shared<Postgres> = Shared::new(Postgres::new);

fn required() -> bool {
  ["ID_EFFECT_REQUIRE_PG", "ID_EFFECT_REQUIRE_DOCKER"]
    .iter()
    .any(|var| std::env::var(var).is_ok_and(|v| v == "1"))
}

async fn run<A: Send + 'static, E: Send + std::fmt::Debug + 'static>(eff: Effect<A, E>) -> A {
  match TokioRuntime::current().expect("tokio").run(eff).await {
    Exit::Success(a) => a,
    Exit::Failure(Cause::Fail(e)) => panic!("failed: {e:?}"),
    Exit::Failure(c) => panic!("unexpected cause: {c:?}"),
  }
}

async fn client(test: &str) -> Option<PgSqlClient> {
  if let Err(e) = docker_available() {
    assert!(!required(), "{test}: PostgreSQL cannot start: {e}");
    eprintln!("SKIP {test}: {e} (ID_EFFECT_REQUIRE_PG=1 to require it)");
    return None;
  }
  let pg = match TokioRuntime::current()
    .unwrap()
    .run(PG.get::<ContainerError, _>())
    .await
  {
    Exit::Success(pg) => pg,
    other => panic!("{test}: PostgreSQL container: {other:?}"),
  };
  let pool = pg_pool_from_config(PgPoolConfig::from_url(pg.url()))
    .await
    .expect("pool");
  Some(PgSqlClient::new(pool))
}

async fn notify(db: &PgSqlClient, channel: &str, payload: &str) {
  // `execute`: `pg_notify` returns `void`, which a row decode refuses.
  run(db.execute(
    "SELECT pg_notify($1, $2)",
    &[
      SqlValue::Text(channel.into()),
      SqlValue::Text(payload.into()),
    ],
  ))
  .await;
}

/// Drains `listener`'s stream on a background task; each notification arrives with the instant
/// the subscriber received it.
fn subscribe(listener: &PgNotifications) -> mpsc::UnboundedReceiver<(Notification, Instant)> {
  let (tx, rx) = mpsc::unbounded_channel();
  let drained = listener.stream().run_for_each(move |n| {
    let tx = tx.clone();
    sync(move || {
      let _ = tx.send((n, Instant::now()));
    })
  });
  tokio::spawn(TokioRuntime::current().unwrap().run(drained));
  rx
}

/// Sends on `channel` until the subscriber hears one (the first pull connects and listens),
/// then discards what was heard.
async fn until_listening(
  db: &PgSqlClient,
  channel: &str,
  rx: &mut mpsc::UnboundedReceiver<(Notification, Instant)>,
) {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    notify(db, channel, "prime").await;
    if tokio::time::timeout(Duration::from_millis(200), rx.recv())
      .await
      .is_ok()
    {
      break;
    }
    assert!(
      Instant::now() < deadline,
      "{channel}: the listener never started"
    );
  }
  tokio::time::sleep(Duration::from_millis(100)).await;
  while rx.try_recv().is_ok() {}
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notification_reaches_the_subscriber_within_50_ms() {
  let Some(db) = client("latency").await else {
    return;
  };
  let listener = PgNotifications::new(db.pool().clone(), ["e11_latency"]);
  let mut rx = subscribe(&listener);
  until_listening(&db, "e11_latency", &mut rx).await;
  let mut latencies = Vec::with_capacity(20);
  for i in 0..20 {
    let payload = format!("n{i}");
    let sent = Instant::now();
    notify(&db, "e11_latency", &payload).await;
    let (n, received) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("a notification within 5 s")
      .expect("the stream is alive");
    assert_eq!(
      (n.channel.as_str(), n.payload.as_str()),
      ("e11_latency", payload.as_str())
    );
    latencies.push(received.duration_since(sent));
  }
  latencies.sort();
  let (median, p95, worst) = (latencies[10], latencies[18], latencies[19]);
  eprintln!(
    "notify-to-subscriber latency over 20: median {median:?}, p95 {p95:?}, worst {worst:?}"
  );
  // The latency the listener gives: the median, so that one sample delayed by a loaded CI
  // runner (the whole suite runs in parallel) cannot fail it. 25 ms worst case measured on an
  // idle machine.
  assert!(
    median < Duration::from_millis(50),
    "median latency {median:?} (p95 {p95:?}, worst {worst:?})"
  );
  // Every notification still arrives promptly, not at a poll or reconnect interval.
  assert!(worst < Duration::from_secs(1), "worst latency {worst:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listener_resubscribes_after_its_connection_is_killed() {
  let Some(db) = client("reconnect").await else {
    return;
  };
  let listener = PgNotifications::new(db.pool().clone(), ["e11_reconnect"])
    .with_reconnect_delay(Duration::from_millis(50));
  let signal = WakeSignal::new();
  let _feed = listener.wake(signal.clone());
  let mut rx = subscribe(&listener);
  until_listening(&db, "e11_reconnect", &mut rx).await;
  let seen = signal.generation();
  // Kill every backend listening on the channel (the stream's and the wake feed's).
  let killed: Vec<id_effect_sql::SqlRow> = run(db.query(
    "SELECT pg_terminate_backend(pid) AS killed FROM pg_stat_activity \
     WHERE pid <> pg_backend_pid() AND query ILIKE 'LISTEN%'",
    &[],
  ))
  .await;
  assert!(!killed.is_empty(), "no listening backend found to kill");
  // After the reconnect the stream hears the channel again.
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    notify(&db, "e11_reconnect", "after").await;
    if let Ok(Some((n, _))) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
      && n.payload == "after"
    {
      break;
    }
    assert!(
      Instant::now() < deadline,
      "no notification after the reconnect"
    );
  }
  // The wake feed fired too (on its reconnect and on the notifications).
  let woke = TokioRuntime::current()
    .unwrap()
    .run(
      signal
        .wait_since::<HNil>(seen)
        .timeout(Duration::from_secs(5)),
    )
    .await;
  assert_eq!(woke, Exit::<Option<()>, Never>::Success(Some(())));
}
