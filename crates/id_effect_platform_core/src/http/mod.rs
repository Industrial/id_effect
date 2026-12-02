//! The portable HTTP port: [`HttpClient`] and its request, response and body types.
//!
//! The capability is [`HttpClientService`]; [`provide_http_client`] is the [`Layer`] that
//! provides an implementation ([`HttpClientEnv`]), and [`execute`] / [`execute_stream`] call it
//! from an effect. Implementations live elsewhere: the reqwest client (native) in
//! `id_effect_platform`, the `fetch` client (browser) in `id_effect_platform_web`, and test
//! doubles in your own code. Which destinations a client may reach is the [`SsrfPolicy`]
//! ([`ssrf`]).

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use futures::lock::Mutex;
use id_effect::{BoxFuture, Effect, HCons, HList, HNil, Layer, Selector, from_async, hlist, need};

use crate::error::HttpError;

pub mod ssrf;

pub use ssrf::{IpCidr, SsrfBlocked, SsrfPolicy};

/// HTTP verb for [`HttpRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpMethod {
  /// GET
  Get,
  /// POST
  Post,
  /// PUT
  Put,
  /// DELETE
  Delete,
  /// PATCH
  Patch,
}

impl HttpMethod {
  /// The method's name as sent on the wire (`"GET"`, `"POST"`, …).
  pub fn as_str(&self) -> &'static str {
    match self {
      Self::Get => "GET",
      Self::Post => "POST",
      Self::Put => "PUT",
      Self::Delete => "DELETE",
      Self::Patch => "PATCH",
    }
  }
}

/// Minimal portable HTTP request description.
#[derive(Clone, Debug)]
pub struct HttpRequest {
  /// HTTP method.
  pub method: HttpMethod,
  /// Full URL string.
  pub url: String,
  /// `(name, value)` header pairs.
  pub headers: Vec<(String, String)>,
  /// Optional request body.
  pub body: Option<Vec<u8>>,
  /// Per-request timeout (applied on top of client defaults).
  pub timeout: Option<Duration>,
  /// Maximum response body bytes to buffer in memory (default [`HttpRequest::DEFAULT_MAX_BODY_BYTES`]).
  pub max_body_bytes: Option<usize>,
}

impl HttpRequest {
  /// Default cap for buffered response bodies (10 MiB).
  pub const DEFAULT_MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

  /// GET without body.
  #[inline]
  pub fn get(url: impl Into<String>) -> Self {
    Self {
      method: HttpMethod::Get,
      url: url.into(),
      headers: Vec::new(),
      body: None,
      timeout: None,
      max_body_bytes: None,
    }
  }

  /// POST with body bytes.
  #[inline]
  pub fn post(url: impl Into<String>, body: Vec<u8>) -> Self {
    Self {
      method: HttpMethod::Post,
      url: url.into(),
      headers: Vec::new(),
      body: Some(body),
      timeout: None,
      max_body_bytes: None,
    }
  }

  /// The response body cap in force: [`max_body_bytes`](Self::max_body_bytes), else
  /// [`DEFAULT_MAX_BODY_BYTES`](Self::DEFAULT_MAX_BODY_BYTES).
  #[inline]
  pub fn max_body(&self) -> usize {
    self.max_body_bytes.unwrap_or(Self::DEFAULT_MAX_BODY_BYTES)
  }
}

/// Buffered HTTP response (MVP — full body in memory).
#[derive(Clone, Debug)]
pub struct HttpResponse {
  /// Status code.
  pub status: u16,
  /// `(name, value)` headers (lowercased names not guaranteed).
  pub headers: Vec<(String, String)>,
  /// Response body bytes.
  pub body: Vec<u8>,
}

/// A transport's live response body, read chunk by chunk by an [`HttpBody`].
///
/// An implementation enforces the request's body cap as chunks arrive and fails with
/// [`HttpError::BodyTooLarge`]. After `pull` returns `Ok(None)` or an error, the [`HttpBody`]
/// never calls it again.
pub trait HttpBodySource: Send + 'static {
  /// The next chunk, `None` at the end of the body.
  fn pull(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, HttpError>>;
}

/// Where an [`HttpBody`] pulls its chunks from.
enum BodySource {
  /// Ready chunks (test doubles, buffered bodies).
  Chunks(VecDeque<Vec<u8>>),
  /// A transport's live body.
  Live(Box<dyn HttpBodySource>),
  /// Exhausted (or failed: a failed body yields no further chunks).
  Done,
}

impl BodySource {
  /// The next chunk, `None` at the end.
  async fn pull(&mut self) -> Result<Option<Vec<u8>>, HttpError> {
    let out = match self {
      Self::Chunks(q) => return Ok(q.pop_front()),
      Self::Done => return Ok(None),
      Self::Live(src) => match src.pull().await {
        Ok(Some(chunk)) => return Ok(Some(chunk)),
        other => other,
      },
    };
    *self = Self::Done;
    out
  }

  /// The rest of the body in one buffer (stops at the first failed chunk).
  async fn read_to_end(&mut self) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    while let Some(chunk) = self.pull().await? {
      out.extend_from_slice(&chunk);
    }
    Ok(out)
  }
}

/// A pull-based HTTP response body: successive byte chunks read on demand as effects.
///
/// Reading is lazy and backpressured: a live body ([`HttpBodySource`]) reads one transport chunk
/// per [`next_chunk`](Self::next_chunk), and [`collect`](Self::collect) reads to the end. The
/// request's [`max_body_bytes`](HttpRequest::max_body_bytes) cap is enforced by the transport as
/// chunks arrive ([`HttpError::BodyTooLarge`]); after a failed chunk the body yields nothing
/// more.
pub struct HttpBody {
  src: Arc<Mutex<BodySource>>,
}

impl std::fmt::Debug for HttpBody {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("HttpBody").finish_non_exhaustive()
  }
}

impl HttpBody {
  fn from_body_source(src: BodySource) -> Self {
    Self {
      src: Arc::new(Mutex::new(src)),
    }
  }

  /// A body with no chunks.
  #[inline]
  pub fn empty() -> Self {
    Self::from_body_source(BodySource::Done)
  }

  /// A body yielding `chunks` in order (test doubles).
  #[inline]
  pub fn from_chunks(chunks: impl IntoIterator<Item = Vec<u8>>) -> Self {
    Self::from_body_source(BodySource::Chunks(chunks.into_iter().collect()))
  }

  /// A buffered body split into chunks of `chunk_size` bytes (at least 1).
  #[inline]
  pub fn from_bytes(body: &[u8], chunk_size: usize) -> Self {
    Self::from_chunks(body.chunks(chunk_size.max(1)).map(<[u8]>::to_vec))
  }

  /// A body read from a transport's live `source` (an [`HttpClient`] implementation's
  /// streaming response).
  #[inline]
  pub fn from_source(source: impl HttpBodySource) -> Self {
    Self::from_body_source(BodySource::Live(Box::new(source)))
  }

  /// The next chunk, or `None` once the body is exhausted.
  pub fn next_chunk(&self) -> Effect<Option<Vec<u8>>, HttpError> {
    let src = Arc::clone(&self.src);
    from_async(move || async move { src.lock().await.pull().await })
  }

  /// Reads the rest of the body into one buffer.
  pub fn collect(self) -> Effect<Vec<u8>, HttpError> {
    from_async(move || async move { self.src.lock().await.read_to_end().await })
  }
}

/// HTTP response whose body is read chunk by chunk ([`HttpBody`]).
#[derive(Debug)]
pub struct StreamingHttpResponse {
  /// Status code.
  pub status: u16,
  /// `(name, value)` headers.
  pub headers: Vec<(String, String)>,
  /// Chunked response body.
  pub body: HttpBody,
}

/// A buffered [`HttpResponse`]'s body as an [`HttpBody`] of `chunk_size`-byte chunks.
#[inline]
pub fn response_body_stream(resp: &HttpResponse, chunk_size: usize) -> HttpBody {
  HttpBody::from_bytes(&resp.body, chunk_size)
}

/// Capability: execute portable HTTP requests as [`Effect`] values.
pub trait HttpClient: Send + Sync + 'static {
  /// Execute `req` and return a buffered response.
  fn execute(&self, req: HttpRequest) -> Effect<HttpResponse, HttpError>;

  /// Execute `req` and return a response whose body is read on demand.
  fn execute_stream(&self, req: HttpRequest) -> Effect<StreamingHttpResponse, HttpError>;
}

/// The [`HttpClient`] capability: a shared handle to the installed implementation.
#[derive(Clone)]
pub struct HttpClientService(pub Arc<dyn HttpClient>);

impl HttpClientService {
  /// Wrap `client` as the capability.
  #[inline]
  pub fn new(client: impl HttpClient) -> Self {
    Self(Arc::new(client))
  }
}

impl std::ops::Deref for HttpClientService {
  type Target = dyn HttpClient;

  fn deref(&self) -> &Self::Target {
    &*self.0
  }
}

impl std::fmt::Debug for HttpClientService {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_tuple("HttpClientService")
      .field(&"<dyn HttpClient>")
      .finish()
  }
}

/// The minimal typed environment holding only [`HttpClientService`] (the output of the HTTP
/// layers).
pub type HttpClientEnv = HCons<HttpClientService, HNil>;

/// An [`HttpClientEnv`] wrapping `client` (for `.provide_all(..)` in tests and entry points).
#[inline]
pub fn http_client_env(client: impl HttpClient) -> HttpClientEnv {
  hlist![HttpClientService::new(client)]
}

/// A [`Layer`] providing `client` as the [`HttpClientService`] capability (test doubles, a
/// configured client).
#[inline]
pub fn provide_http_client<E: Send + 'static>(client: impl HttpClient) -> Layer<HttpClientEnv, E> {
  Layer::succeed(http_client_env(client))
}

/// Execute using the [`HttpClientService`] in `R`.
#[inline]
pub fn execute<R, I>(req: HttpRequest) -> Effect<HttpResponse, HttpError, R>
where
  R: Selector<HttpClientService, I> + HList,
{
  need::<HttpClientService>().flat_map(move |client| client.execute(req).narrow())
}

/// Streamed execute using the [`HttpClientService`] in `R`.
#[inline]
pub fn execute_stream<R, I>(req: HttpRequest) -> Effect<StreamingHttpResponse, HttpError, R>
where
  R: Selector<HttpClientService, I> + HList,
{
  need::<HttpClientService>().flat_map(move |client| client.execute_stream(req).narrow())
}

#[cfg(test)]
mod tests {
  use super::*;
  use id_effect::{Cause, Exit};

  fn run_blocking<A: Send + 'static>(eff: Effect<A, HttpError>) -> Result<A, HttpError> {
    match eff.block_on() {
      Exit::Success(a) => Ok(a),
      Exit::Failure(Cause::Fail(e)) => Err(e),
      Exit::Failure(c) => panic!("unexpected cause: {c:?}"),
    }
  }

  mod http_request {
    use super::*;

    #[test]
    fn get_sets_get_method_and_empty_optional_fields() {
      let r = HttpRequest::get("https://a.test/");
      assert_eq!(r.method, HttpMethod::Get);
      assert_eq!(r.url, "https://a.test/");
      assert!(r.headers.is_empty());
      assert!(r.body.is_none());
      assert!(r.timeout.is_none());
      assert!(r.max_body_bytes.is_none());
      assert_eq!(r.max_body(), HttpRequest::DEFAULT_MAX_BODY_BYTES);
    }

    #[test]
    fn post_sets_post_method_and_body() {
      let body = vec![1, 2, 3];
      let mut r = HttpRequest::post("https://a.test/p", body.clone());
      assert_eq!(r.method, HttpMethod::Post);
      assert_eq!(r.body, Some(body));
      r.max_body_bytes = Some(7);
      assert_eq!(r.max_body(), 7);
    }

    #[test]
    fn default_max_body_bytes_constant_is_ten_mib() {
      assert_eq!(HttpRequest::DEFAULT_MAX_BODY_BYTES, 10 * 1024 * 1024);
    }

    #[test]
    fn method_names() {
      let names: Vec<_> = [
        HttpMethod::Get,
        HttpMethod::Post,
        HttpMethod::Put,
        HttpMethod::Delete,
        HttpMethod::Patch,
      ]
      .iter()
      .map(HttpMethod::as_str)
      .collect();
      assert_eq!(names, ["GET", "POST", "PUT", "DELETE", "PATCH"]);
    }
  }

  mod http_body {
    use super::*;

    #[test]
    fn from_bytes_splits_into_chunks_in_order() {
      let body = HttpBody::from_bytes(&[1, 2, 3, 4, 5], 2);
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), Some(vec![1, 2]));
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), Some(vec![3, 4]));
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), Some(vec![5]));
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), None);
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), None);
    }

    #[test]
    fn collect_reads_the_rest() {
      let body = HttpBody::from_chunks([vec![1], vec![2, 3]]);
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), Some(vec![1]));
      assert_eq!(run_blocking(body.collect()).unwrap(), vec![2, 3]);
    }

    #[test]
    fn empty_and_zero_chunk_size() {
      assert!(
        run_blocking(HttpBody::empty().collect())
          .unwrap()
          .is_empty()
      );
      let body = HttpBody::from_bytes(&[9, 8], 0);
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), Some(vec![9]));
      assert!(format!("{body:?}").contains("HttpBody"));
    }

    #[test]
    fn response_body_stream_streams_the_buffered_body() {
      let resp = HttpResponse {
        status: 200,
        headers: vec![],
        body: vec![1, 2, 3],
      };
      let collected = run_blocking(response_body_stream(&resp, 0).collect()).unwrap();
      assert_eq!(collected, vec![1, 2, 3]);
    }

    /// A live source yielding two chunks and then failing.
    struct Flaky(u8);

    impl HttpBodySource for Flaky {
      fn pull(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, HttpError>> {
        self.0 += 1;
        let n = self.0;
        Box::pin(async move {
          match n {
            1 | 2 => Ok(Some(vec![n])),
            _ => Err(HttpError::BodyTooLarge { len: 3, max: 2 }),
          }
        })
      }
    }

    #[test]
    fn a_live_source_is_read_until_it_fails_and_then_yields_nothing() {
      let body = HttpBody::from_source(Flaky(0));
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), Some(vec![1]));
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), Some(vec![2]));
      assert!(matches!(
        run_blocking(body.next_chunk()),
        Err(HttpError::BodyTooLarge { len: 3, max: 2 })
      ));
      assert_eq!(run_blocking(body.next_chunk()).unwrap(), None);
    }

    #[test]
    fn collect_stops_at_a_failed_chunk() {
      let body = HttpBody::from_source(Flaky(0));
      assert!(run_blocking(body.collect()).is_err());
    }
  }

  mod capability {
    use super::*;
    use id_effect::{fail, succeed};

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
          body: HttpBody::from_bytes(req.url.as_bytes(), 3),
        })
      }
    }

    #[test]
    fn execute_and_execute_stream_use_the_provided_service() {
      let env = http_client_env(Echo);
      let res = run_blocking(execute(HttpRequest::get("e://x")).provide_all(env.clone())).unwrap();
      assert_eq!(res.body, b"e://x");
      let streamed =
        run_blocking(execute_stream(HttpRequest::get("e://stream")).provide_all(env.clone()))
          .unwrap();
      assert_eq!(
        run_blocking(streamed.body.collect()).unwrap(),
        b"e://stream"
      );
      let err = run_blocking(execute_stream(HttpRequest::get("")).provide_all(env)).unwrap_err();
      assert!(matches!(err, HttpError::InvalidRequest(_)));
    }

    #[test]
    fn provide_http_client_layer_supplies_the_capability() {
      let program = execute::<HttpClientEnv, _>(HttpRequest::get("e://layer"))
        .provide_layer(provide_http_client(Echo));
      assert_eq!(run_blocking(program).unwrap().body, b"e://layer");
    }

    #[test]
    fn service_debug_and_deref() {
      let svc = HttpClientService::new(Echo);
      assert!(format!("{svc:?}").contains("HttpClientService"));
      let res = run_blocking(svc.execute(HttpRequest::get("e://deref"))).unwrap();
      assert_eq!(res.status, 200);
    }
  }
}
