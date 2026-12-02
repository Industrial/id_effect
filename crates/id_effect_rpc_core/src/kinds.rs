//! Runtime types of the stream kinds a handler yields.
//!
//! - [`Duplex`] is what a two-way stream handler yields: a function from the client's item
//!   stream to the server's (both pull-based, so a slow side slows the other).
//! - [`Subscription`] is what a subscription handler yields: a stream of items, each with the
//!   [`Cursor`] a client resumes after.
//!
//! The frames of a running call (`CallFrames`) and the in-process transport are the server's
//! (`id_effect_rpc_server::kinds`).
//!
//! ```rust
//! use id_effect::{Never, Stream};
//! use id_effect_rpc_core::kinds::{Duplex, Subscription, SubscriptionItem};
//! use id_effect_rpc_core::wire::Cursor;
//!
//! // Echo every item back, doubled.
//! let duplex: Duplex<i64, i64> = Duplex::new(|items| items.map(|n| n * 2));
//! let subscription: Subscription<String> = Subscription::new(Stream::from_vec(vec![
//!   SubscriptionItem::new("a".to_owned()).with_cursor(Cursor::events(1)),
//! ]));
//! # let _ = (duplex, subscription);
//! ```

use id_effect::{DynEnv, Never, Stream};

use crate::wire::Cursor;

type DuplexFn<In, Out, E> =
  Box<dyn FnOnce(Stream<In, E, DynEnv>) -> Stream<Out, E, DynEnv> + Send + 'static>;

/// A two-way stream: maps the client's items (`In`) to the server's (`Out`).
pub struct Duplex<In, Out, E = Never> {
  run: DuplexFn<In, Out, E>,
}

impl<In, Out, E> Duplex<In, Out, E>
where
  In: Send + 'static,
  Out: Send + 'static,
  E: Send + 'static,
{
  /// From the mapping `f`, which is called once per call with the client's item stream.
  pub fn new(
    f: impl FnOnce(Stream<In, E, DynEnv>) -> Stream<Out, E, DynEnv> + Send + 'static,
  ) -> Self {
    Self { run: Box::new(f) }
  }

  /// The server's stream for the client's `inbound` items.
  pub fn run(self, inbound: Stream<In, E, DynEnv>) -> Stream<Out, E, DynEnv> {
    (self.run)(inbound)
  }
}

impl<In, Out, E> std::fmt::Debug for Duplex<In, Out, E> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Duplex(..)")
  }
}

/// One item of a [`Subscription`].
#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionItem<O> {
  /// The position a client resumes after (`None`: not resumable from here).
  pub cursor: Option<Cursor>,
  /// The item.
  pub value: O,
}

impl<O> SubscriptionItem<O> {
  /// An item without a cursor.
  pub fn new(value: O) -> Self {
    Self {
      cursor: None,
      value,
    }
  }

  /// Set the cursor.
  #[must_use]
  pub fn with_cursor(mut self, cursor: Cursor) -> Self {
    self.cursor = Some(cursor);
    self
  }
}

/// A resumable stream of items.
pub struct Subscription<O, E = Never> {
  stream: Stream<SubscriptionItem<O>, E, DynEnv>,
}

impl<O, E> Subscription<O, E>
where
  O: Send + 'static,
  E: Send + 'static,
{
  /// From a stream of items with cursors.
  pub fn new(stream: Stream<SubscriptionItem<O>, E, DynEnv>) -> Self {
    Self { stream }
  }

  /// From a stream of plain items (no cursors: a client cannot resume it).
  pub fn from_stream(stream: Stream<O, E, DynEnv>) -> Self {
    Self::new(stream.map_serial(SubscriptionItem::new))
  }

  /// The items.
  pub fn into_stream(self) -> Stream<SubscriptionItem<O>, E, DynEnv> {
    self.stream
  }
}

impl<O, E> std::fmt::Debug for Subscription<O, E> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Subscription(..)")
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn kinds_debug_without_contents() {
    let duplex: Duplex<i64, i64> = Duplex::new(|s| s);
    assert_eq!(format!("{duplex:?}"), "Duplex(..)");
    let sub: Subscription<i64> = Subscription::from_stream(Stream::from_vec(vec![1]));
    assert_eq!(format!("{sub:?}"), "Subscription(..)");
    let item = SubscriptionItem::new(1).with_cursor(Cursor::events(2));
    assert_eq!(item.cursor, Some(Cursor::events(2)));
  }
}
