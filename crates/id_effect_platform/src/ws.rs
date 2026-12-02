//! An inbound WebSocket as a [`Stream`] (feature `ws`): [`connect`] dials `ws://` or `wss://`
//! and yields every text and binary message the server sends.
//!
//! - **SSRF**: the host is resolved here, every address goes through the policy's
//!   [`SsrfPolicy::check_resolved`] (the same rules as the HTTP client), and the socket connects
//!   to a checked address, so there is no window for DNS rebinding.
//! - **TLS**: `wss://` uses rustls with the platform verifier, plus any CA root the policy adds
//!   ([`WsPolicy::add_root_certificate_der`]).
//! - **Liveness**: every [`ping_interval`](WsPolicy::ping_interval) the client sends a ping. A
//!   ping still unanswered when the next one is due ends the connection with
//!   [`WsError::PongTimeout`]. The server's pings are answered with pongs.
//! - **Reconnect**: with a [`Reconnect`] schedule, a dropped or closed connection is dialled
//!   again after the schedule's delay; the schedule restarts after every successful connection,
//!   and when it is done the stream fails with the last error. [`WsPolicy::on_connect`] supplies
//!   the messages to send on every (re)connection, e.g. the subscriptions to restore.
//!   Messages the server sent while disconnected are lost; resume on the protocol level (a
//!   cursor in the subscribe message) where that matters.
//! - **Backpressure**: at most [`WsPolicy::buffer`] messages wait for the consumer; beyond that the
//!   client stops reading and the TCP window closes.
//!
//! Without reconnect, a close from the server ends the stream (`None`) and any other failure
//! fails it. Dropping the stream (or interrupting the fiber pulling it) closes the socket.
//!
//! ```rust,no_run
//! use std::time::Duration;
//! use id_effect::Schedule;
//! use id_effect_platform::ws::{Reconnect, WsMessage, WsPolicy, connect};
//!
//! let policy = WsPolicy::new()
//!   .reconnect(Reconnect::new(
//!     Schedule::exponential(Duration::from_millis(200)).up_to(Duration::from_secs(60)),
//!   ))
//!   .on_connect(|| vec![WsMessage::Text(r#"{"subscribe":"trades"}"#.into())]);
//! let trades = connect("wss://feed.example.com/ws", policy);
//! ```

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use id_effect::time::Instant;
use id_effect::{Schedule, ScheduleState, Stream, from_async};
use reqwest::Url;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

use crate::http::SsrfPolicy;

/// A message from the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsMessage {
  /// A text frame.
  Text(String),
  /// A binary frame.
  Binary(Bytes),
}

impl WsMessage {
  fn into_frame(self) -> Message {
    match self {
      WsMessage::Text(t) => Message::Text(t.into()),
      WsMessage::Binary(b) => Message::Binary(b),
    }
  }
}

/// Why a WebSocket stream failed (or, with [`Reconnect`], why it reconnected).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WsError {
  /// The URL is not a `ws://` or `wss://` URL with a host. Never retried.
  InvalidUrl(String),
  /// The SSRF policy refused the host or one of its addresses. Never retried.
  Blocked(String),
  /// DNS, TCP, TLS or the upgrade failed.
  Connect(String),
  /// The connection failed after the upgrade (a protocol error, a reset).
  Protocol(String),
  /// The server closed the connection (or it dropped without a close frame: code 1006).
  Closed {
    /// The close code.
    code: u16,
    /// The close reason.
    reason: String,
  },
  /// A ping was not answered before the next one was due.
  PongTimeout,
}

impl WsError {
  /// Whether a [`Reconnect`] schedule may retry after this error (not for an invalid URL or an
  /// SSRF refusal: dialling again would fail the same way).
  pub fn is_retryable(&self) -> bool {
    !matches!(self, WsError::InvalidUrl(_) | WsError::Blocked(_))
  }
}

impl fmt::Display for WsError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      WsError::InvalidUrl(m) => write!(f, "websocket url: {m}"),
      WsError::Blocked(m) => write!(f, "websocket refused by the SSRF policy: {m}"),
      WsError::Connect(m) => write!(f, "websocket connect: {m}"),
      WsError::Protocol(m) => write!(f, "websocket: {m}"),
      WsError::Closed { code, reason } => write!(f, "websocket closed ({code}): {reason}"),
      WsError::PongTimeout => write!(f, "websocket: ping not answered"),
    }
  }
}

impl std::error::Error for WsError {}

/// When to dial again after a disconnection: a [`Schedule`] stepped with each [`WsError`]. Its
/// delay is the wait before the next dial; when it is done the stream fails with that error.
#[derive(Clone)]
pub struct Reconnect {
  schedule: Arc<Schedule<(), WsError>>,
}

impl Reconnect {
  /// Reconnect on `schedule` (e.g. `Schedule::exponential(..).up_to(..)`, or with
  /// `Schedule::recurs(n)` intersected in to cap the attempts).
  pub fn new<O: Send + 'static>(schedule: Schedule<O, WsError>) -> Self {
    Self {
      schedule: Arc::new(schedule.map(|_| ())),
    }
  }

  /// Reconnect after a fixed `delay`, forever.
  pub fn spaced(delay: Duration) -> Self {
    Self::new(Schedule::spaced(delay))
  }
}

impl fmt::Debug for Reconnect {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("Reconnect(..)")
  }
}

type OnConnect = Arc<dyn Fn() -> Vec<WsMessage> + Send + Sync>;

/// How [`connect`] dials and keeps a connection: the SSRF policy, TLS roots, ping interval,
/// reconnect schedule, subscribe-on-connect hook and buffer.
#[derive(Clone)]
pub struct WsPolicy {
  ssrf: SsrfPolicy,
  root_certificates: Vec<Vec<u8>>,
  ping_interval: Option<Duration>,
  reconnect: Option<Reconnect>,
  on_connect: Option<OnConnect>,
  buffer: usize,
}

impl fmt::Debug for WsPolicy {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("WsPolicy")
      .field("ssrf", &self.ssrf)
      .field("root_certificates", &self.root_certificates.len())
      .field("ping_interval", &self.ping_interval)
      .field("reconnect", &self.reconnect.is_some())
      .field("on_connect", &self.on_connect.is_some())
      .field("buffer", &self.buffer)
      .finish()
  }
}

impl Default for WsPolicy {
  fn default() -> Self {
    Self::new()
  }
}

impl WsPolicy {
  /// The default SSRF policy (private ranges refused), platform roots, a ping every 30 s, no
  /// reconnect, no hook, a 64-message buffer.
  pub fn new() -> Self {
    Self {
      ssrf: SsrfPolicy::new(),
      root_certificates: Vec::new(),
      ping_interval: Some(Duration::from_secs(30)),
      reconnect: None,
      on_connect: None,
      buffer: 64,
    }
  }

  /// The SSRF policy the host and its addresses must pass.
  pub fn ssrf(mut self, policy: SsrfPolicy) -> Self {
    self.ssrf = policy;
    self
  }

  /// Also trust this CA root (DER) for `wss://`.
  pub fn add_root_certificate_der(mut self, der: impl Into<Vec<u8>>) -> Self {
    self.root_certificates.push(der.into());
    self
  }

  /// Ping every `interval` (`None`: never ping, and never time out).
  pub fn ping_interval(mut self, interval: Option<Duration>) -> Self {
    self.ping_interval = interval;
    self
  }

  /// Dial again after a disconnection, on `reconnect`'s schedule.
  pub fn reconnect(mut self, reconnect: Reconnect) -> Self {
    self.reconnect = Some(reconnect);
    self
  }

  /// Messages to send on every connection, the first and each reconnection, before reading (the
  /// subscribe-on-connect hook).
  pub fn on_connect(mut self, hook: impl Fn() -> Vec<WsMessage> + Send + Sync + 'static) -> Self {
    self.on_connect = Some(Arc::new(hook));
    self
  }

  /// How many messages may wait for the consumer (at least 1).
  pub fn buffer(mut self, messages: usize) -> Self {
    self.buffer = messages.max(1);
    self
  }
}

type Item = Result<WsMessage, WsError>;

/// The messages the server at `url` sends (see the [module docs](self)). Nothing is dialled until
/// the stream is first pulled; that pull needs a tokio runtime.
pub fn connect(url: impl Into<String>, policy: WsPolicy) -> Stream<WsMessage, WsError> {
  let (tx, rx) = mpsc::channel::<Item>(policy.buffer);
  let start = Arc::new(Mutex::new(Some((url.into(), policy, tx))));
  let rx = Arc::new(tokio::sync::Mutex::new(rx));
  Stream::from_pull(move |_| {
    let (start, rx) = (Arc::clone(&start), Arc::clone(&rx));
    from_async(move || async move {
      let pending = start.lock().unwrap_or_else(PoisonError::into_inner).take();
      if let Some((url, policy, tx)) = pending {
        tokio::spawn(feed(url, policy, tx));
      }
      match rx.lock().await.recv().await {
        Some(Ok(message)) => Ok(Some(vec![message])),
        Some(Err(e)) => Err(e),
        None => Ok(None),
      }
    })
  })
}

/// How one connection ended.
enum Ended {
  /// The consumer dropped the stream.
  ConsumerGone,
  /// The connection ended for this reason.
  Because(WsError),
}

/// The feeder task: dial, read until the connection ends, reconnect on the schedule.
async fn feed(url: String, policy: WsPolicy, tx: mpsc::Sender<Item>) {
  let mut state: Option<ScheduleState> = None;
  loop {
    let ended = match dial(&url, &policy).await {
      Ok(socket) => {
        state = None;
        session(socket, &policy, &tx).await
      }
      Err(e) => Ended::Because(e),
    };
    let error = match ended {
      Ended::ConsumerGone => return,
      Ended::Because(e) => e,
    };
    let retry = match &policy.reconnect {
      Some(r) if error.is_retryable() => {
        let s = state.take().unwrap_or_else(|| r.schedule.start());
        let step = r.schedule.step(Instant::now(), &error, s);
        if step.is_done() {
          None
        } else {
          let delay = step.delay().unwrap_or_default();
          state = Some(step.into_parts().0);
          Some(delay)
        }
      }
      _ => None,
    };
    match retry {
      Some(delay) => {
        tokio::select! {
          () = tokio::time::sleep(delay) => {}
          () = tx.closed() => return,
        }
      }
      None => {
        // Without reconnect a close ends the stream; anything else fails it.
        if !(policy.reconnect.is_none() && matches!(error, WsError::Closed { .. })) {
          let _ = tx.send(Err(error)).await;
        }
        return;
      }
    }
  }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Resolves, checks and connects to `url`, then upgrades.
async fn dial(url: &str, policy: &WsPolicy) -> Result<Socket, WsError> {
  let parsed = Url::parse(url).map_err(|e| WsError::InvalidUrl(format!("{url:?}: {e}")))?;
  let tls = match parsed.scheme() {
    "ws" => false,
    "wss" => true,
    other => {
      return Err(WsError::InvalidUrl(format!(
        "scheme `{other}` is not ws or wss"
      )));
    }
  };
  let host_name = match parsed.host_str() {
    Some(h) if !h.is_empty() => h.to_owned(),
    _ => return Err(WsError::InvalidUrl(format!("{url:?} has no host"))),
  };
  let port = parsed
    .port_or_known_default()
    .unwrap_or(if tls { 443 } else { 80 });
  // An IPv6 literal's host is bracketed (`[::1]`).
  let bare = host_name.trim_start_matches('[').trim_end_matches(']');
  let addrs: Vec<SocketAddr> = match bare.parse::<IpAddr>() {
    Ok(ip) => vec![SocketAddr::new(ip, port)],
    Err(_) => tokio::net::lookup_host((bare, port))
      .await
      .map_err(|e| WsError::Connect(format!("resolving {bare}: {e}")))?
      .collect(),
  };
  policy
    .ssrf
    .check_resolved(&host_name, addrs.iter().map(SocketAddr::ip))
    .map_err(|e| WsError::Blocked(e.to_string()))?;
  let tcp = TcpStream::connect(&addrs[..])
    .await
    .map_err(|e| WsError::Connect(format!("{host_name}:{port}: {e}")))?;
  let _ = tcp.set_nodelay(true);
  let request = url
    .into_client_request()
    .map_err(|e| WsError::InvalidUrl(e.to_string()))?;
  let connector = if tls {
    Connector::Rustls(tls_config(&policy.root_certificates)?)
  } else {
    Connector::Plain
  };
  let (socket, _response) =
    tokio_tungstenite::client_async_tls_with_config(request, tcp, None, Some(connector))
      .await
      .map_err(|e| WsError::Connect(e.to_string()))?;
  Ok(socket)
}

/// Reads one connection until it ends: the hook's messages first, then every frame, pinging on
/// the interval.
async fn session(socket: Socket, policy: &WsPolicy, tx: &mpsc::Sender<Item>) -> Ended {
  let (mut sink, mut frames) = socket.split();
  if let Some(hook) = &policy.on_connect {
    for message in hook() {
      if let Err(e) = sink.send(message.into_frame()).await {
        return Ended::Because(WsError::Protocol(e.to_string()));
      }
    }
  }
  // Without pings the branch is disabled; the period only has to be a valid one.
  let period = policy.ping_interval.unwrap_or(Duration::from_secs(86_400));
  let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
  let mut awaiting_pong = false;
  loop {
    tokio::select! {
      frame = frames.next() => {
        let message = match frame {
          None => return Ended::Because(WsError::Closed { code: 1006, reason: "connection dropped".into() }),
          Some(Err(e)) => return Ended::Because(WsError::Protocol(e.to_string())),
          Some(Ok(Message::Text(t))) => WsMessage::Text(t.as_str().to_owned()),
          Some(Ok(Message::Binary(b))) => WsMessage::Binary(b),
          Some(Ok(Message::Pong(_))) => {
            awaiting_pong = false;
            continue;
          }
          // tungstenite answers pings itself.
          Some(Ok(Message::Ping(_) | Message::Frame(_))) => continue,
          Some(Ok(Message::Close(frame))) => {
            let (code, reason) = frame.map_or((1005, String::new()), |f| (u16::from(f.code), f.reason.as_str().to_owned()));
            return Ended::Because(WsError::Closed { code, reason });
          }
        };
        if tx.send(Ok(message)).await.is_err() {
          return Ended::ConsumerGone;
        }
      }
      _ = ping.tick(), if policy.ping_interval.is_some() => {
        if awaiting_pong {
          return Ended::Because(WsError::PongTimeout);
        }
        if let Err(e) = sink.send(Message::Ping(Bytes::new())).await {
          return Ended::Because(WsError::Protocol(e.to_string()));
        }
        awaiting_pong = true;
      }
      () = tx.closed() => {
        let _ = sink.close().await;
        return Ended::ConsumerGone;
      }
    }
  }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
  rustls::crypto::CryptoProvider::get_default()
    .cloned()
    .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
}

/// The rustls client config of `wss://`: the platform verifier, trusting `extra` roots too.
fn build_tls(extra: &[Vec<u8>]) -> Result<Arc<rustls::ClientConfig>, String> {
  let provider = provider();
  let extra = extra
    .iter()
    .map(|der| rustls::pki_types::CertificateDer::from(der.clone()));
  #[cfg(not(target_os = "android"))]
  let verifier =
    rustls_platform_verifier::Verifier::new_with_extra_roots(extra, Arc::clone(&provider));
  #[cfg(target_os = "android")]
  let verifier = if extra.len() > 0 {
    Err(rustls::Error::General(
      "extra CA roots are not supported on Android".to_owned(),
    ))
  } else {
    rustls_platform_verifier::Verifier::new(Arc::clone(&provider))
  };
  let verifier = verifier.map_err(|e| format!("wss trust roots: {e}"))?;
  let mut config = rustls::ClientConfig::builder_with_provider(provider)
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("wss tls: {e}"))?
    // A custom verifier is how rustls takes the platform verifier; it verifies, it does not
    // weaken anything.
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(verifier))
    .with_no_client_auth();
  config.alpn_protocols = vec![b"http/1.1".to_vec()];
  Ok(Arc::new(config))
}

/// [`build_tls`], with the platform-roots-only config built once per process.
fn tls_config(extra: &[Vec<u8>]) -> Result<Arc<rustls::ClientConfig>, WsError> {
  static PLATFORM: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
  if extra.is_empty() {
    PLATFORM.get_or_init(|| build_tls(&[])).clone()
  } else {
    build_tls(extra)
  }
  .map_err(WsError::Connect)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn retryable_errors() {
    assert!(!WsError::InvalidUrl("x".into()).is_retryable());
    assert!(!WsError::Blocked("x".into()).is_retryable());
    assert!(WsError::PongTimeout.is_retryable());
    assert!(
      WsError::Closed {
        code: 1000,
        reason: String::new()
      }
      .is_retryable()
    );
    assert_eq!(
      WsError::Closed {
        code: 1001,
        reason: "bye".into()
      }
      .to_string(),
      "websocket closed (1001): bye"
    );
  }

  #[test]
  fn policy_builders() {
    let p = WsPolicy::new()
      .buffer(0)
      .ping_interval(None)
      .reconnect(Reconnect::spaced(Duration::from_millis(5)))
      .on_connect(Vec::new)
      .add_root_certificate_der(vec![1]);
    assert_eq!(p.buffer, 1);
    assert_eq!(p.ping_interval, None);
    let debug = format!("{p:?}");
    assert!(debug.contains("reconnect: true") && debug.contains("root_certificates: 1"));
  }

  #[test]
  fn frames_of_messages() {
    assert_eq!(
      WsMessage::Text("a".into()).into_frame(),
      Message::Text("a".into())
    );
    assert_eq!(
      WsMessage::Binary(Bytes::from_static(b"b")).into_frame(),
      Message::Binary(Bytes::from_static(b"b"))
    );
  }
}
