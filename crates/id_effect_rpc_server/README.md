# id_effect_rpc_server

The native RPC server of [id_effect](https://docs.rs/id_effect) (ADR 0014, ADR 0017 §6): the
procedure registry (every procedure has an access decision), the handler shapes of the six kinds,
`RpcServer` (the `/rpc` routes on axum), the WebSocket, server-sent-events, WebTransport and mesh
transports, channels and presence, subscriptions over the event log, OpenAPI and AsyncAPI.

It re-exports the client (`id_effect_rpc_client`) and the contract (`id_effect_rpc_core`) at
their 0.13.0 paths; the `id_effect_rpc` facade re-exports it with its default `server` feature.

```rust
use id_effect::{DynEnv, Never, succeed};
use id_effect_rpc_server::service::types;
use id_effect_rpc_server::{Procedure, RpcGroup, RpcServer};

let mut group = RpcGroup::new();
group.query(
  Procedure::query("Greeter.greet").public(),
  types::string(),
  types::string(),
  |name: String, _env: &mut DynEnv| succeed::<_, Never, _>(format!("Hello, {name}!")),
);
assert_eq!(group.service_contract("Greeter", 1).procedures[0].name, "greet");
let app: axum::Router = RpcServer::new(group).mount_default().with_state(DynEnv::new());
# let _ = app;
```

## Features

`postcard`, `ws`, `sse`, `events`, `mesh`, `channels`, `http3`, `webtransport` and `test-util`,
as the 0.12 features of `id_effect_rpc` (which maps its features of the same names onto these).
