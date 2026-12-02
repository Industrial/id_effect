//! Protocol constants shared by the server and the clients. The message types are in
//! [`crate::wire`] (the labs `{kind, tag, success | failure}` format is gone since 0.12).

/// Default path of the RPC routes (`POST /rpc`, `POST /rpc/{tag}`, `GET /rpc/{tag}`).
pub const RPC_DISPATCH_PATH: &str = "/rpc";

/// Header every first-party client sends on calls (`x-rpc: 1`, ADR 0014 C5); a `POST` without it
/// is refused.
pub const RPC_HEADER: &str = "x-rpc";

/// Header naming the service version on `GET/POST /rpc/{tag}` (the envelope uses `v`).
pub const VERSION_HEADER: &str = "x-rpc-version";
