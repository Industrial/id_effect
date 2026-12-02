# id_effect_rpc_core

The portable contract half of [id_effect](https://docs.rs/id_effect)'s typed RPC (ADR 0014,
ADR 0017 §6): wire types, procedure kinds, schemas, codecs, typed error unions, cursors and the
serde contract. Everything a client and a server share, and nothing that needs a socket: it
compiles for `wasm32-unknown-unknown`.

Most programs use the `id_effect_rpc` facade, which re-exports this crate, the client
(`id_effect_rpc_client`) and the server (`id_effect_rpc_server`) at their 0.13.0 paths. Depend on
this crate directly for a shared contract crate or a browser build.

```rust
use id_effect::{DynEnv, Effect};
use id_effect_rpc_core as rpc;

#[derive(Debug, rpc::RpcErrorUnion)]
enum GreetError {
  #[rpc(status = 404)]
  Unknown { name: String },
}

/// Says hello.
#[rpc::service(version = 1)]
trait Greeter {
  /// Greets someone.
  #[query]
  #[public]
  fn greet(&self, name: String) -> Effect<String, GreetError, DynEnv>;
}

// With only this crate as a dependency, `#[rpc::service]` emits the contract half: the trait,
// `GreeterService` and its contract. The client and server halves follow their crates.
let contract = GreeterService::contract();
assert_eq!(contract.procedures[0].name, "greet");
```

## Features

| Feature | What |
|---|---|
| `postcard` | the binary codec (`codec::postcard`) |
| `axum` | `RpcError` answers as an axum response (native only; the server turns it on) |
