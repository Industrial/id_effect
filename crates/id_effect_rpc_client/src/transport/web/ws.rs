//! [`WebWsClient`]: the RPC WebSocket over the browser's `WebSocket` (web-sys), the browser twin
//! of the native `client::ws::WsClient` (feature `transport-native`).
//!
//! [`WebWsClient::connect`] offers `idrpc.json.v1`, reads the server's `hello`, then routes frames
//! by call id from the socket's `message` events: each [`WebWsCall`] gets its own items and exit.
//! A call grants the server credits back as its items are read (half a window at a time), so an
//! unread stream stops its producer on the server; [`WebWsCall::send`] waits for credits the
//! server granted. Dropping a [`WebWsCall`] before its exit cancels the call; dropping the last
//! handle to the client closes the socket.
//!
//! **Resume.** By default a lost socket ends every open call (`Cancelled`), as on native. With
//! [`WebWsConfig::resumable`], server streams and two-way streams opened through
//! [`WebWsClient::open_kind`] (and every stream a generated client opens) outlive the socket:
//! they wait, detached, until [`WebWsClient::reconnect`] opens a new socket and sends
//! `resume {session, calls}` naming each call and the last sequence cursor it received. The server
//! replays the frames after the cursor from the session's replay buffer, and the calls go on as
//! if nothing happened; the items received before the drop count as credited. A refused resume
//! (the session expired, another principal) ends those calls `ResumeExpired`. Queries, mutations,
//! client streams and subscriptions are not resumable: they end with the socket, and a
//! subscription resumes from [`WebWsCall::last_cursor`] in a new call.
//! [`WebWsClient::disconnect`] drops the socket the way a network loss does;
//! [`WebWsClient::close`] ends everything.
//!
//! The JS handles live in [`SendWrapper`]s: on `wasm32-unknown-unknown` there is one thread, so
//! the client is `Send` and `Sync` like every `RpcTransport`. It compiles on native targets (so
//! `--all-features` builds), where connecting fails.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use send_wrapper::SendWrapper;
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;
use web_sys::{CloseEvent, MessageEvent, WebSocket};

use super::{js_message, lost, unary_exit};
use crate::client::{CallEvent, RpcClientError, exit_result};
use crate::codec::CodecId;
use crate::contract::ProcedureKind;
use crate::service::{
  BoxFuture, FrameStream, ItemReceiver, RpcTransport, TransportCall, TransportError,
};
use crate::transport::frame;
use crate::wire::{
  CallId, Cursor, CursorSource, Frame, FrameFlags, FrameKind, Hello, Resume, ResumeCall, WireExit,
};

/// The most credits held for one call (grants beyond are clamped).
const MAX_GRANTED: usize = 1 << 20;

fn transport(err: impl std::fmt::Display) -> RpcClientError {
  RpcClientError::Transport(err.to_string())
}

fn closed() -> RpcClientError {
  RpcClientError::Transport("the rpc websocket closed".to_owned())
}

fn encode(frame: &Frame) -> Result<String, RpcClientError> {
  let bytes = frame::encode(frame, CodecId::Json).map_err(transport)?;
  String::from_utf8(bytes).map_err(transport)
}

/// Whether calls of `kind` survive a lost socket (the server keeps them in the session's replay
/// buffer).
fn resumable(kind: ProcedureKind) -> bool {
  matches!(kind, ProcedureKind::ServerStream | ProcedureKind::Bidi)
}

// ---------------------------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------------------------

/// How a [`WebWsClient`] behaves when its socket is lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebWsConfig {
  resumable: bool,
}

impl WebWsConfig {
  /// Not resumable: a lost socket ends every call, as on native.
  pub fn new() -> Self {
    Self::default()
  }

  /// With `true`, server streams and two-way streams wait, detached, for
  /// [`WebWsClient::reconnect`] when the socket is lost, and resume from the session's replay
  /// buffer; [`WebWsClient::close`] ends them.
  #[must_use]
  pub fn resumable(mut self, resumable: bool) -> Self {
    self.resumable = resumable;
    self
  }

  /// Whether streams resume after a lost socket.
  pub fn is_resumable(&self) -> bool {
    self.resumable
  }
}

/// What [`WebWsClient::reconnect`] resumed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Resumed {
  /// The server adopted the old session: the calls named go on from their cursors. `false` when
  /// there was nothing to resume, or the server refused (the calls then exit `ResumeExpired`).
  pub adopted: bool,
  /// How many calls the `resume` frame named.
  pub calls: usize,
}

// ---------------------------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------------------------

/// The event handlers of one socket (kept alive as long as the socket is the client's).
struct Handlers {
  _message: Closure<dyn FnMut(MessageEvent)>,
  _close: Closure<dyn FnMut(CloseEvent)>,
}

/// One socket of the client.
struct Conn {
  serial: u64,
  socket: SendWrapper<WebSocket>,
  _handlers: SendWrapper<Handlers>,
  /// Where the `hello` frames of this socket go (the handshake and a resume wait on them).
  /// Dropped when the socket is let go of, so a wait for a `hello` that never came ends.
  hellos: Option<mpsc::UnboundedSender<Hello>>,
}

impl Conn {
  fn send(&self, text: &str) -> bool {
    self.socket.ready_state() == WebSocket::OPEN && self.socket.send_with_str(text).is_ok()
  }

  /// Unhook the handlers and close the socket (no event of it reaches the client afterwards).
  fn shut(&self) {
    self.socket.set_onmessage(None);
    self.socket.set_onclose(None);
    let _ = self.socket.close_with_code(1000);
  }
}

/// One frame for a call, with the socket generation it arrived on.
struct Delivered {
  epoch: u64,
  frame: Frame,
}

/// One open call's mailbox.
struct Slot {
  frames: mpsc::UnboundedSender<Delivered>,
  credits: Arc<Semaphore>,
  /// A server stream or a two-way stream (kept across a lost socket when the client resumes).
  resumable: bool,
  /// A two-way stream: its send window restarts at the first credit after a resume.
  sends: bool,
  /// The next credit frame sets the window (after a resume) rather than adding to it.
  absolute_credit: bool,
  /// The last sequence cursor received (what a resume names).
  last: Option<Cursor>,
}

struct State {
  conn: Option<Conn>,
  /// Sockets let go of from inside their own handlers: dropped later, never mid-call.
  graveyard: Vec<Conn>,
  hello: Option<Hello>,
  calls: HashMap<CallId, Slot>,
  /// The socket generation: items of an earlier one were credited by the resume.
  epoch: u64,
  serial: u64,
  resuming: bool,
  closed: bool,
}

struct Shared {
  url: String,
  config: WebWsConfig,
  state: Mutex<State>,
  next_id: AtomicU64,
}

impl Shared {
  fn state(&self) -> MutexGuard<'_, State> {
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// Open a socket to the client's URL, its handlers bound to `self`: the receiver of its
  /// `hello` frames.
  fn open_conn(
    self: &Arc<Self>,
    state: &mut State,
  ) -> Result<mpsc::UnboundedReceiver<Hello>, RpcClientError> {
    state.graveyard.clear();
    let socket = WebSocket::new_with_str(&self.url, CodecId::Json.subprotocol())
      .map_err(|e| transport(format!("websocket {}: {}", self.url, js_message(&e))))?;
    state.serial += 1;
    let serial = state.serial;
    let weak = Arc::downgrade(self);
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new({
      let weak = weak.clone();
      move |event: MessageEvent| {
        if let Some(shared) = weak.upgrade() {
          shared.inbound(serial, event.data().as_string());
        }
      }
    });
    let on_close = Closure::<dyn FnMut(CloseEvent)>::new(move |_: CloseEvent| {
      if let Some(shared) = weak.upgrade() {
        shared.lost(serial);
      }
    });
    socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    let (hellos, rx) = mpsc::unbounded_channel();
    state.conn = Some(Conn {
      serial,
      socket: SendWrapper::new(socket),
      _handlers: SendWrapper::new(Handlers {
        _message: on_message,
        _close: on_close,
      }),
      hellos: Some(hellos),
    });
    Ok(rx)
  }

  /// One message of socket `serial`: a JSON frame (anything else breaks the protocol).
  fn inbound(&self, serial: u64, text: Option<String>) {
    let mut state = self.state();
    if state.conn.as_ref().map(|c| c.serial) != Some(serial) {
      return;
    }
    let decoded = text.and_then(|text| frame::decode(text.as_bytes(), CodecId::Json).ok());
    let Some(frame) = decoded else {
      // Binary or undecodable: the server broke the protocol; drop the socket.
      self.detach(&mut state);
      return;
    };
    route(&mut state, frame);
  }

  /// Socket `serial` closed.
  fn lost(&self, serial: u64) {
    let mut state = self.state();
    if state.conn.as_ref().map(|c| c.serial) == Some(serial) {
      self.detach(&mut state);
    }
  }

  /// Let go of the socket: the calls that do not resume end (their mailbox closes), the
  /// resumable ones wait for [`WebWsClient::reconnect`].
  fn detach(&self, state: &mut State) {
    if let Some(mut conn) = state.conn.take() {
      conn.shut();
      // A `connect` or `reconnect` still waiting for this socket's `hello` gets `None`.
      conn.hellos = None;
      // Maybe inside one of its own handlers: drop it later.
      state.graveyard.push(conn);
    }
    let keep = self.config.resumable && !state.closed;
    state.calls.retain(|_, slot| {
      let kept = keep && slot.resumable;
      if kept && slot.sends {
        // A two-way stream sends no item until the first credit after the resume.
        slot
          .credits
          .forget_permits(slot.credits.available_permits());
        slot.absolute_credit = true;
      }
      kept
    });
  }

  /// Send a frame on the current socket.
  fn send(&self, frame: &Frame) -> Result<(), RpcClientError> {
    let text = encode(frame)?;
    let state = self.state();
    match &state.conn {
      Some(conn) if conn.send(&text) => Ok(()),
      _ => Err(closed()),
    }
  }
}

impl Drop for Shared {
  fn drop(&mut self) {
    let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
    if let Some(conn) = state.conn.take() {
      conn.shut();
    }
  }
}

/// Deliver one frame from the server.
fn route(state: &mut State, frame: Frame) {
  if frame.id == CallId::CONNECTION {
    match frame.kind {
      FrameKind::Hello => {
        let hello = frame
          .payload
          .and_then(|payload| serde_json::from_value::<Hello>(payload).ok());
        if let Some(hello) = hello {
          state.hello = Some(hello.clone());
          if let Some(hellos) = state.conn.as_ref().and_then(|c| c.hellos.as_ref()) {
            let _ = hellos.send(hello);
          }
        }
      }
      FrameKind::Ping => {
        let pong = Frame::new(CallId::CONNECTION, FrameKind::Pong);
        if let (Some(conn), Ok(text)) = (&state.conn, encode(&pong)) {
          conn.send(&text);
        }
      }
      _ => {}
    }
    return;
  }
  let epoch = state.epoch;
  let Some(slot) = state.calls.get_mut(&frame.id) else {
    // A frame of a call this side already dropped.
    return;
  };
  match frame.kind {
    FrameKind::Credit => {
      if std::mem::take(&mut slot.absolute_credit) {
        slot
          .credits
          .forget_permits(slot.credits.available_permits());
      }
      let granted = frame.credits.unwrap_or(0) as usize;
      let room = MAX_GRANTED.saturating_sub(slot.credits.available_permits());
      slot.credits.add_permits(granted.min(room));
    }
    FrameKind::Item | FrameKind::Exit => {
      let (id, exit) = (frame.id, frame.kind == FrameKind::Exit);
      if let Some(cursor) = frame.cursor.filter(|c| c.source == CursorSource::Sequence) {
        slot.last = Some(cursor);
      }
      let delivered = slot.frames.send(Delivered { epoch, frame }).is_ok();
      if exit || !delivered {
        state.calls.remove(&id);
      }
    }
    _ => {}
  }
}

// ---------------------------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------------------------

/// A connected RPC WebSocket in the browser. Cheap to clone; the socket closes when the last
/// clone and the last [`WebWsCall`] are gone.
#[derive(Clone)]
pub struct WebWsClient {
  shared: Arc<Shared>,
}

impl std::fmt::Debug for WebWsClient {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let state = self.shared.state();
    f.debug_struct("WebWsClient")
      .field("url", &self.shared.url)
      .field("connected", &state.conn.is_some())
      .field("calls", &state.calls.len())
      .finish_non_exhaustive()
  }
}

impl WebWsClient {
  /// Connect to `url` (`ws://host/rpc/ws` or `wss://host/rpc/ws`, see
  /// [`RpcClientConfig::ws_url`](crate::client::RpcClientConfig::ws_url)), not resumable, and read
  /// the `hello`.
  ///
  /// # Errors
  ///
  /// As [`WebWsClient::connect_with`].
  pub async fn connect(url: &str) -> Result<Self, RpcClientError> {
    Self::connect_with(url, WebWsConfig::default()).await
  }

  /// Connect to `url` with `config` and read the `hello`. The browser checks `wss://`
  /// certificates; the page's origin must be on the server's allowlist.
  ///
  /// # Errors
  ///
  /// [`RpcClientError::Transport`]: the URL is not a WebSocket URL, the upgrade failed or the
  /// server refused it (an origin off its allowlist, no common subprotocol), or the first frame
  /// was not a `hello`.
  pub async fn connect_with(url: &str, config: WebWsConfig) -> Result<Self, RpcClientError> {
    let shared = Arc::new(Shared {
      url: url.to_owned(),
      config,
      state: Mutex::new(State {
        conn: None,
        graveyard: Vec::new(),
        hello: None,
        calls: HashMap::new(),
        epoch: 0,
        serial: 0,
        resuming: false,
        closed: false,
      }),
      next_id: AtomicU64::new(1),
    });
    let mut hellos = shared.open_conn(&mut shared.state())?;
    hellos
      .recv()
      .await
      .ok_or_else(|| transport("the server did not greet with a hello frame"))?;
    let client = Self { shared };
    client.check_protocol()?;
    Ok(client)
  }

  /// The browser closes a socket whose server picked no subprotocol it offered; this checks the
  /// one picked is the RPC's.
  fn check_protocol(&self) -> Result<(), RpcClientError> {
    let state = self.shared.state();
    let picked = state.conn.as_ref().map(|c| c.socket.protocol());
    match picked {
      Some(p) if p == CodecId::Json.subprotocol() => Ok(()),
      Some(p) => Err(transport(format!(
        "the server picked the subprotocol {p:?}"
      ))),
      None => Err(closed()),
    }
  }

  /// The server's latest `hello`: session id, codec, frame cap, credit window.
  pub fn hello(&self) -> Hello {
    self
      .shared
      .state()
      .hello
      .clone()
      .expect("a connected client has read a hello")
  }

  /// The codec of this connection (JSON).
  pub fn codec(&self) -> CodecId {
    CodecId::Json
  }

  /// The configuration.
  pub fn config(&self) -> &WebWsConfig {
    &self.shared.config
  }

  /// Whether a socket is open (not lost, disconnected or closed).
  pub fn is_connected(&self) -> bool {
    self.shared.state().conn.is_some()
  }

  /// Open a call of `tag`: `payload` is the input (`null` for a client stream or a two-way
  /// stream), `after` the cursor a subscription resumes after. Its kind is unknown here, so it
  /// does not resume after a lost socket ([`open_kind`](Self::open_kind) does).
  ///
  /// # Errors
  ///
  /// [`RpcClientError::Transport`] when the socket is lost or closed, or the input does not
  /// encode.
  pub fn open(
    &self,
    tag: &str,
    payload: Value,
    after: Option<Cursor>,
  ) -> Result<WebWsCall, RpcClientError> {
    self.open_call(tag, None, None, payload, after)
  }

  /// [`WebWsClient::open`] of a procedure of `kind` at service version `v` (`None`: the newest
  /// the server serves). A server stream or a two-way stream of a resumable client
  /// ([`WebWsConfig::resumable`]) survives a lost socket.
  ///
  /// # Errors
  ///
  /// As [`WebWsClient::open`].
  pub fn open_kind(
    &self,
    kind: ProcedureKind,
    tag: &str,
    v: Option<u32>,
    payload: Value,
    after: Option<Cursor>,
  ) -> Result<WebWsCall, RpcClientError> {
    self.open_call(tag, Some(kind), v, payload, after)
  }

  fn open_call(
    &self,
    tag: &str,
    kind: Option<ProcedureKind>,
    v: Option<u32>,
    payload: Value,
    after: Option<Cursor>,
  ) -> Result<WebWsCall, RpcClientError> {
    let shared = &self.shared;
    let mut state = shared.state();
    if state.closed || state.resuming || state.conn.is_none() {
      return Err(closed());
    }
    let window = state.hello.as_ref().map_or(1, |h| h.window.max(1));
    let n = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let id = CallId::new(n).map_err(transport)?;
    let mut call = Frame::call(id, tag, payload);
    call.cursor = after;
    call.v = v;
    let text = encode(&call)?;
    let (tx, rx) = mpsc::unbounded_channel();
    let credits = Arc::new(Semaphore::new(window as usize));
    state.calls.insert(
      id,
      Slot {
        frames: tx,
        credits: Arc::clone(&credits),
        resumable: kind.is_some_and(resumable),
        sends: kind == Some(ProcedureKind::Bidi),
        absolute_credit: false,
        last: None,
      },
    );
    let sent = state.conn.as_ref().is_some_and(|conn| conn.send(&text));
    if !sent {
      state.calls.remove(&id);
      return Err(closed());
    }
    let epoch = state.epoch;
    drop(state);
    Ok(WebWsCall {
      id,
      frames: rx,
      credits,
      shared: Arc::clone(shared),
      window,
      read: 0,
      read_epoch: epoch,
      last: after,
      done: false,
    })
  }

  /// Call a query or mutation: its output, or its failure.
  ///
  /// # Errors
  ///
  /// [`RpcClientError::Failure`] (typed, reserved or `Rejected`), or
  /// [`RpcClientError::Transport`].
  pub async fn call(&self, tag: &str, payload: Value) -> Result<Value, RpcClientError> {
    self.open(tag, payload, None)?.finish().await
  }

  /// Call a client stream with `items` (sent as credits allow): its output.
  ///
  /// # Errors
  ///
  /// As [`WebWsClient::call`].
  pub async fn client_stream(
    &self,
    tag: &str,
    items: impl IntoIterator<Item = Value>,
  ) -> Result<Value, RpcClientError> {
    let call = self.open(tag, Value::Null, None)?;
    for item in items {
      call.send(item).await?;
    }
    call.end()?;
    call.finish().await
  }

  /// Drop the socket the way a network loss does: calls that do not resume end; with
  /// [`WebWsConfig::resumable`], server streams and two-way streams wait for
  /// [`reconnect`](Self::reconnect).
  pub fn disconnect(&self) {
    let mut state = self.shared.state();
    self.shared.detach(&mut state);
  }

  /// Open a new socket to the same URL and resume the session: the calls still waiting after a
  /// lost socket (server streams and two-way streams of a resumable client) are named in a
  /// `resume` frame with the last sequence cursor each received, and go on from there. An open
  /// socket is dropped first. Opening calls while this runs fails.
  ///
  /// # Errors
  ///
  /// [`RpcClientError::Transport`] when the client was closed, or the new socket failed before
  /// the server answered (the waiting calls stay for another attempt).
  pub async fn reconnect(&self) -> Result<Resumed, RpcClientError> {
    let shared = &self.shared;
    let (old, mut hellos) = {
      let mut state = shared.state();
      if state.closed {
        return Err(closed());
      }
      shared.detach(&mut state);
      state.epoch += 1;
      state.resuming = true;
      let old = state.hello.as_ref().map(|h| h.session);
      match shared.open_conn(&mut state) {
        Ok(hellos) => (old, hellos),
        Err(e) => {
          state.resuming = false;
          return Err(e);
        }
      }
    };
    let result = async {
      hellos
        .recv()
        .await
        .ok_or_else(|| transport("the server did not greet the new socket with a hello"))?;
      self.check_protocol()?;
      let calls: Vec<ResumeCall> = {
        let state = shared.state();
        let mut calls: Vec<ResumeCall> = state
          .calls
          .iter()
          .filter(|(_, slot)| slot.resumable)
          .map(|(id, slot)| ResumeCall {
            id: *id,
            cursor: slot.last.unwrap_or(Cursor::sequence(0)),
          })
          .collect();
        calls.sort_by_key(|c| c.id.get());
        calls
      };
      let (Some(session), false) = (old, calls.is_empty()) else {
        return Ok(Resumed {
          adopted: false,
          calls: 0,
        });
      };
      let n = calls.len();
      let resume = Resume { session, calls };
      let payload = serde_json::to_value(&resume).map_err(transport)?;
      shared.send(&Frame::new(CallId::CONNECTION, FrameKind::Resume).with_payload(payload))?;
      let answer = hellos
        .recv()
        .await
        .ok_or_else(|| transport("the server did not answer the resume"))?;
      Ok(Resumed {
        adopted: answer.session == session,
        calls: n,
      })
    }
    .await;
    shared.state().resuming = false;
    result
  }

  /// Close the socket and end every call (resumable or not); the client cannot reconnect.
  pub fn close(&self) {
    let mut state = self.shared.state();
    state.closed = true;
    self.shared.detach(&mut state);
  }
}

// ---------------------------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------------------------

/// One open call on a [`WebWsClient`].
pub struct WebWsCall {
  id: CallId,
  frames: mpsc::UnboundedReceiver<Delivered>,
  credits: Arc<Semaphore>,
  shared: Arc<Shared>,
  window: u32,
  /// Items read since the last grant, on socket generation `read_epoch`.
  read: u32,
  read_epoch: u64,
  last: Option<Cursor>,
  done: bool,
}

impl std::fmt::Debug for WebWsCall {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("WebWsCall")
      .field("id", &self.id)
      .field("done", &self.done)
      .field("last_cursor", &self.last)
      .finish_non_exhaustive()
  }
}

impl WebWsCall {
  /// The call id.
  pub fn id(&self) -> CallId {
    self.id
  }

  /// The cursor of the last item read (or the one the call resumed after): a subscription
  /// resumes after it in a new call.
  pub fn last_cursor(&self) -> Option<Cursor> {
    self.last
  }

  fn sink(&self) -> ItemSink {
    ItemSink {
      id: self.id,
      credits: Arc::clone(&self.credits),
      shared: Arc::clone(&self.shared),
    }
  }

  /// Count an item of socket generation `epoch` as read, granting credits back half a window at
  /// a time. Items of an earlier generation were credited by the resume.
  fn grant(&mut self, epoch: u64) {
    let current = self.shared.state().epoch;
    if epoch != current {
      return;
    }
    if self.read_epoch != current {
      self.read_epoch = current;
      self.read = 0;
    }
    self.read += 1;
    if self.read >= (self.window / 2).max(1) {
      let grant = Frame::credit(self.id, self.read);
      self.read = 0;
      // Lost with the socket: a resume counts the items as credited.
      let _ = self.shared.send(&grant);
    }
  }

  /// The next frame from the server: `None` once the exit was read, `Some(None)` when the
  /// socket was lost first.
  async fn recv(&mut self) -> Option<Option<Frame>> {
    if self.done {
      return None;
    }
    let Some(Delivered { epoch, frame }) = self.frames.recv().await else {
      self.done = true;
      return Some(None);
    };
    if frame.kind == FrameKind::Exit {
      self.done = true;
    } else {
      if frame.cursor.is_some() {
        self.last = frame.cursor;
      }
      self.grant(epoch);
    }
    Some(Some(frame))
  }

  /// The next event: items, then one [`CallEvent::Exit`], then `None`. Reading an item grants
  /// the server a credit back (half a window at a time).
  pub async fn next(&mut self) -> Option<CallEvent> {
    Some(match self.recv().await? {
      None => CallEvent::Exit(Err(closed())),
      Some(frame) if frame.kind == FrameKind::Exit => CallEvent::Exit(exit_result(frame.payload)),
      Some(frame) => CallEvent::Item {
        cursor: frame.cursor,
        value: frame.payload.unwrap_or(Value::Null),
      },
    })
  }

  /// Send one item of a client stream or two-way stream, waiting for a credit.
  ///
  /// # Errors
  ///
  /// [`RpcClientError::Transport`] when the socket is lost or closed.
  pub async fn send(&self, item: Value) -> Result<(), RpcClientError> {
    self.sink().send(item).await
  }

  /// End this side's input (half-close).
  ///
  /// # Errors
  ///
  /// [`RpcClientError::Transport`] when the socket is lost or closed.
  pub fn end(&self) -> Result<(), RpcClientError> {
    self.sink().end()
  }

  /// Interrupt the call; its exit (`Cancelled`) still arrives.
  ///
  /// # Errors
  ///
  /// [`RpcClientError::Transport`] when the socket is lost or closed.
  pub fn cancel(&self) -> Result<(), RpcClientError> {
    self.shared.send(&Frame::new(self.id, FrameKind::Cancel))
  }

  /// Skip the items and wait for the exit: the output, or the failure.
  ///
  /// # Errors
  ///
  /// As [`WebWsClient::call`].
  pub async fn finish(mut self) -> Result<Value, RpcClientError> {
    loop {
      match self.next().await {
        Some(CallEvent::Exit(result)) => return result,
        Some(CallEvent::Item { .. }) => {}
        None => return Err(closed()),
      }
    }
  }

  /// The next frame, an `exit` (`Cancelled`) standing in for a socket lost first.
  async fn next_frame(&mut self) -> Option<Frame> {
    Some(self.recv().await?.unwrap_or_else(|| lost(self.id)))
  }

  /// The frames as a stream: `item`s, then one `exit`.
  fn into_frames(self) -> FrameStream {
    Box::pin(futures_util::stream::unfold(self, |mut call| async move {
      call.next_frame().await.map(|frame| (frame, call))
    }))
  }

  /// Wait for the exit, skipping items.
  async fn exit(&mut self) -> Result<WireExit, TransportError> {
    loop {
      match self.next_frame().await {
        Some(frame) if frame.kind == FrameKind::Exit => return unary_exit(&frame),
        Some(_) => {}
        None => return Err(TransportError::Protocol("the call has ended".to_owned())),
      }
    }
  }
}

impl Drop for WebWsCall {
  fn drop(&mut self) {
    let removed = self.shared.state().calls.remove(&self.id).is_some();
    if removed && !self.done {
      let _ = self.shared.send(&Frame::new(self.id, FrameKind::Cancel));
    }
  }
}

/// The sending half of a call: items against credits, the half-close.
struct ItemSink {
  id: CallId,
  credits: Arc<Semaphore>,
  shared: Arc<Shared>,
}

impl ItemSink {
  async fn send(&self, item: Value) -> Result<(), RpcClientError> {
    self.credits.acquire().await.map_err(|_| closed())?.forget();
    let frame = Frame::new(self.id, FrameKind::Item).with_payload(item);
    self.shared.send(&frame)
  }

  fn end(&self) -> Result<(), RpcClientError> {
    let frame = Frame::new(self.id, FrameKind::End).with_flags(FrameFlags::END);
    self.shared.send(&frame)
  }

  /// Send `items` as credits allow, then end the input.
  async fn feed(self, mut items: ItemReceiver) {
    while let Some(item) = items.recv().await {
      if self.send(item).await.is_err() {
        return;
      }
    }
    let _ = self.end();
  }
}

// ---------------------------------------------------------------------------------------------
// Generated clients (`service::RpcTransport`)
// ---------------------------------------------------------------------------------------------

fn io(err: RpcClientError) -> TransportError {
  TransportError::Io(err.to_string())
}

/// A two-way stream's frames, feeding the client's items while they are read (there is no task
/// to spawn on: the feeding is polled with the frames). Dropping it stops the feeding and cancels
/// the call.
struct Feeding {
  frames: FrameStream,
  feeder: Option<BoxFuture<()>>,
}

impl futures_util::Stream for Feeding {
  type Item = Frame;

  fn poll_next(
    mut self: std::pin::Pin<&mut Self>,
    cx: &mut std::task::Context<'_>,
  ) -> std::task::Poll<Option<Frame>> {
    if let Some(feeder) = self.feeder.as_mut()
      && feeder.as_mut().poll(cx).is_ready()
    {
      self.feeder = None;
    }
    self.frames.as_mut().poll_next(cx)
  }
}

/// Generated clients (`<Trait>Client<WebWsClient>`) call every kind over this socket. A call
/// refused before it ran is [`TransportError::Refused`] for queries, mutations and client streams;
/// a stream kind sees it as its `exit` frame. Server streams and two-way streams are opened with
/// their kind, so they resume when the client is [resumable](WebWsConfig::resumable).
impl RpcTransport for WebWsClient {
  fn unary(&self, call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>> {
    let opened = self.open_kind(call.kind, &call.tag, Some(call.version), call.payload, None);
    Box::pin(async move { opened.map_err(io)?.exit().await })
  }

  fn server_stream(&self, call: TransportCall) -> BoxFuture<Result<FrameStream, TransportError>> {
    let opened = self.open_kind(
      ProcedureKind::ServerStream,
      &call.tag,
      Some(call.version),
      call.payload,
      None,
    );
    Box::pin(async move { Ok(opened.map_err(io)?.into_frames()) })
  }

  fn client_stream(
    &self,
    call: TransportCall,
    items: ItemReceiver,
  ) -> BoxFuture<Result<WireExit, TransportError>> {
    let opened = self.open_kind(
      ProcedureKind::ClientStream,
      &call.tag,
      Some(call.version),
      Value::Null,
      None,
    );
    Box::pin(async move {
      let mut ws = opened.map_err(io)?;
      let feed = ws.sink().feed(items);
      match futures_util::future::select(Box::pin(feed), Box::pin(ws.exit())).await {
        futures_util::future::Either::Left(((), exit)) => exit.await,
        futures_util::future::Either::Right((exit, _feed)) => exit,
      }
    })
  }

  fn bidi(
    &self,
    call: TransportCall,
    items: ItemReceiver,
  ) -> BoxFuture<Result<FrameStream, TransportError>> {
    let opened = self.open_kind(
      ProcedureKind::Bidi,
      &call.tag,
      Some(call.version),
      Value::Null,
      None,
    );
    Box::pin(async move {
      let ws = opened.map_err(io)?;
      let feeder: BoxFuture<()> = Box::pin(ws.sink().feed(items));
      let frames: FrameStream = Box::pin(Feeding {
        frames: ws.into_frames(),
        feeder: Some(feeder),
      });
      Ok(frames)
    })
  }

  fn subscribe(
    &self,
    call: TransportCall,
    after: Option<Cursor>,
  ) -> BoxFuture<Result<FrameStream, TransportError>> {
    let opened = self.open_kind(
      ProcedureKind::Subscription,
      &call.tag,
      Some(call.version),
      call.payload,
      after,
    );
    Box::pin(async move { Ok(opened.map_err(io)?.into_frames()) })
  }
}

// Native unit tests of the routing and credit rules (no socket: the browser tests are in
// `tests/rpc-web-interop`).
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;
  use crate::wire::SessionId;
  use serde_json::json;

  fn id(n: u64) -> CallId {
    CallId::new(n).unwrap()
  }

  fn state() -> State {
    State {
      conn: None,
      graveyard: Vec::new(),
      hello: None,
      calls: HashMap::new(),
      epoch: 4,
      serial: 0,
      resuming: false,
      closed: false,
    }
  }

  fn slot(
    state: &mut State,
    n: u64,
    kind: ProcedureKind,
  ) -> (mpsc::UnboundedReceiver<Delivered>, Arc<Semaphore>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let credits = Arc::new(Semaphore::new(2));
    state.calls.insert(
      id(n),
      Slot {
        frames: tx,
        credits: Arc::clone(&credits),
        resumable: resumable(kind),
        sends: kind == ProcedureKind::Bidi,
        absolute_credit: false,
        last: None,
      },
    );
    (rx, credits)
  }

  fn shared(resumable: bool) -> Shared {
    Shared {
      url: "ws://h/rpc/ws".to_owned(),
      config: WebWsConfig::new().resumable(resumable),
      state: Mutex::new(state()),
      next_id: AtomicU64::new(1),
    }
  }

  #[test]
  fn configs_and_kinds() {
    assert!(!WebWsConfig::new().is_resumable());
    assert!(WebWsConfig::default().resumable(true).is_resumable());
    assert!(resumable(ProcedureKind::ServerStream) && resumable(ProcedureKind::Bidi));
    for kind in [
      ProcedureKind::Query,
      ProcedureKind::Mutation,
      ProcedureKind::ClientStream,
      ProcedureKind::Subscription,
    ] {
      assert!(!resumable(kind));
    }
    assert_eq!(closed().to_string(), "transport: the rpc websocket closed");
  }

  #[test]
  fn frames_route_by_call_and_track_sequence_cursors() {
    let mut st = state();
    let (mut rx, credits) = slot(&mut st, 1, ProcedureKind::ServerStream);
    let item = Frame::new(id(1), FrameKind::Item)
      .with_payload(json!(1))
      .with_cursor(Cursor::sequence(7));
    route(&mut st, item);
    let got = rx.try_recv().unwrap();
    assert_eq!((got.epoch, got.frame.payload), (4, Some(json!(1))));
    assert_eq!(st.calls[&id(1)].last, Some(Cursor::sequence(7)));
    // An event cursor (a subscription's) is not a session position.
    route(
      &mut st,
      Frame::new(id(1), FrameKind::Item).with_cursor(Cursor::events(9)),
    );
    assert_eq!(st.calls[&id(1)].last, Some(Cursor::sequence(7)));
    // Credits add up to the clamp; frames of unknown calls are ignored.
    route(&mut st, Frame::credit(id(1), 3));
    assert_eq!(credits.available_permits(), 5);
    route(&mut st, Frame::credit(id(1), u32::MAX));
    assert_eq!(credits.available_permits(), MAX_GRANTED);
    route(&mut st, Frame::new(id(9), FrameKind::Item));
    // The exit closes the slot.
    route(&mut st, Frame::new(id(1), FrameKind::Exit));
    assert!(st.calls.is_empty());
    let hello = Hello {
      session: SessionId::random(),
      codec: "idrpc.json.v1".to_owned(),
      max_frame: 65_536,
      window: 8,
    };
    let greeting = Frame::new(CallId::CONNECTION, FrameKind::Hello)
      .with_payload(serde_json::to_value(&hello).unwrap());
    route(&mut st, greeting);
    assert_eq!(st.hello, Some(hello));
  }

  #[test]
  fn a_lost_socket_keeps_only_resumable_streams_of_a_resumable_client() {
    for (resume, kept) in [(false, 0), (true, 2)] {
      let shared = shared(resume);
      let mut st = shared.state();
      let _q = slot(&mut st, 1, ProcedureKind::Query);
      let _s = slot(&mut st, 2, ProcedureKind::ServerStream);
      let (_rx, credits) = slot(&mut st, 3, ProcedureKind::Bidi);
      let _sub = slot(&mut st, 4, ProcedureKind::Subscription);
      shared.detach(&mut st);
      assert_eq!(st.calls.len(), kept);
      if resume {
        // The two-way stream's send window restarts at the first credit after the resume.
        assert_eq!(credits.available_permits(), 0);
        assert!(st.calls[&id(3)].absolute_credit);
        route(&mut st, Frame::credit(id(3), 4));
        assert_eq!(credits.available_permits(), 4);
        route(&mut st, Frame::credit(id(3), 1));
        assert_eq!(credits.available_permits(), 5);
      }
      st.closed = true;
      shared.detach(&mut st);
      assert!(st.calls.is_empty());
    }
  }

  #[test]
  fn sends_without_a_socket_fail() {
    let shared = shared(true);
    let err = shared.send(&Frame::new(id(1), FrameKind::Cancel));
    assert!(matches!(err, Err(RpcClientError::Transport(_))));
    assert!(
      encode(&Frame::new(id(1), FrameKind::End))
        .unwrap()
        .contains("end")
    );
  }
}
