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
