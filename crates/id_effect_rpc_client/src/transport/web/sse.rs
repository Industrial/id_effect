//! Subscriptions and server streams over the browser's `EventSource`: `GET {url}/{tag}?input=…`
//! answered `text/event-stream`, one `item` event per item (its cursor as the event id) and one
//! `exit` event, as the native `client::sse` reads them over HTTP.
//!
//! The browser owns the connection: it sends `Accept: text/event-stream`, and when a
//! subscription's connection drops it reconnects by itself with `Last-Event-ID` set to the last
//! cursor, so the server resumes the subscription after it — the [`EventSourceCall`] keeps
//! yielding items without a gap. A server stream does not resume (the server would start it over),
//! so a dropped connection ends it with a transport error. `EventSource` sends no other header:
//! the call goes to the newest version of the procedure the server serves, and a first request
//! cannot carry a cursor — [`EventSourceTransport`] resumes a subscription from an explicit cursor
//! over `fetch` instead (the native `client::sse` reader, which sets `Last-Event-ID` itself).
//!
//! Cross-origin, the server answers the `GET` with CORS headers (an `EventSource` is a CORS
//! request without credentials).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use id_effect::Effect;
use id_effect_platform_core::http::HttpClientService;
use send_wrapper::SendWrapper;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;
use web_sys::{Event, EventSource, MessageEvent};

use super::js_message;
use crate::client::sse::SseTransport;
use crate::client::{CallEvent, RpcClient, RpcClientError, exit_result};
use crate::service::{
  BoxFuture, FrameStream, HttpTransport, RpcTransport, TransportCall, TransportError,
};
use crate::wire::{CallId, Cursor, Frame, FrameKind, WireExit};

fn transport(err: impl std::fmt::Display) -> RpcClientError {
  RpcClientError::Transport(err.to_string())
}

/// The handlers of one event source.
struct Handlers {
  open: Closure<dyn FnMut(Event)>,
  item: Closure<dyn FnMut(MessageEvent)>,
  exit: Closure<dyn FnMut(MessageEvent)>,
  error: Closure<dyn FnMut(Event)>,
}

struct Inner {
  source: Option<SendWrapper<EventSource>>,
  handlers: Option<SendWrapper<Handlers>>,
  events: Option<mpsc::UnboundedSender<CallEvent>>,
  opened: Option<oneshot::Sender<bool>>,
}

struct EsShared {
  inner: Mutex<Inner>,
  /// A subscription: the browser's reconnect resumes it.
  resumes: bool,
}

impl EsShared {
  fn inner(&self) -> MutexGuard<'_, Inner> {
    self.inner.lock().unwrap_or_else(PoisonError::into_inner)
  }

  fn opened(&self, ok: bool) {
    if let Some(tx) = self.inner().opened.take() {
      let _ = tx.send(ok);
    }
  }

  fn push(&self, event: CallEvent) {
    if let Some(tx) = &self.inner().events {
      let _ = tx.send(event);
    }
  }

  /// Close the source and end the events (after the ones already queued). The handlers stay
  /// until the call is dropped: this may run inside one of them.
  fn finish(&self, last: Option<CallEvent>) {
    let mut inner = self.inner();
    if let Some(source) = &inner.source {
      source.close();
    }
    if let (Some(tx), Some(event)) = (&inner.events, last) {
      let _ = tx.send(event);
    }
    inner.events = None;
    if let Some(tx) = inner.opened.take() {
      let _ = tx.send(false);
    }
  }

  fn on_error(&self) {
    let state = self.inner().source.as_ref().map(|s| s.ready_state());
    if self.inner().opened.is_some() {
      // Refused before the stream started (a Problem status, CORS, unreachable).
      return self.finish(None);
    }
    match state {
      Some(EventSource::CONNECTING) if self.resumes => {
        // The browser reconnects with `Last-Event-ID`; the subscription resumes after it.
      }
      _ => self.finish(Some(CallEvent::Exit(Err(transport(
        "the event stream was lost",
      ))))),
    }
  }
}

/// An open `EventSource` stream: a subscription or a server stream.
pub struct EventSourceCall {
  events: mpsc::UnboundedReceiver<CallEvent>,
  shared: Arc<EsShared>,
  last: Option<Cursor>,
  done: bool,
}

impl std::fmt::Debug for EventSourceCall {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EventSourceCall")
      .field("last_cursor", &self.last)
      .field("done", &self.done)
      .finish_non_exhaustive()
  }
}

/// `{url}/{tag}?input=<url-encoded JSON>`.
fn stream_url(client: &RpcClient, tag: &str, input: &Value) -> String {
  format!(
    "{}?input={}",
    client.config().tag_url(tag),
    crate::client::sse::percent_encode(&input.to_string())
  )
}

impl EventSourceCall {
  /// Open the subscription `tag` with `input` as an `EventSource`; when its connection drops the
  /// browser reconnects and the subscription resumes after the last cursor.
  ///
  /// # Errors
  ///
  /// [`RpcClientError::Transport`] when the stream did not open: the server refused it (an
  /// unknown tag, a guard), CORS does not allow the page's origin, or the server is unreachable.
  /// The browser hides the response, so the reason is not in the error.
  pub async fn subscription(
    client: &RpcClient,
    tag: &str,
    input: &Value,
  ) -> Result<Self, RpcClientError> {
    Self::open(&stream_url(client, tag, input), true).await
  }

  /// Open the server stream `tag` with `input` as an `EventSource`; a dropped connection ends
  /// it.
  ///
  /// # Errors
  ///
  /// As [`EventSourceCall::subscription`].
  pub async fn server_stream(
    client: &RpcClient,
    tag: &str,
    input: &Value,
  ) -> Result<Self, RpcClientError> {
    Self::open(&stream_url(client, tag, input), false).await
  }

  async fn open(url: &str, resumes: bool) -> Result<Self, RpcClientError> {
    let (call, opened) = Self::start(url, resumes)?;
    if opened.await.unwrap_or(false) {
      Ok(call)
    } else {
      Err(transport(format!(
        "the event stream {url} did not open (refused, not allowed by CORS, or unreachable)"
      )))
    }
  }

  /// Create the `EventSource` and its handlers (no JS handle outlives this, so `open` stays
  /// `Send`): the call, and whether it opened.
  fn start(url: &str, resumes: bool) -> Result<(Self, oneshot::Receiver<bool>), RpcClientError> {
    let (events_tx, events) = mpsc::unbounded_channel();
    let (opened_tx, opened) = oneshot::channel();
    let shared = Arc::new(EsShared {
      inner: Mutex::new(Inner {
        source: None,
        handlers: None,
        events: Some(events_tx),
        opened: Some(opened_tx),
      }),
      resumes,
    });
    let source = EventSource::new(url)
      .map_err(|e| transport(format!("event source {url}: {}", js_message(&e))))?;
    let weak = Arc::downgrade(&shared);
    let handlers = Handlers {
      open: Closure::<dyn FnMut(Event)>::new(with(&weak, |s: &EsShared, _: Event| {
        s.opened(true);
      })),
      item: Closure::<dyn FnMut(MessageEvent)>::new(with(
        &weak,
        |s: &EsShared, event: MessageEvent| {
          let value = event
            .data()
            .as_string()
            .and_then(|data| crate::codec::decode_value(data.as_bytes()).ok())
            .unwrap_or(Value::Null);
          let cursor = Cursor::decode(&event.last_event_id()).ok();
          s.push(CallEvent::Item { value, cursor });
        },
      )),
      exit: Closure::<dyn FnMut(MessageEvent)>::new(with(
        &weak,
        |s: &EsShared, event: MessageEvent| {
          let value = event
            .data()
            .as_string()
            .and_then(|data| crate::codec::decode_value(data.as_bytes()).ok());
          s.finish(Some(CallEvent::Exit(exit_result(value))));
        },
      )),
      error: Closure::<dyn FnMut(Event)>::new(with(&weak, |s: &EsShared, _: Event| {
        s.on_error();
      })),
    };
    source.set_onopen(Some(handlers.open.as_ref().unchecked_ref()));
    source.set_onerror(Some(handlers.error.as_ref().unchecked_ref()));
    for (name, handler) in [("item", &handlers.item), ("exit", &handlers.exit)] {
      source
        .add_event_listener_with_callback(name, handler.as_ref().unchecked_ref())
        .map_err(|e| transport(js_message(&e)))?;
    }
    {
      let mut inner = shared.inner();
      inner.source = Some(SendWrapper::new(source));
      inner.handlers = Some(SendWrapper::new(handlers));
    }
    let call = Self {
      events,
      shared,
      last: None,
      done: false,
    };
    Ok((call, opened))
  }

  /// The cursor of the last item read: a subscription resumes after it.
  pub fn last_cursor(&self) -> Option<Cursor> {
    self.last
  }

  /// The next event: items, then one [`CallEvent::Exit`], then `None`.
  pub async fn next(&mut self) -> Option<CallEvent> {
    if self.done {
      return None;
    }
    let event =
      self.events.recv().await.unwrap_or_else(|| {
        CallEvent::Exit(Err(transport("the event stream ended without an exit")))
      });
    match &event {
      CallEvent::Item { cursor, .. } if cursor.is_some() => self.last = *cursor,
      CallEvent::Exit(_) => self.done = true,
      CallEvent::Item { .. } => {}
    }
    Some(event)
  }

  /// Close the stream (the server interrupts the call).
  pub fn close(&self) {
    self.shared.finish(None);
  }

  /// The events as frames of call 1: `item`s, then one `exit`.
  fn into_frames(self) -> FrameStream {
    Box::pin(futures_util::stream::unfold(self, |mut call| async move {
      let id = CallId::new(1).unwrap_or(CallId::CONNECTION);
      Some(match call.next().await? {
        CallEvent::Item { value, cursor } => {
          let mut item = Frame::new(id, FrameKind::Item).with_payload(value);
          item.cursor = cursor;
          (item, call)
        }
        CallEvent::Exit(result) => (exit_frame(id, result), call),
      })
    }))
  }
}

impl Drop for EventSourceCall {
  fn drop(&mut self) {
    self.shared.finish(None);
    let mut inner = self.shared.inner();
    if let Some(source) = inner.source.take() {
      source.set_onopen(None);
      source.set_onerror(None);
      if let Some(handlers) = &inner.handlers {
        let _ = source
          .remove_event_listener_with_callback("item", handlers.item.as_ref().unchecked_ref());
        let _ = source
          .remove_event_listener_with_callback("exit", handlers.exit.as_ref().unchecked_ref());
      }
    }
    inner.handlers = None;
  }
}

/// A handler that runs `f` on the shared state while the call is alive.
fn with<E>(weak: &Weak<EsShared>, f: impl Fn(&EsShared, E) + 'static) -> impl FnMut(E) + 'static {
  let weak = weak.clone();
  move |event| {
    if let Some(shared) = weak.upgrade() {
      f(&shared, event);
    }
  }
}

/// The `exit` frame of a result: its value, its failure, or `Cancelled` when the stream broke.
fn exit_frame(id: CallId, result: Result<Value, RpcClientError>) -> Frame {
  let exit = match result {
    Ok(value) => WireExit::Success { value },
    Err(RpcClientError::Failure(error)) => WireExit::Failure { error },
    Err(_) => WireExit::Failure {
      error: serde_json::json!({"_tag": "Cancelled"}),
    },
  };
  Frame::new(id, FrameKind::Exit).with_payload(serde_json::to_value(exit).unwrap_or_default())
}

// ---------------------------------------------------------------------------------------------
// Generated clients (`service::RpcTransport`)
// ---------------------------------------------------------------------------------------------

/// Generated clients (`<Trait>Client<EventSourceTransport>`) in the browser: queries and mutations
/// through [`HttpTransport`] (`POST /rpc`, batched), server streams and subscriptions over
/// `EventSource`. A subscription resuming from an explicit cursor goes over `fetch` (the native
/// `client::sse` reader, through the same `HttpClientService`), since an `EventSource` cannot set
/// `Last-Event-ID` on its first request. Client streams and two-way streams need the WebSocket
/// ([`TransportError::Unsupported`]). A stream refused before it started is
/// [`TransportError::Io`]: the browser does not show the response.
#[derive(Clone)]
pub struct EventSourceTransport {
  client: RpcClient,
  unary: HttpTransport,
  fetch: SseTransport,
}

impl std::fmt::Debug for EventSourceTransport {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EventSourceTransport")
      .field("url", &self.client.config().url())
      .finish_non_exhaustive()
  }
}

impl EventSourceTransport {
  /// Call the server `client` names: `POST`s (and cursor resumes) through `http`, streams over
  /// `EventSource`.
  pub fn new(client: RpcClient, http: HttpClientService) -> Self {
    Self {
      unary: HttpTransport::new(client.clone(), http.clone()),
      fetch: SseTransport::new(client.clone(), http),
      client,
    }
  }

  fn stream(
    &self,
    call: TransportCall,
    resumes: bool,
  ) -> BoxFuture<Result<FrameStream, TransportError>> {
    let url = stream_url(&self.client, &call.tag, &call.payload);
    Box::pin(async move {
      EventSourceCall::open(&url, resumes)
        .await
        .map(EventSourceCall::into_frames)
        .map_err(|e| TransportError::Io(e.to_string()))
    })
  }
}

impl RpcTransport for EventSourceTransport {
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
    self.stream(call, false)
  }

  fn subscribe(
    &self,
    call: TransportCall,
    after: Option<Cursor>,
  ) -> BoxFuture<Result<FrameStream, TransportError>> {
    match after {
      Some(_) => self.fetch.subscribe(call, after),
      None => self.stream(call, true),
    }
  }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn urls_and_exit_frames() {
    let client = RpcClient::new("http://h:1");
    assert_eq!(
      stream_url(&client, "Feed.watch", &json!("a b")),
      "http://h:1/rpc/Feed.watch?input=%22a%20b%22"
    );
    let id = CallId::new(1).unwrap();
    let ok = exit_frame(id, Ok(json!(3)));
    assert_eq!(ok.payload, Some(json!({"_tag": "Success", "value": 3})));
    let failed = exit_frame(id, Err(RpcClientError::Failure(json!({"_tag": "X"}))));
    assert_eq!(failed.payload.unwrap()["error"]["_tag"], "X");
    let broken = exit_frame(id, Err(transport("lost")));
    assert_eq!(broken.payload.unwrap()["error"]["_tag"], "Cancelled");
  }
}
