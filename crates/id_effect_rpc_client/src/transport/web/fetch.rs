//! [`FetchTransport`]: the RPC over plain HTTP through the `HttpClientService` port — `fetch` in
//! the browser (`id_effect_platform_web`'s `FetchHttpClient`), reqwest on native.
//!
//! | Kind | Request | Answer |
//! |---|---|---|
//! | query, mutation | `POST {url}` envelope, batched like [`RpcClient::call`] | `WireResult` |
//! | server stream | `POST {url}/{tag}` with the input as JSON | `application/x-ndjson`: one frame per line, `item`… then `exit` |
//! | client stream | `POST {url}/{tag}` with the items as an `application/x-ndjson` body | `WireResult` |
//!
//! Every `POST` carries `x-rpc: 1` (the CSRF rule) and the service version as `x-rpc-version`.
//! Cross-origin, the server's CORS policy has to allow those headers and `content-type`. The
//! body of a server stream is read chunk by chunk from the response's `ReadableStream`, under the
//! HTTP client's deadline (30 s by default for `FetchHttpClient`: configure a longer one for long
//! streams). A client stream's items are sent in one body once the input ends (browsers do not
//! stream request bodies over HTTP/1.1). Subscriptions and two-way streams are not served over
//! plain HTTP (406 and 426): use the WebSocket or `EventSource`.

use id_effect::{Effect, Exit};
use id_effect_platform_core::http::{HttpBody, HttpClientService, HttpMethod, HttpRequest};

use super::lost;
use crate::client::{RPC_HEADER, RpcClient};
use crate::codec::{CodecId, NDJSON};
use crate::protocol::VERSION_HEADER;
use crate::run::run_effect;
use crate::service::{
  BoxFuture, FrameStream, HttpTransport, ItemReceiver, RpcTransport, TransportCall, TransportError,
  decode_body,
};
use crate::transport::frame;
use crate::wire::{CallId, Frame, FrameKind, MAX_FRAME_BYTES, WireExit};

/// The longest NDJSON line the reader buffers.
const MAX_LINE_BYTES: usize = 2 * MAX_FRAME_BYTES;

/// Generated clients (`<Trait>Client<FetchTransport>`) over plain HTTP (see the module docs):
/// queries and mutations batched through [`HttpTransport`], server streams as NDJSON responses,
/// client streams as NDJSON bodies. Subscriptions and two-way streams answer
/// [`TransportError::Unsupported`].
#[derive(Clone)]
pub struct FetchTransport {
  client: RpcClient,
  http: HttpClientService,
  unary: HttpTransport,
}

impl std::fmt::Debug for FetchTransport {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("FetchTransport")
      .field("url", &self.client.config().url())
      .finish_non_exhaustive()
  }
}

impl FetchTransport {
  /// Call the server `client` names through `http`.
  pub fn new(client: RpcClient, http: HttpClientService) -> Self {
    Self {
      unary: HttpTransport::new(client.clone(), http.clone()),
      client,
      http,
    }
  }

  /// A `POST {url}/{tag}` of `body` as `content_type`.
  fn post(&self, call: &TransportCall, content_type: &str, body: Vec<u8>) -> HttpRequest {
    HttpRequest {
      method: HttpMethod::Post,
      url: self.client.config().tag_url(&call.tag),
      headers: vec![
        ("content-type".to_owned(), content_type.to_owned()),
        (RPC_HEADER.to_owned(), "1".to_owned()),
        (VERSION_HEADER.to_owned(), call.version.to_string()),
      ],
      body: Some(body),
      timeout: None,
      max_body_bytes: Some(usize::MAX),
    }
  }
}

fn io(err: impl std::fmt::Display) -> TransportError {
  TransportError::Io(err.to_string())
}

/// Splits an NDJSON body into frames.
#[derive(Default)]
struct Lines {
  buffer: Vec<u8>,
}

/// What the buffered bytes give.
enum Line {
  Frame(Frame),
  More,
  Broken,
}

impl Lines {
  fn next(&mut self) -> Line {
    loop {
      let Some(end) = self.buffer.iter().position(|b| *b == b'\n') else {
        return if self.buffer.len() > MAX_LINE_BYTES {
          Line::Broken
        } else {
          Line::More
        };
      };
      let line: Vec<u8> = self.buffer.drain(..=end).collect();
      let line = line.trim_ascii();
      if line.is_empty() {
        continue;
      }
      return match frame::decode(line, CodecId::Json) {
        Ok(frame) if matches!(frame.kind, FrameKind::Item | FrameKind::Exit) => Line::Frame(frame),
        Ok(_) => continue,
        Err(_) => Line::Broken,
      };
    }
  }
}

/// The frames of an NDJSON body; a body that breaks off or breaks the format ends with a
/// `Cancelled` exit.
fn ndjson_frames(body: HttpBody) -> FrameStream {
  let id = CallId::new(1).unwrap_or(CallId::CONNECTION);
  Box::pin(futures_util::stream::unfold(
    Some((body, Lines::default())),
    move |state| async move {
      let (body, mut lines) = state?;
      loop {
        match lines.next() {
          Line::Frame(frame) if frame.kind == FrameKind::Exit => return Some((frame, None)),
          Line::Frame(frame) => return Some((frame, Some((body, lines)))),
          Line::Broken => return Some((lost(id), None)),
          Line::More => {}
        }
        match run_effect(body.next_chunk()).await {
          Exit::Success(Some(chunk)) => lines.buffer.extend_from_slice(&chunk),
          _ => return Some((lost(id), None)),
        }
      }
    },
  ))
}

/// A stream of one frame: the exit of a stream the server answered without streaming (its
/// input did not decode, say).
fn only_exit(exit: WireExit) -> FrameStream {
  let id = CallId::new(1).unwrap_or(CallId::CONNECTION);
  let frame =
    Frame::new(id, FrameKind::Exit).with_payload(serde_json::to_value(exit).unwrap_or_default());
  Box::pin(futures_util::stream::iter([frame]))
}

impl RpcTransport for FetchTransport {
  fn unary(&self, call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>> {
    self.unary.unary(call)
  }

  fn unary_effect<R: Send + Sync + 'static>(
    &self,
    call: TransportCall,
  ) -> Effect<WireExit, TransportError, R> {
    self.unary.unary_effect(call)
  }

  fn server_stream(&self, call: TransportCall) -> BoxFuture<Result<FrameStream, TransportError>> {
    // A `serde_json::Value` always serializes.
    let body = serde_json::to_vec(&call.payload).unwrap_or_default();
    let mut req = self.post(&call, CodecId::Json.content_type(), body);
    req.headers.push(("accept".to_owned(), NDJSON.to_owned()));
    let open = self.http.execute_stream(req);
    Box::pin(async move {
      let resp = match run_effect(open).await {
        Exit::Success(resp) => resp,
        Exit::Failure(cause) => {
          return Err(io(cause.fail_option().map_or_else(
            || "the http client failed".to_owned(),
            |e| e.to_string(),
          )));
        }
      };
      if resp.status == 200 {
        return Ok(ndjson_frames(resp.body));
      }
      let status = resp.status;
      match run_effect(resp.body.collect()).await {
        Exit::Success(body) => decode_body(status, &body).map(only_exit),
        Exit::Failure(_) => Err(TransportError::Refused {
          status,
          problem: None,
        }),
      }
    })
  }

  fn client_stream(
    &self,
    call: TransportCall,
    mut items: ItemReceiver,
  ) -> BoxFuture<Result<WireExit, TransportError>> {
    let this = self.clone();
    Box::pin(async move {
      let mut body = Vec::new();
      while let Some(item) = items.recv().await {
        serde_json::to_writer(&mut body, &item).map_err(io)?;
        body.push(b'\n');
      }
      let req = this.post(&call, NDJSON, body);
      match run_effect(this.http.execute(req)).await {
        Exit::Success(resp) => decode_body(resp.status, &resp.body),
        Exit::Failure(cause) => Err(io(
          cause
            .fail_option()
            .map_or_else(|| "the http client failed".to_owned(), |e| e.to_string()),
        )),
      }
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use futures_util::StreamExt as _;
  use serde_json::Value;
  use serde_json::json;

  async fn frames(chunks: &[&[u8]]) -> Vec<Frame> {
    let body = HttpBody::from_chunks(chunks.iter().map(|c| c.to_vec()));
    ndjson_frames(body).collect::<Vec<_>>().await
  }

  #[tokio::test]
  async fn ndjson_bodies_split_into_frames_across_chunks() {
    let got = frames(&[
      b"{\"id\":1,\"kind\":\"item\",\"pay",
      b"load\":1}\n\n{\"id\":1,\"kind\":\"credit\",\"credits\":1}\n",
      b"{\"id\":1,\"kind\":\"exit\",\"payload\":{\"_tag\":\"Success\",\"value\":null}}\n",
      b"{\"id\":1,\"kind\":\"item\",\"payload\":9}\n",
    ])
    .await;
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].payload, Some(json!(1)));
    assert_eq!(got[1].kind, FrameKind::Exit);
  }

  #[tokio::test]
  async fn broken_or_cut_bodies_end_cancelled() {
    for chunks in [
      &[&b"not json\n"[..]][..],
      &[&b"{\"id\":1,\"kind\":\"item\",\"payload\":1}\n"[..]],
    ] {
      let got = frames(chunks).await;
      let exit = got.last().unwrap();
      assert_eq!(exit.kind, FrameKind::Exit);
      assert_eq!(exit.payload.as_ref().unwrap()["error"]["_tag"], "Cancelled");
    }
    let mut lines = Lines {
      buffer: vec![b'x'; MAX_LINE_BYTES + 1],
    };
    assert!(matches!(lines.next(), Line::Broken));
  }

  #[tokio::test]
  async fn posts_carry_the_rpc_headers_and_version() {
    let transport = FetchTransport::new(
      RpcClient::new("http://h"),
      HttpClientService(std::sync::Arc::new(NoHttp)),
    );
    let call = TransportCall {
      tag: "A.b".to_owned(),
      version: 2,
      kind: crate::contract::ProcedureKind::ServerStream,
      payload: Value::Null,
    };
    let req = transport.post(&call, NDJSON, b"1\n".to_vec());
    assert_eq!(req.url, "http://h/rpc/A.b");
    assert!(
      req
        .headers
        .contains(&(RPC_HEADER.to_owned(), "1".to_owned()))
    );
    assert!(
      req
        .headers
        .contains(&(VERSION_HEADER.to_owned(), "2".to_owned()))
    );
    assert!(format!("{transport:?}").contains("http://h/rpc"));
    let exit = only_exit(WireExit::Success { value: json!(1) })
      .collect::<Vec<_>>()
      .await;
    assert_eq!(exit[0].payload.as_ref().unwrap()["value"], 1);
  }

  struct NoHttp;

  impl id_effect_platform_core::http::HttpClient for NoHttp {
    fn execute(
      &self,
      _: HttpRequest,
    ) -> Effect<
      id_effect_platform_core::http::HttpResponse,
      id_effect_platform_core::error::HttpError,
    > {
      id_effect::die("no http")
    }

    fn execute_stream(
      &self,
      _: HttpRequest,
    ) -> Effect<
      id_effect_platform_core::http::StreamingHttpResponse,
      id_effect_platform_core::error::HttpError,
    > {
      id_effect::die("no http")
    }
  }
}
