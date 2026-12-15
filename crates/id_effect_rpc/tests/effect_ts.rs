//! Effect TS v4.2.1 and legacy RPC calls on the shared HTTP endpoint.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::IntoResponse as _;
use http_body_util::BodyExt as _;
use id_effect::{DynEnv, Never, Stream, fail, sleep, succeed};
use id_effect_axum::{RequestCaps, route::GuardFuture};
use id_effect_rpc::batch::BatchConfig;
use id_effect_rpc::registry::RouteGuard;
use id_effect_rpc::service::types;
use id_effect_rpc::{Procedure, RpcErrorUnion, RpcGroup, RpcPrincipal, RpcServer};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const PATH: &str = "/rpc";

#[derive(RpcErrorUnion)]
enum LookupError {
  #[rpc(status = 404)]
  Missing { key: i64 },
}

struct Staff;

impl RouteGuard for Staff {
  fn policy(&self) -> &str {
    "staff"
  }

  fn check<'a>(&'a self, parts: &'a Parts) -> GuardFuture<'a> {
    let authorized = parts.headers.get("x-staff").is_some_and(|v| v == "yes");
    Box::pin(async move {
      if authorized {
        Ok(())
      } else {
        Err(StatusCode::UNAUTHORIZED.into_response())
      }
    })
  }
}

struct Caller(&'static str);

fn fixture() -> (RpcGroup, Arc<AtomicUsize>) {
  let mut group = RpcGroup::new();
  group.query(
    Procedure::query("Items.get").public(),
    types::i64(),
    types::string(),
    |key: i64, _env: &mut DynEnv| {
      if key < 0 {
        fail(LookupError::Missing { key })
      } else {
        succeed(format!("first:{key}"))
      }
    },
  );
  group.query(
    Procedure::query("Items.get").version(2).public(),
    types::i64(),
    types::string(),
    |key: i64, _env: &mut DynEnv| succeed::<_, Never, _>(format!("second:{key}")),
  );
  let added = Arc::new(AtomicUsize::new(0));
  let count = added.clone();
  group.mutation(
    Procedure::mutation("Items.add").guard(Staff),
    types::string(),
    types::string(),
    move |name: String, env: &mut DynEnv| {
      let caller = env.try_get::<Caller>().expect("request capability");
      count.fetch_add(1, Ordering::SeqCst);
      succeed::<_, Never, _>(format!("{}:{name}", caller.0))
    },
  );
  group.query(
    Procedure::query("Items.wait").public(),
    types::unit(),
    types::unit(),
    |(), _env: &mut DynEnv| sleep::<Never, DynEnv>(Duration::from_secs(60)),
  );
  group.server_stream(
    Procedure::server_stream("Items.watch").public(),
    types::unit(),
    types::i64(),
    |(), _env: &mut DynEnv| succeed::<_, Never, _>(Stream::from_iterable([1])),
  );
  (group, added)
}

fn request(id: Value, tag: &str, payload: Value) -> Value {
  json!({"_tag":"Request", "id":id, "tag":tag, "payload":payload, "headers":[]})
}

fn post(path: &str, body: Value) -> Request<Body> {
  post_raw(path, body.to_string())
}

fn post_raw(path: &str, body: impl Into<Body>) -> Request<Body> {
  Request::post(path)
    .header("content-type", "application/json")
    .header("x-rpc", "1")
    .body(body.into())
    .unwrap()
}

async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, HeaderMap, Value) {
  let (parts, body) = app.clone().oneshot(request).await.unwrap().into_parts();
  let bytes = body.collect().await.unwrap().to_bytes();
  let body = if bytes.is_empty() {
    Value::Null
  } else {
    serde_json::from_slice(&bytes).unwrap()
  };
  (parts.status, parts.headers, body)
}

#[tokio::test]
async fn single_exits_use_the_selected_version_and_preserve_ids_and_typed_failures() {
  let (group, _) = fixture();
  let app = RpcServer::new(group)
    .mount_default()
    .with_state(DynEnv::new());

  let numeric = request(json!(0), "Items.get@1", json!(3));
  let mut numeric = post(PATH, numeric);
  numeric
    .headers_mut()
    .insert("x-rpc-version", HeaderValue::from_static("2"));
  let (status, _, value) = send(&app, numeric).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    value,
    json!([{"_tag":"Exit", "requestId":0, "exit":{"_tag":"Success", "value":"first:3"}}])
  );

  let latest = request(json!(0), "Items.get@2", json!(3));
  let (status, _, value) = send(&app, post(PATH, latest)).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(value[0]["exit"]["value"], "second:3");

  let typed = request(json!("method:1"), "Items.get@1", json!(-2));
  let (status, _, value) = send(&app, post(PATH, typed)).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    value,
    json!([{"_tag":"Exit", "requestId":"method:1", "exit":{"_tag":"Failure", "cause":[{"_tag":"Fail", "error":{"_tag":"Missing", "key":-2}}]}}])
  );

  let invalid = request(json!(2), "Items.get@1", json!("three"));
  let (status, _, value) = send(&app, post(PATH, invalid)).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    value[0]["exit"]["cause"][0]["error"]["_tag"],
    "InvalidInput"
  );

  let (status, _, value) = send(&app, post("/rpc/Items.get", json!(3))).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    value,
    json!({"tag":"Items.get", "exit":{"_tag":"Success", "value":"second:3"}})
  );

  let legacy = json!({"id":7, "tag":"Items.get", "payload":3, "_tag":"client metadata"});
  let (status, _, value) = send(&app, post(PATH, legacy.clone())).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    value,
    json!({"id":7, "tag":"Items.get", "exit":{"_tag":"Success", "value":"second:3"}})
  );
  let legacy_v1 = json!({"id":8, "tag":"Items.get", "v":1, "payload":3});
  let (status, _, batch) = send(&app, post(PATH, json!([legacy, legacy_v1]))).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(batch[0], value);
  assert_eq!(batch[1]["exit"]["value"], "first:3");
}

#[tokio::test]
async fn actual_headers_capabilities_and_idempotency_apply_to_native_mutations() {
  let (group, added) = fixture();
  let app = RpcServer::new(group)
    .mount_default()
    .with_state(DynEnv::new());

  let mut spoofed = request(json!(0), "Items.add@1", json!("pear"));
  spoofed["headers"] = json!([["x-rpc", "1"], ["x-staff", "yes"]]);
  let mut missing_header = post(PATH, spoofed.clone());
  missing_header.headers_mut().remove("x-rpc");
  let (status, _, problem) = send(&app, missing_header).await;
  assert_eq!(status, StatusCode::FORBIDDEN);
  assert_eq!(problem["code"], "RpcHeaderRequired");
  assert_eq!(
    send(&app, post(PATH, spoofed)).await.0,
    StatusCode::UNAUTHORIZED
  );
  assert_eq!(added.load(Ordering::SeqCst), 0);

  let authorized = |body| {
    let mut request = post(PATH, body);
    let headers = request.headers_mut();
    headers.insert("x-staff", HeaderValue::from_static("yes"));
    headers.insert("idempotency-key", HeaderValue::from_static("add-item"));
    let mut caps = RequestCaps::new();
    caps.insert(Caller("ada"));
    request.extensions_mut().insert(caps);
    request
      .extensions_mut()
      .insert(RpcPrincipal("ada".to_owned()));
    request
  };
  let add = request(json!(0), "Items.add@1", json!("pear"));
  let (status, headers, first) = send(&app, authorized(add)).await;
  assert_eq!(status, StatusCode::OK);
  assert!(!headers.contains_key("idempotency-replayed"));
  assert_eq!(first[0]["exit"]["value"], "ada:pear");

  let retry = request(json!("retry"), "Items.add@1", json!("pear"));
  let (status, headers, replay) = send(&app, authorized(retry)).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(headers["idempotency-replayed"], "true");
  assert_eq!(replay[0]["requestId"], "retry");
  assert_eq!(replay[0]["exit"], first[0]["exit"]);
  let legacy = json!({"id":9, "tag":"Items.add", "v":1, "payload":"pear"});
  let (status, headers, replay) = send(&app, authorized(legacy)).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(headers["idempotency-replayed"], "true");
  assert_eq!(replay["id"], 9);
  assert_eq!(replay["exit"], first[0]["exit"]);

  let conflict = request(json!(1), "Items.add@1", json!("apple"));
  let (status, _, problem) = send(&app, authorized(conflict)).await;
  assert_eq!(status, StatusCode::CONFLICT);
  assert_eq!(problem["code"], "IdempotencyKeyReused");
  assert_eq!(added.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn native_scope_refuses_unsupported_messages_and_keeps_body_and_time_limits() {
  let (group, _) = fixture();
  let server = RpcServer::new(group);
  let oversized = server
    .clone()
    .with_max_body_bytes(16)
    .mount_default()
    .with_state(DynEnv::new());
  let short_batch = server
    .clone()
    .with_batch_config(BatchConfig::new().with_max_calls(1))
    .mount_default()
    .with_state(DynEnv::new());
  let app = server
    .with_max_deadline(Duration::from_millis(10))
    .mount_default()
    .with_state(DynEnv::new());
  let one = request(json!(0), "Items.get@1", json!(1));
  assert_eq!(
    send(&oversized, post(PATH, one.clone())).await.0,
    StatusCode::PAYLOAD_TOO_LARGE
  );
  assert_eq!(
    send(&app, post(PATH, json!([one.clone()]))).await.0,
    StatusCode::BAD_REQUEST
  );
  let legacy = json!({"id":1,"tag":"Items.get","payload":1});
  let mixed = json!([legacy, one.clone()]);
  assert_eq!(
    send(&app, post(PATH, mixed.clone())).await.0,
    StatusCode::BAD_REQUEST
  );
  assert_eq!(
    send(&short_batch, post(PATH, mixed)).await.0,
    StatusCode::PAYLOAD_TOO_LARGE
  );
  for option in ["discard", "isNotification"] {
    let mut unsupported = one.clone();
    unsupported[option] = json!(true);
    assert_eq!(
      send(&app, post(PATH, unsupported)).await.0,
      StatusCode::BAD_REQUEST
    );
  }
  let unsupported = json!({"_tag":"Interrupt", "requestId":0});
  assert_eq!(
    send(&app, post(PATH, unsupported)).await.0,
    StatusCode::BAD_REQUEST
  );
  let streaming = request(json!(0), "Items.watch@1", Value::Null);
  assert_eq!(
    send(&app, post(PATH, streaming)).await.0,
    StatusCode::BAD_REQUEST
  );

  let timeout = request(json!(0), "Items.wait@1", Value::Null);
  let mut timeout = post(PATH, timeout);
  timeout
    .headers_mut()
    .insert("x-rpc-deadline-ms", HeaderValue::from_static("60000"));
  let (status, _, value) = send(&app, timeout).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    value[0]["exit"]["cause"][0]["error"]["_tag"],
    "DeadlineExceeded"
  );
}

#[tokio::test]
async fn malformed_native_tags_and_duplicate_markers_do_not_downgrade_to_legacy() {
  let (group, _) = fixture();
  let app = RpcServer::new(group)
    .mount_default()
    .with_state(DynEnv::new());
  for tag in [
    "Items.get",
    "Items.get@0",
    "Items.get@01",
    "Items.get@+1",
    "Items.get@1@2",
    "Items.get@4294967296",
  ] {
    let response = send(&app, post(PATH, request(json!(0), tag, json!(1)))).await;
    assert_eq!(response.0, StatusCode::BAD_REQUEST, "{tag}");
  }
  let unknown = request(json!(0), "Items.get@3", json!(1));
  let (status, _, problem) = send(&app, post(PATH, unknown)).await;
  assert_eq!(status, StatusCode::NOT_FOUND);
  assert_eq!(problem["version"], 3);

  for body in [
    r#"{"_tag":"Request","_tag":"legacy","id":1,"tag":"Items.get","payload":1,"headers":[]}"#,
    r#"{"_tag":null,"_tag":"Request","id":1,"tag":"Items.get","payload":1,"headers":[]}"#,
    r#"{"_t\u0061g":"Reque\u0073t","id":1,"tag":"Items.get","payload":1,"headers":[]}"#,
  ] {
    assert_eq!(
      send(&app, post_raw(PATH, body)).await.0,
      StatusCode::BAD_REQUEST
    );
  }
  let legacy = r#"{"_tag":42,"_tag":"legacy","id":1,"tag":"Items.get","payload":1}"#;
  assert_eq!(send(&app, post_raw(PATH, legacy)).await.0, StatusCode::OK);
}
