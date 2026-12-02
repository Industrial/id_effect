# id_effect_rpc_client

The portable RPC client of [id_effect](https://docs.rs/id_effect) (ADR 0014, ADR 0017 §6):
`RpcClient`, the `RpcTransport` trait generated clients call through, `HttpTransport` over the
`HttpClientService` port (reqwest on native, `fetch` in the browser), server-sent events
(feature `sse`) and, on native, the WebSocket client (feature `transport-native`). With default
features off it compiles for `wasm32-unknown-unknown`.

The contract (`id_effect_rpc_core`) is re-exported at the same paths; the `id_effect_rpc` facade
re-exports this crate.

```rust
use id_effect_rpc_client::client::{RpcClient, RpcClientConfig, TransportKind};

let config = RpcClientConfig::new("https://api.example.com").with_transport(TransportKind::Sse);
assert_eq!(config.tag_url("Chat.room"), "https://api.example.com/rpc/Chat.room");
assert_eq!(config.ws_url(), "wss://api.example.com/rpc/ws");
assert_eq!(RpcClient::with_config(config).transport(), TransportKind::Sse);
```

With this crate as a dependency, `#[rpc::service]` also emits `<Trait>Client<T>` for any
`RpcTransport` (see `tests/generated_client.rs`).

## Features

| Feature | What |
|---|---|
| `postcard` | the binary codec for the HTTP and WebSocket clients |
| `sse` | subscriptions and server streams over server-sent events (`client::sse`) |
| `native` | `id_effect_axum`'s `Problem` and request executor, as at 0.13.0 (native only) |
| `transport-native` | `native` plus the WebSocket client `client::ws` (tokio-tungstenite, rustls) |
