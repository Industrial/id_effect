//! The ports through the crate's public API: a test double behind the HTTP capability, the SSRF
//! policy's URL checks, and the clock and random ports.

use id_effect::{Cause, Effect, Exit, succeed};
use id_effect_platform_core::error::HttpError;
use id_effect_platform_core::http::{
  HttpBody, HttpClient, HttpClientEnv, HttpMethod, HttpRequest, HttpResponse, SsrfPolicy,
  StreamingHttpResponse, execute, execute_stream, http_client_env, provide_http_client,
};
use id_effect_platform_core::uri::parse_uri;
use id_effect_platform_core::{Clock, RandomService, SystemClock};

fn run<A: Send + 'static>(eff: Effect<A, HttpError>) -> Result<A, HttpError> {
  match eff.block_on() {
    Exit::Success(a) => Ok(a),
    Exit::Failure(Cause::Fail(e)) => Err(e),
    Exit::Failure(c) => panic!("unexpected cause: {c:?}"),
  }
}

/// Refuses what the policy refuses, else answers with the method name.
struct Guarded(SsrfPolicy);

impl HttpClient for Guarded {
  fn execute(&self, req: HttpRequest) -> Effect<HttpResponse, HttpError> {
    if let Err(blocked) = self.0.check_url(&req.url) {
      return id_effect::fail(HttpError::InvalidRequest(blocked.to_string()));
    }
    succeed(HttpResponse {
      status: 200,
      headers: vec![("x-method".into(), req.method.as_str().into())],
      body: Vec::new(),
    })
  }

  fn execute_stream(&self, req: HttpRequest) -> Effect<StreamingHttpResponse, HttpError> {
    succeed(StreamingHttpResponse {
      status: 200,
      headers: vec![],
      body: HttpBody::from_bytes(req.url.as_bytes(), 1),
    })
  }
}

#[test]
fn a_guarded_double_refuses_private_destinations() {
  let layer = || provide_http_client(Guarded(SsrfPolicy::default()));
  let ok = run(
    execute::<HttpClientEnv, _>(HttpRequest::get("https://example.com/")).provide_layer(layer()),
  )
  .unwrap();
  assert_eq!(ok.headers[0].1, "GET");
  let err = run(
    execute::<HttpClientEnv, _>(HttpRequest::get("http://10.0.0.1/admin")).provide_layer(layer()),
  )
  .unwrap_err();
  assert!(err.to_string().contains("SSRF"), "{err}");
}

#[test]
fn streaming_through_the_environment() {
  let env = http_client_env(Guarded(SsrfPolicy::default()));
  let mut req = HttpRequest::get("abc");
  req.method = HttpMethod::Put;
  let res = run(execute_stream(req).provide_all(env)).unwrap();
  assert_eq!(run(res.body.next_chunk()).unwrap(), Some(b"a".to_vec()));
  assert_eq!(run(res.body.collect()).unwrap(), b"bc");
}

#[test]
fn uri_helpers_and_ports() {
  assert_eq!(
    parse_uri("https://a.example/x").unwrap().host(),
    Some("a.example")
  );
  let clock = SystemClock;
  assert!(clock.now() <= clock.now());
  let random = RandomService::new(id_effect::Random::seeded(1));
  let mut buf = [0u8; 4];
  random.fill_bytes(&mut buf).unwrap();
  assert_ne!(random.next_u64().unwrap(), random.next_u64().unwrap());
}
