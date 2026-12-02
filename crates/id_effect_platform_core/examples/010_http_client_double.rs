//! An application written against the `HttpClient` port, run with a test double and checked
//! against the default `SsrfPolicy`. The same code runs with the reqwest client
//! (`id_effect_platform`) or the browser's `fetch` (`id_effect_platform_web`).

use id_effect::{Effect, Exit, fail, succeed};
use id_effect_platform_core::error::HttpError;
use id_effect_platform_core::http::{
  HttpBody, HttpClient, HttpClientEnv, HttpRequest, HttpResponse, SsrfPolicy,
  StreamingHttpResponse, execute, execute_stream, provide_http_client,
};

/// Answers every request with its own URL.
struct Echo;

impl HttpClient for Echo {
  fn execute(&self, req: HttpRequest) -> Effect<HttpResponse, HttpError> {
    succeed(HttpResponse {
      status: 200,
      headers: vec![],
      body: req.url.into_bytes(),
    })
  }

  fn execute_stream(&self, req: HttpRequest) -> Effect<StreamingHttpResponse, HttpError> {
    if req.url.is_empty() {
      return fail(HttpError::InvalidRequest("empty url".into()));
    }
    succeed(StreamingHttpResponse {
      status: 200,
      headers: vec![],
      body: HttpBody::from_bytes(req.url.as_bytes(), 4),
    })
  }
}

fn main() {
  let Exit::Success(res) = execute::<HttpClientEnv, _>(HttpRequest::get("https://example.com/a"))
    .provide_layer(provide_http_client(Echo))
    .block_on()
  else {
    panic!("request failed");
  };
  println!(
    "buffered: {} {}",
    res.status,
    String::from_utf8_lossy(&res.body)
  );

  let Exit::Success(streamed) =
    execute_stream::<HttpClientEnv, _>(HttpRequest::get("https://example.com/b"))
      .provide_layer(provide_http_client(Echo))
      .block_on()
  else {
    panic!("request failed");
  };
  let Exit::Success(body) = streamed.body.collect().block_on() else {
    panic!("body failed");
  };
  println!("streamed: {}", String::from_utf8_lossy(&body));

  let policy = SsrfPolicy::default();
  for url in [
    "https://example.com/",
    "http://169.254.169.254/latest",
    "file:///etc/passwd",
  ] {
    match policy.check_url(url) {
      Ok(()) => println!("allowed: {url}"),
      Err(blocked) => println!("refused: {url}: {blocked}"),
    }
  }
}
