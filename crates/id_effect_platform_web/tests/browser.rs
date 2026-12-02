//! The fetch client and the random source in a real browser, with no network: `data:` URLs, the
//! test runner's own origin, and requests the SSRF policy refuses before `fetch` is called.
//! `cargo test -p id_effect_platform_web --target wasm32-unknown-unknown` with
//! `CHROMEDRIVER=chromedriver` or `GECKODRIVER=geckodriver` (the runner is set in
//! `.cargo/config.toml`).
#![cfg(target_arch = "wasm32")]

use id_effect::{Cause, Effect, Exit};
use id_effect_platform_web::error::HttpError;
use id_effect_platform_web::http::{
  HttpClient, HttpClientEnv, HttpRequest, SsrfPolicy, execute, execute_stream,
};
use id_effect_platform_web::{
  Clock, CryptoRandom, FetchHttpClient, Random, SystemClock, provide_fetch_http_client,
};
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

async fn run<A: Send + 'static>(eff: Effect<A, HttpError>) -> Result<A, HttpError> {
  match id_effect_wasm::runtime().run(eff).await {
    Exit::Success(a) => Ok(a),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(c) => panic!("unexpected cause: {c:?}"),
  }
}

fn invalid_request(r: Result<impl std::fmt::Debug, HttpError>) -> String {
  match r {
    Err(HttpError::InvalidRequest(msg)) => msg,
    other => panic!("expected InvalidRequest, got {other:?}"),
  }
}

#[wasm_bindgen_test]
async fn buffered_fetch_of_a_data_url() {
  let client = FetchHttpClient::dangerous_unguarded();
  let res = run(client.execute(HttpRequest::get("data:text/plain,hello%20fetch")))
    .await
    .unwrap();
  assert_eq!(res.status, 200);
  assert_eq!(res.body, b"hello fetch");
  assert!(
    res
      .headers
      .iter()
      .any(|(k, v)| k == "content-type" && v.starts_with("text/plain")),
    "{:?}",
    res.headers
  );
}

#[wasm_bindgen_test]
async fn streamed_fetch_reads_the_readable_stream() {
  let payload = "x".repeat(4096);
  let client = FetchHttpClient::dangerous_unguarded();
  let res = run(client.execute_stream(HttpRequest::get(format!("data:,{payload}"))))
    .await
    .unwrap();
  assert_eq!(res.status, 200);
  let first = run(res.body.next_chunk()).await.unwrap().expect("a chunk");
  assert!(!first.is_empty());
  let rest = run(res.body.collect()).await.unwrap();
  assert_eq!(first.len() + rest.len(), payload.len());
  let empty = run(client.execute(HttpRequest::get("data:,")))
    .await
    .unwrap();
  assert!(empty.body.is_empty());
}

#[wasm_bindgen_test]
async fn the_body_cap_holds_for_buffered_and_streamed_reads() {
  let client = FetchHttpClient::dangerous_unguarded();
  let mut req = HttpRequest::get(format!("data:,{}", "y".repeat(100)));
  req.max_body_bytes = Some(10);
  let err = run(client.execute(req.clone())).await.unwrap_err();
  assert!(
    matches!(err, HttpError::BodyTooLarge { max: 10, .. }),
    "{err:?}"
  );
  let streamed = run(client.execute_stream(req)).await.unwrap();
  let err = run(streamed.body.collect()).await.unwrap_err();
  assert!(
    matches!(err, HttpError::BodyTooLarge { max: 10, .. }),
    "{err:?}"
  );
}

#[wasm_bindgen_test]
async fn the_default_policy_refuses_other_schemes_and_private_literal_ips() {
  let client = FetchHttpClient::new();
  for url in [
    "data:text/plain,hi",
    "http://169.254.169.254/latest/meta-data/",
    "http://[::1]:8080/",
    "https://10.0.0.1/",
  ] {
    let msg = invalid_request(run(client.execute(HttpRequest::get(url))).await);
    assert!(msg.contains("SSRF"), "{url}: {msg}");
  }
}

#[wasm_bindgen_test]
async fn the_default_client_is_the_guarded_one() {
  let client = FetchHttpClient::default();
  assert_eq!(client.policy(), Some(&SsrfPolicy::default()));
  let msg = invalid_request(run(client.execute(HttpRequest::get("data:,x"))).await);
  assert!(msg.contains("SSRF"), "{msg}");
}

#[wasm_bindgen_test]
async fn a_rejected_fetch_is_an_invalid_request_naming_fetch() {
  // Port 1 is on every browser's blocked-port list: `fetch` rejects without connecting, the
  // same way it does for a network error or a CORS refusal.
  let client = FetchHttpClient::dangerous_unguarded();
  let msg = invalid_request(run(client.execute(HttpRequest::get("http://127.0.0.1:1/"))).await);
  assert!(
    msg.starts_with("fetch: ") && msg.len() > "fetch: ".len(),
    "{msg}"
  );
  let msg =
    invalid_request(run(client.execute_stream(HttpRequest::get("http://127.0.0.1:1/"))).await);
  assert!(msg.starts_with("fetch: "), "{msg}");
}

#[wasm_bindgen_test]
async fn relative_urls_are_resolved_against_the_page_and_checked() {
  // The test page is served from the runner's loopback origin.
  let msg =
    invalid_request(run(FetchHttpClient::new().execute(HttpRequest::get("/no-such-file"))).await);
  assert!(msg.contains("SSRF") && msg.contains("loopback"), "{msg}");
  let open = FetchHttpClient::with_policy(SsrfPolicy::new().dangerous_allow_private_networks());
  let res = run(open.execute(HttpRequest::get("/no-such-file"))).await;
  assert!(res.is_ok(), "{res:?}");
}

#[wasm_bindgen_test]
async fn an_allowed_host_is_fetched_over_http_with_its_headers() {
  // The runner serves the test page on the loopback address; allowing it lets the guarded
  // client make a real HTTP request with a request header and read the response's headers.
  let policy = SsrfPolicy::new().allow_hosts(["127.0.0.1", "localhost"]);
  let client = FetchHttpClient::with_policy(policy);
  let mut req = HttpRequest::get("/");
  req.headers = vec![("accept".into(), "text/html".into())];
  let res = run(client.execute_stream(req)).await.unwrap();
  assert_eq!(res.status, 200);
  assert!(!res.headers.is_empty());
  assert!(!run(res.body.collect()).await.unwrap().is_empty());
}

#[wasm_bindgen_test]
async fn invalid_urls_and_headers_are_invalid_requests() {
  let msg =
    invalid_request(run(FetchHttpClient::new().execute(HttpRequest::get("http://[::1"))).await);
  assert!(msg.contains("is not a URL"), "{msg}");
  let msg = invalid_request(
    run(FetchHttpClient::dangerous_unguarded().execute(HttpRequest::get("http://exa mple:99999/")))
      .await,
  );
  assert!(!msg.is_empty());
  let mut req = HttpRequest::get("data:,x");
  req.headers = vec![("bad name".into(), "v".into())];
  let msg = invalid_request(run(FetchHttpClient::dangerous_unguarded().execute(req)).await);
  assert!(msg.contains("bad header"), "{msg}");
}

#[wasm_bindgen_test]
async fn the_layer_provides_a_guarded_fetch_client() {
  let program = execute::<HttpClientEnv, _>(HttpRequest::get("data:,x"))
    .provide_layer(provide_fetch_http_client::<HttpError>());
  let msg = invalid_request(run(program).await);
  assert!(msg.contains("scheme `data`"), "{msg}");
  let program = execute_stream::<HttpClientEnv, _>(HttpRequest::get("file:///etc/passwd"))
    .provide_layer(id_effect_platform_web::provide_fetch_http_client_with::<
      HttpError,
    >(SsrfPolicy::default()));
  assert!(run(program).await.is_err());
}

#[wasm_bindgen_test]
fn crypto_random_fills_across_the_per_call_limit() {
  let mut big = vec![0u8; 70_000];
  CryptoRandom.fill_bytes(&mut big).unwrap();
  // 70 000 zero bytes from a working source has probability 2^-560000.
  assert!(big[65_536..].iter().any(|b| *b != 0));
  assert!(big[..65_536].iter().any(|b| *b != 0));
  assert_ne!(
    CryptoRandom.next_u64().unwrap(),
    CryptoRandom.next_u64().unwrap()
  );
}

#[wasm_bindgen_test]
fn the_system_clock_reads_performance_now_and_date_now() {
  let a = SystemClock.now();
  let b = SystemClock.now();
  assert!(b >= a);
  assert!(SystemClock.system_time() > id_effect::time::UNIX_EPOCH);
}
