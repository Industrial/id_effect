//! [`FetchHttpClient`]: the [`HttpClient`] port over the browser's `fetch`.

use std::sync::Arc;
use std::time::Duration;

use id_effect::observability::posture::record_dangerous;
use id_effect::{BoxFuture, Effect, from_async};
use id_effect_platform_core::error::HttpError;
use id_effect_platform_core::http::{
  HttpBody, HttpBodySource, HttpClient, HttpRequest, HttpResponse, SsrfPolicy,
  StreamingHttpResponse,
};
use send_wrapper::SendWrapper;
use url::Url;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
  AbortSignal, Headers, ReadableStreamDefaultReader, ReadableStreamReadResult, Request,
  RequestInit, RequestRedirect, Response, ResponseType,
};

use crate::js::{self, Global};

/// Posture id of [`FetchHttpClient::dangerous_unguarded`].
pub const DANGEROUS_UNGUARDED_FETCH_HTTP_CLIENT: &str =
  "id_effect_platform_web::FetchHttpClient::dangerous_unguarded";

/// An [`HttpError`] for a failure of `fetch` itself (the transport has no variant of its own).
fn fetch_error(msg: impl std::fmt::Display) -> HttpError {
  HttpError::InvalidRequest(format!("fetch: {msg}"))
}

/// The [`HttpClient`] port over the browser's `fetch` (a window or a worker).
///
/// A guarded client ([`new`](Self::new), [`with_policy`](Self::with_policy)) checks every URL
/// against its [`SsrfPolicy`] before `fetch` is called: the scheme is `http` or `https`, and a
/// literal-IP host is not in a forbidden range. A relative URL is resolved against
/// `location.href` first. The page cannot see the addresses the browser resolves a host name
/// to, so a name is not checked further; and since it cannot check a redirect's target either,
/// a guarded client does not follow redirects: a `3xx` answer fails with
/// [`HttpError::InvalidRequest`].
///
/// Every request has a deadline (the request's own [`HttpRequest::timeout`], else the client's,
/// 30 s by default) that covers reading the body. The body cap
/// ([`HttpRequest::max_body_bytes`]) is enforced as chunks arrive, and a declared
/// `Content-Length` over it fails before any body byte is read. A failure of `fetch` itself (a
/// network error, CORS, an abort) is an [`HttpError::InvalidRequest`] starting `fetch:`.
///
/// [`execute_stream`](HttpClient::execute_stream) reads the body through the response's
/// `ReadableStream`, one chunk per read.
#[derive(Clone, Debug)]
pub struct FetchHttpClient {
  ssrf: Option<Arc<SsrfPolicy>>,
  timeout: Duration,
}

impl Default for FetchHttpClient {
  /// [`FetchHttpClient::new`].
  fn default() -> Self {
    Self::new()
  }
}

impl FetchHttpClient {
  /// Default request deadline (30 s).
  pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

  /// A client guarded by [`SsrfPolicy::default`], with the default deadline.
  pub fn new() -> Self {
    Self::with_policy(SsrfPolicy::default())
  }

  /// A client guarded by `policy` (exemptions such as a same-origin API on a private address).
  pub fn with_policy(policy: SsrfPolicy) -> Self {
    Self {
      ssrf: Some(Arc::new(policy)),
      timeout: Self::DEFAULT_TIMEOUT,
    }
  }

  /// A client with no URL check: any scheme `fetch` accepts (`data:`, `blob:`), any host, and
  /// redirects followed by the browser. Records [`DANGEROUS_UNGUARDED_FETCH_HTTP_CLIENT`] in the
  /// posture registry.
  pub fn dangerous_unguarded() -> Self {
    record_dangerous(
      DANGEROUS_UNGUARDED_FETCH_HTTP_CLIENT,
      "M3: a fetch client without the SSRF URL check, following redirects",
    );
    Self {
      ssrf: None,
      timeout: Self::DEFAULT_TIMEOUT,
    }
  }

  /// Replaces the deadline of requests that set none.
  #[must_use]
  pub fn with_timeout(mut self, timeout: Duration) -> Self {
    self.timeout = timeout;
    self
  }

  /// The policy the client enforces (`None` for [`dangerous_unguarded`](Self::dangerous_unguarded)).
  pub fn policy(&self) -> Option<&SsrfPolicy> {
    self.ssrf.as_deref()
  }

  /// The URL `fetch` is given: as written when unguarded, else resolved and checked.
  fn checked_url(&self, global: &Global, raw: &str) -> Result<String, HttpError> {
    let Some(policy) = &self.ssrf else {
      return Ok(raw.to_owned());
    };
    let url = match Url::parse(raw) {
      Ok(url) => url,
      Err(url::ParseError::RelativeUrlWithoutBase) => global
        .location_href()
        .and_then(|base| Url::parse(&base).ok())
        .and_then(|base| base.join(raw).ok())
        .ok_or_else(|| HttpError::InvalidRequest(format!("{raw:?} is not a URL")))?,
      Err(e) => {
        return Err(HttpError::InvalidRequest(format!(
          "{raw:?} is not a URL: {e}"
        )));
      }
    };
    policy
      .check_parsed(&url)
      .map_err(|blocked| HttpError::InvalidRequest(blocked.to_string()))?;
    Ok(url.into())
  }

  /// The `fetch` request for `req` (header validation happens here, before any I/O).
  fn request(&self, url: &str, req: &HttpRequest) -> Result<Request, HttpError> {
    let init = RequestInit::new();
    init.set_method(req.method.as_str());
    if self.ssrf.is_some() {
      init.set_redirect(RequestRedirect::Manual);
    }
    let headers = Headers::new().map_err(|e| fetch_error(js::message(&e)))?;
    for (k, v) in &req.headers {
      headers
        .append(k, v)
        .map_err(|e| HttpError::InvalidRequest(format!("bad header {k:?}: {}", js::message(&e))))?;
    }
    init.set_headers(&headers);
    if let Some(body) = &req.body {
      init.set_body(&js_sys::Uint8Array::from(body.as_slice()));
    }
    let deadline = req.timeout.unwrap_or(self.timeout);
    let ms = u32::try_from(deadline.as_millis()).unwrap_or(u32::MAX);
    init.set_signal(Some(&AbortSignal::timeout_with_u32(ms)));
    Request::new_with_str_and_init(url, &init)
      .map_err(|e| HttpError::InvalidRequest(format!("{url:?}: {}", js::message(&e))))
  }

  /// Sends `req` and returns the status, the readable headers and the capped body.
  async fn open(
    &self,
    req: &HttpRequest,
  ) -> Result<(u16, Vec<(String, String)>, FetchBody), HttpError> {
    let global = Global::get().map_err(fetch_error)?;
    let url = self.checked_url(&global, &req.url)?;
    let request = self.request(&url, req)?;
    let resp: Response = JsFuture::from(global.fetch(&request))
      .await
      .map_err(|e| fetch_error(js::message(&e)))?
      .dyn_into()
      .map_err(|_| fetch_error("fetch did not resolve to a Response"))?;
    if resp.type_() == ResponseType::Opaqueredirect {
      return Err(fetch_error(format!(
        "{url} answered with a redirect, which a guarded client does not follow (the SSRF \
         policy cannot check its target)"
      )));
    }
    let headers = response_headers(&resp.headers());
    let max = req.max_body();
    let declared = headers
      .iter()
      .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
      .and_then(|(_, v)| v.trim().parse::<u64>().ok());
    let body = match (declared, resp.body()) {
      (Some(len), _) if len > max as u64 => FetchBody::TooLarge {
        len: usize::try_from(len).unwrap_or(usize::MAX),
        max,
      },
      (_, None) => FetchBody::Done,
      (_, Some(stream)) => FetchBody::Reading {
        reader: SendWrapper::new(stream.get_reader().unchecked_into()),
        total: 0,
        max,
      },
    };
    Ok((resp.status(), headers, body))
  }
}

/// The readable `(name, value)` pairs of `headers` (names lowercased by the browser).
fn response_headers(headers: &Headers) -> Vec<(String, String)> {
  let mut out = Vec::new();
  for entry in headers.entries().into_iter().flatten() {
    let pair = js_sys::Array::from(&entry);
    if let (Some(k), Some(v)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
      out.push((k, v));
    }
  }
  out
}

/// A response body read through its `ReadableStream` under the body cap.
enum FetchBody {
  /// Chunks still to read.
  Reading {
    reader: SendWrapper<ReadableStreamDefaultReader>,
    total: usize,
    max: usize,
  },
  /// The declared `Content-Length` is over the cap: fails on the first read.
  TooLarge { len: usize, max: usize },
  /// Exhausted or failed.
  Done,
}

impl FetchBody {
  /// The next chunk, `None` at the end. After an error the body is [`Done`](Self::Done) and its
  /// stream cancelled.
  async fn next(&mut self) -> Result<Option<Vec<u8>>, HttpError> {
    let out = match self {
      Self::Done => return Ok(None),
      Self::TooLarge { len, max } => Err(HttpError::BodyTooLarge {
        len: *len,
        max: *max,
      }),
      Self::Reading { reader, total, max } => match read_chunk(reader).await {
        Ok(Some(chunk)) if *total + chunk.len() <= *max => {
          *total += chunk.len();
          return Ok(Some(chunk));
        }
        Ok(Some(chunk)) => {
          let _cancelled = reader.cancel();
          Err(HttpError::BodyTooLarge {
            len: *total + chunk.len(),
            max: *max,
          })
        }
        other => other,
      },
    };
    *self = Self::Done;
    out
  }

  /// The rest of the body in one buffer.
  async fn read_to_end(&mut self) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    while let Some(chunk) = self.next().await? {
      out.extend_from_slice(&chunk);
    }
    Ok(out)
  }
}

/// One `read()` of `reader`: the chunk's bytes, or `None` when the stream is done.
async fn read_chunk(reader: &ReadableStreamDefaultReader) -> Result<Option<Vec<u8>>, HttpError> {
  let result: ReadableStreamReadResult = JsFuture::from(reader.read())
    .await
    .map_err(|e| fetch_error(format!("response body: {}", js::message(&e))))?
    .unchecked_into();
  if result.get_done().unwrap_or(false) {
    return Ok(None);
  }
  let value: JsValue = result.get_value();
  Ok(Some(js_sys::Uint8Array::new(&value).to_vec()))
}

impl HttpBodySource for FetchBody {
  fn pull(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, HttpError>> {
    Box::pin(SendWrapper::new(self.next()))
  }
}

impl HttpClient for FetchHttpClient {
  fn execute(&self, req: HttpRequest) -> Effect<HttpResponse, HttpError> {
    let client = self.clone();
    from_async(move || {
      SendWrapper::new(async move {
        let (status, headers, mut body) = client.open(&req).await?;
        Ok(HttpResponse {
          status,
          headers,
          body: body.read_to_end().await?,
        })
      })
    })
  }

  fn execute_stream(&self, req: HttpRequest) -> Effect<StreamingHttpResponse, HttpError> {
    let client = self.clone();
    from_async(move || {
      SendWrapper::new(async move {
        let (status, headers, body) = client.open(&req).await?;
        Ok(StreamingHttpResponse {
          status,
          headers,
          body: HttpBody::from_source(body),
        })
      })
    })
  }
}

// Native unit tests of what needs no browser; the browser tests are in `tests/`.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;

  #[test]
  fn constructors_set_the_policy_and_the_deadline() {
    let guarded = FetchHttpClient::default();
    assert_eq!(guarded.policy(), Some(&SsrfPolicy::default()));
    assert_eq!(guarded.timeout, FetchHttpClient::DEFAULT_TIMEOUT);
    let custom = FetchHttpClient::with_policy(SsrfPolicy::new().allow_hosts(["10.0.0.1"]))
      .with_timeout(Duration::from_secs(2));
    assert_eq!(custom.policy().unwrap().allow_hosts, ["10.0.0.1"]);
    assert_eq!(custom.timeout, Duration::from_secs(2));
    assert!(FetchHttpClient::dangerous_unguarded().policy().is_none());
    let recorded = id_effect::observability::posture::dangerous_opt_outs();
    assert!(
      recorded
        .iter()
        .any(|(id, _)| *id == DANGEROUS_UNGUARDED_FETCH_HTTP_CLIENT)
    );
  }

  #[test]
  fn fetch_errors_name_the_transport() {
    let e = fetch_error("TypeError: Failed to fetch");
    assert_eq!(
      e.to_string(),
      "invalid http request: fetch: TypeError: Failed to fetch"
    );
  }
}
