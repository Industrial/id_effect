//! `LISTEN` as a stream ([`PgNotifications`]), and as a wake-up for pollers
//! ([`PgNotifications::wake`]).
//!
//! A dedicated connection (sqlx's `PgListener`, taken from the pool's options) listens on the
//! channels. When it drops, the listener reconnects and listens on every channel again, waiting
//! [`reconnect_delay`](PgNotifications::with_reconnect_delay) between failed attempts.
//! Notifications sent while it was disconnected are lost: PostgreSQL does not queue them for an
//! absent listener.
//!
//! That is why a notification should be a wake-up, not the data. A poller (an event subscription,
//! a job worker) waits on its poll interval *or* the next notification, then reads the table,
//! which stays the source of truth. A lost notification only costs one poll interval of
//! latency, and [`wake`](PgNotifications::wake) also fires after every reconnect, so pollers
//! re-check what they may have missed.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use id_effect::{Stream, WakeSignal, from_async};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::mpsc;

use super::error::sqlx_error;
use crate::SqlError;

/// One `NOTIFY` received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
  /// The channel it was sent on.
  pub channel: String,
  /// Its payload (empty when the sender gave none).
  pub payload: String,
  /// The process id of the sending backend.
  pub process_id: u32,
}

/// Listens on PostgreSQL notification channels, as a stream ([`stream`](Self::stream)) or as a
/// wake-up for pollers ([`wake`](Self::wake)).
///
/// A dedicated connection listens; when it drops, it reconnects and listens on every channel
/// again. Notifications sent while it was disconnected are lost (PostgreSQL does not queue them
/// for an absent listener), so treat a notification as a wake-up and keep the table the source
/// of truth: a poller waits on its poll interval *or* the next notification, then reads.
/// [`wake`](Self::wake) also fires after every reconnect, so pollers re-check what they missed.
#[derive(Clone)]
pub struct PgNotifications {
  pool: PgPool,
  channels: Vec<String>,
  reconnect_delay: Duration,
}

impl fmt::Debug for PgNotifications {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("PgNotifications")
      .field("channels", &self.channels)
      .field("reconnect_delay", &self.reconnect_delay)
      .finish_non_exhaustive()
  }
}

impl PgNotifications {
  /// Listens on `channels` over a connection made with `pool`'s options (not one of its pooled
  /// connections: a listening connection is held for as long as the stream lives).
  pub fn new(pool: PgPool, channels: impl IntoIterator<Item = impl Into<String>>) -> Self {
    Self {
      pool,
      channels: channels.into_iter().map(Into::into).collect(),
      reconnect_delay: Duration::from_secs(1),
    }
  }

  /// How long to wait after a failed connect or receive before trying again (default 1 s).
  #[must_use]
  pub fn with_reconnect_delay(mut self, delay: Duration) -> Self {
    self.reconnect_delay = delay;
    self
  }

  /// The channels listened on.
  pub fn channels(&self) -> &[String] {
    &self.channels
  }

  /// Every notification on the channels, in arrival order. The stream never ends and never
  /// fails: connection failures are retried. Nothing connects until the first pull, which needs
  /// a tokio runtime. Dropping the stream closes the listening connection.
  pub fn stream(&self) -> Stream<Notification, SqlError> {
    let (tx, rx) = mpsc::channel::<Notification>(256);
    let start = Arc::new(Mutex::new(Some((self.clone(), tx))));
    let rx = Arc::new(tokio::sync::Mutex::new(rx));
    Stream::from_pull(move |_| {
      let (start, rx) = (Arc::clone(&start), Arc::clone(&rx));
      from_async(move || async move {
        let pending = start.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((this, tx)) = pending {
          tokio::spawn(this.listen(Sink::Stream(tx)));
        }
        Ok(rx.lock().await.recv().await.map(|n| vec![n]))
      })
    })
  }

  /// Notifies `signal` on every notification, and after every reconnect (pollers then re-check
  /// what they may have missed while disconnected). Listens until the returned [`WakeFeed`] is
  /// dropped. Must be called inside a tokio runtime.
  pub fn wake(&self, signal: WakeSignal) -> WakeFeed {
    WakeFeed(tokio::spawn(self.clone().listen(Sink::Wake(signal))))
  }

  /// The listening loop: connect, listen, forward; reconnect on failure.
  async fn listen(self, sink: Sink) {
    let mut listener: Option<PgListener> = None;
    loop {
      if sink.is_closed() {
        return;
      }
      let l = match listener.as_mut() {
        Some(l) => l,
        None => match self.connect().await {
          Ok(l) => {
            // A (re)connection: whatever was sent meanwhile is lost, so wake pollers to look.
            sink.reconnected();
            listener.insert(l)
          }
          Err(_) => {
            tokio::time::sleep(self.reconnect_delay).await;
            continue;
          }
        },
      };
      // `try_recv` answers `None` when the connection dropped; the next call reconnects and
      // listens again on every channel.
      let received = tokio::select! {
        r = l.try_recv() => r,
        () = sink.closed() => return,
      };
      match received {
        Ok(Some(n)) => {
          let n = Notification {
            channel: n.channel().to_owned(),
            payload: n.payload().to_owned(),
            process_id: n.process_id(),
          };
          if !sink.send(n).await {
            return;
          }
        }
        Ok(None) => sink.reconnected(),
        Err(_) => {
          listener = None;
          tokio::time::sleep(self.reconnect_delay).await;
        }
      }
    }
  }

  async fn connect(&self) -> Result<PgListener, SqlError> {
    let mut listener = PgListener::connect_with(&self.pool)
      .await
      .map_err(sqlx_error)?;
    let channels: Vec<&str> = self.channels.iter().map(String::as_str).collect();
    listener.listen_all(channels).await.map_err(sqlx_error)?;
    Ok(listener)
  }
}

/// Where the listening loop delivers.
enum Sink {
  Stream(mpsc::Sender<Notification>),
  Wake(WakeSignal),
}

impl Sink {
  fn is_closed(&self) -> bool {
    match self {
      Sink::Stream(tx) => tx.is_closed(),
      Sink::Wake(_) => false,
    }
  }

  async fn closed(&self) {
    match self {
      Sink::Stream(tx) => tx.closed().await,
      Sink::Wake(_) => std::future::pending().await,
    }
  }

  fn reconnected(&self) {
    if let Sink::Wake(signal) = self {
      signal.notify();
    }
  }

  /// Delivers `n`; `false` once the consumer is gone.
  async fn send(&self, n: Notification) -> bool {
    match self {
      Sink::Stream(tx) => tx.send(n).await.is_ok(),
      Sink::Wake(signal) => {
        signal.notify();
        true
      }
    }
  }
}

/// Keeps a [`PgNotifications::wake`] listener running; dropping it stops the listener and
/// closes its connection.
#[derive(Debug)]
pub struct WakeFeed(tokio::task::JoinHandle<()>);

impl Drop for WakeFeed {
  fn drop(&mut self) {
    self.0.abort();
  }
}
