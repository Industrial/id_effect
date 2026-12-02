//! The browser interop test of `id_effect_rpc_client`'s `transport-web` (0.13.1 leaf e8): the
//! procedures both sides agree on, and (native only) the server that serves them.
//!
//! `run.sh` builds and starts `rpc-web-interop-server` on an ephemeral loopback port, then runs
//! `tests/browser.rs` in headless Chromium and Firefox with the server's URL compiled in
//! (`ID_EFFECT_RPC_INTEROP_URL`). Without the URL the browser tests print why and pass, so a
//! plain `cargo test --target wasm32-unknown-unknown` of the workspace stays green.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// `Interop.greet` (query): `"Ada"` → `"Hello, Ada!"`.
pub const GREET: &str = "Interop.greet";
/// `Interop.bump` (mutation): adds the input to a server-wide counter, answers the total.
pub const BUMP: &str = "Interop.bump";
/// `Interop.count` (server stream): `n` → `1..=n`, one item every [`ITEM_INTERVAL_MS`].
pub const COUNT: &str = "Interop.count";
/// `Interop.feed` (subscription): `n` → the events `after+1..=n`, each with the cursor
/// `Cursor::events(k)` and the value `k`, one every [`ITEM_INTERVAL_MS`]; then it ends.
pub const FEED: &str = "Interop.feed";
/// `Interop.sum` (client stream): the sum of the items.
pub const SUM: &str = "Interop.sum";
/// `Interop.double` (two-way stream): every item doubled.
pub const DOUBLE: &str = "Interop.double";

/// The pause before each item of the streams, so a test can drop the connection mid-stream.
pub const ITEM_INTERVAL_MS: u64 = 10;

/// The environment variable `run.sh` sets to the server's base URL (`http://127.0.0.1:<port>`),
/// read by the browser tests at compile time.
pub const URL_ENV: &str = "ID_EFFECT_RPC_INTEROP_URL";

#[cfg(not(target_arch = "wasm32"))]
pub mod server;

#[cfg(not(target_arch = "wasm32"))]
pub mod test_only;

/// The paths and tags of the server's test-only routes (`test_only`, native): scripted
/// misbehaviour for the browser tests, apart from the RPC routes.
pub mod test_paths {
  /// Every test-only route is under this path.
  pub const PREFIX: &str = "/test-only";
  /// How long `GET {PREFIX}/slow` waits before it answers.
  pub const SLOW_MS: u64 = 3_000;

  /// Tags of `GET {PREFIX}/rpc/{tag}` (server-sent events).
  pub mod sse {
    /// One `item` (no cursor), then the response ends without an `exit`.
    pub const DROP_STREAM: &str = "Drop.stream";
    /// A subscription whose first connection breaks off after [`FEED_BREAK`] items (with
    /// cursors); the reconnect gets the rest up to [`FEED_LAST`], and an exit whose value says
    /// whether the reconnect resumed after the right cursor.
    pub const DROP_FEED: &str = "Drop.feed";
    /// One `item`, then a typed failure (`{"_tag": "Boom"}`).
    pub const FAIL_STREAM: &str = "Fail.stream";
    /// Where the first connection of [`DROP_FEED`] breaks off.
    pub const FEED_BREAK: u64 = 2;
    /// The last item of [`DROP_FEED`].
    pub const FEED_LAST: u64 = 5;
  }

  /// Tags of `POST {PREFIX}/rpc/{tag}` (NDJSON server streams).
  pub mod ndjson {
    /// One item, then the body ends without an exit.
    pub const CUT: &str = "Cut.stream";
    /// A blank line, a `credit` frame, one item, then a line that is not a frame.
    pub const JUNK: &str = "Junk.stream";
    /// More bytes than the reader buffers for one line, with no newline.
    pub const HUGE: &str = "Huge.stream";
    /// Not streamed: a 400 whose body is the call's result, a failure tagged `Unstreamed`.
    pub const ANSWERED: &str = "Answered.stream";
    /// A 500 whose body breaks off after its first bytes.
    pub const BROKEN_REFUSAL: &str = "Broken.stream";
  }

  /// Paths of the scripted RPC WebSockets.
  pub mod ws {
    /// Closes right after the upgrade, before any `hello`.
    pub const NO_HELLO: &str = "/test-only/ws/no-hello";
    /// Greets, but the upgrade selected no subprotocol.
    pub const NO_SUBPROTOCOL: &str = "/test-only/ws/no-subprotocol";
    /// Answers the first call with one item (`1`), then closes the socket.
    pub const CLOSE_AFTER_ITEM: &str = "/test-only/ws/close-after-item";
    /// Answers a call with a binary message.
    pub const BINARY: &str = "/test-only/ws/binary";
    /// A ping and frames a client must ignore around the `hello`; a call's exit is `true` when
    /// the client answered the ping.
    pub const CHATTER: &str = "/test-only/ws/chatter";
  }
}
