//! Atlas Lite's answers over the scripted feed, now and as of earlier times.

use atlas_lite::{
  AtlasError, Event, Waiting, demo_feed, open, open_per_host, record, record_all, waiting_on,
  waiting_on_at,
};
use id_effect_kit::id_effect::testing::run_test;
use id_effect_kit::id_effect::{Cause, Effect, Exit};
use id_effect_kit::statement_graph::{Graph, Timestamp};

fn run<A: Send + 'static>(eff: Effect<A, AtlasError>) -> Result<A, AtlasError> {
  match run_test(eff) {
    Exit::Success(a) => Ok(a),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(other) => panic!("died or interrupted: {other:?}"),
  }
}

fn fleet() -> Graph {
  let g = run(open("atlas-test")).unwrap();
  run(record_all(&g, demo_feed())).unwrap();
  g
}

fn requests(ws: &[Waiting]) -> Vec<&str> {
  ws.iter().map(|w| w.request.as_str()).collect()
}

#[test]
fn what_is_waiting_on_me_now() {
  let g = fleet();
  let tom = run(waiting_on(&g, "tom")).unwrap();
  // req-1 was allowed, req-2's session ended; req-4 waits on another operator.
  assert_eq!(
    tom,
    [Waiting {
      host: "drakkar".into(),
      agent: "claude-3".into(),
      request: "req-3".into(),
      command: "nix build".into(),
    }]
  );
  assert_eq!(requests(&run(waiting_on(&g, "ops")).unwrap()), ["req-4"]);
  assert!(run(waiting_on(&g, "nobody")).unwrap().is_empty());
}

#[test]
fn what_was_waiting_on_me_then() {
  let g = fleet();
  let at = |t| {
    let mut r: Vec<String> = requests(&run(waiting_on_at(&g, "tom", Timestamp(t))).unwrap())
      .into_iter()
      .map(str::to_owned)
      .collect();
    r.sort();
    r
  };
  assert!(at(1_999).is_empty());
  assert_eq!(at(2_050), ["req-1"]);
  assert_eq!(at(2_250), ["req-1", "req-2", "req-3"]);
  assert_eq!(at(3_050), ["req-2", "req-3"]);
  assert_eq!(at(3_100), ["req-3"]);
}

#[test]
fn open_requests_per_host() {
  let g = fleet();
  assert_eq!(run(open_per_host(&g)).unwrap(), [("drakkar".to_owned(), 2)]);
}

#[test]
fn events_about_unknown_things_are_refused() {
  let g = run(open("atlas-test")).unwrap();
  let err = run(record(&g, Event::agent("claude-9", "nowhere", 1))).unwrap_err();
  assert_eq!(
    err,
    AtlasError::Unknown {
      what: "Host",
      key: "nowhere".into()
    }
  );
  assert_eq!(err.to_string(), "unknown Host \"nowhere\"");
  assert!(matches!(
    run(open("not a writer")),
    Err(AtlasError::Writer(_))
  ));
}
