# Migrating to id_effect 0.13.1

> **`cargo update` moves you onto this release.** 0.13.1 breaks, under a patch number (owner
> decision, ADR 0017 Q2). Cargo treats it as compatible with `^0.13`, so a dependency written
> `"0.13"`, `"0.13.0"` or `"^0.13"` resolves to 0.13.1 on the next `cargo update`, or on any
> resolution without a `Cargo.lock` (a fresh clone of a library, CI without `--locked`), with no
> change to your manifest.
>
> **To stay on 0.13.0**, pin every id_effect crate you depend on exactly:
>
> ```toml
> [dependencies]
> id_effect = "=0.13.0"
> id_effect_tokio = "=0.13.0"
> id_effect_rpc = "=0.13.0"
> # … every id_effect_* crate, each "=0.13.0"
> ```
>
> ```bash
> # every id_effect crate requirement "0.13" / "0.13.0" / "^0.13" -> "=0.13.0"
> sed -E -i 's/^(id_effect[a-z_]* *= *(\{[^}]*version *= *)?)"\^?0\.13(\.0)?"/\1"=0.13.0"/' Cargo.toml
> cargo update -p id_effect --precise 0.13.0
> ```
>
> A committed `Cargo.lock` that records 0.13.0 keeps it only until the next `cargo update`. Pin
> one crate and not the others and Cargo fails to resolve, since the 0.13.1 crates require
> `0.13.1` of each other.

This guide is the "if you used X, now do Y" companion to the `0.13.1` section of
[CHANGELOG.md](../CHANGELOG.md). It assumes you are on 0.13.0. If you are on 0.12, apply
[MIGRATION-0.13.md](MIGRATION-0.13.md) first.

0.13.1 is the "Portable" release ([ADR 0017](adrs/0017-portable-by-default.md)): the kernel and
the portable crates compile on `wasm32-unknown-unknown`, and effects run in the browser on
`id_effect_wasm`. With default features on native, the kernel behaves as at 0.13.0 and the
`id_effect_rpc` and `id_effect_platform` facades keep every 0.13.0 path. What remains to act on
is below.

## At a glance

| If you… | Do | Section |
|---|---|---|
| use the Compute Fabric (`id_effect::compute::*`, `id_effect::parallelism`) or want parallel bulk ops | add `features = ["compute"]` to `id_effect`, or depend on `id_effect_compute` | [1](#1-compute-is-off-by-default) |
| depend on `id_effect` with `default-features = false` and run effects natively | install a runtime (`id_effect_tokio::install()`), or add `features = ["tokio"]` | [2](#2-id_effect-without-default-features-has-no-runtime) |
| depend on `id_effect_rpc` with `default-features = false` | add `features = ["server"]` (and `"client"` for 0.13.0's native client) | [3](#3-id_effect_rpc-without-default-features-needs-server) |
| depend on `id_effect_ai` with `default-features = false` | add `features = ["native"]` | [4](#4-id_effect_ai-without-default-features-needs-native) |
| depend on `id_effect_fp` with `default-features = false` | add `features = ["parallel"]` to keep parallel bulk ops | [5](#5-id_effect_fp-parallel) |
| build `id_effect_ai::CompletionChunk` values or destructure them | use `CompletionChunk::text` / `end` / `with_*`, and `..` in patterns | [6](#6-completionchunk-is-non_exhaustive) |
| import `id_effect_jobs::WakeSignal` | nothing; `id_effect::WakeSignal` is its new home | [7](#7-wakesignal-is-in-the-kernel) |
| import any other 0.13.0 path | nothing; no path moved without a re-export | [8](#8-moved-paths) |
| want to run effects in the browser | read the new crates and the quick start | [9](#9-new-crates), [10](#10-browser-quick-start) |

Every `sed` rule below edits in place: run it on a clean working tree and review the diff. The
manifest rules handle the one-line `name = { … }` form; a multi-line dependency table needs the
same change by hand. `id-effect` (the `id_effect_tool` CLI) has no source-migration command (its
`migrate` subcommand runs SQL migrations), so there are no `id-effect migrate` rules.

## 1. `compute` is off by default

The Compute Fabric (rayon, sysinfo) is no longer a default feature of `id_effect` (e3, ADR 0017
Q5). Without it, bulk operations (`Stream` chunk maps and filters, `Order::sort_with`, `par`)
run serially, and `id_effect::compute::{ComputeFabric, install_fabric, …}` and
`id_effect::parallelism` do not exist: code naming them fails to compile with "cannot find …
in `compute`". The kernel's fiber-admission `Fabric` is always built.

Before (0.13.0):

```toml
id_effect = "0.13"
```

After, keeping every `id_effect::compute::*` path:

```toml
id_effect = { version = "0.13.1", features = ["compute"] }
```

```bash
sed -E -i 's/^id_effect = "\^?0\.13(\.[01])?"$/id_effect = { version = "0.13.1", features = ["compute"] }/' Cargo.toml
```

Or depend on the new `id_effect_compute` crate, which turns the feature on and re-exports the
Fabric API (`ComputeFabric`, `AdmissionController`, `install_fabric`, `should_parallelize`,
`parallel_if_profitable`, `SysinfoTelemetry`, …):

```toml
id_effect_compute = "0.13.1"
```

```bash
# only the items id_effect_compute re-exports; `id_effect::parallelism` keeps its path (feature)
grep -rlZ 'id_effect::compute::' --include='*.rs' . | xargs -0 sed -i 's/id_effect::compute::/id_effect_compute::/g'
```

A crate that keeps `id_effect_fp`'s default features turns `compute` back on through feature
unification (section 5). Leave it off for a browser build: `id_effect_compute` is native-only.

## 2. `id_effect` without default features has no runtime

tokio is an optional dependency of `id_effect`, enabled by the new default feature `tokio` and
declared for non-wasm targets only (e2, ADR 0017 §1). With default features nothing changes:
`Runtime::global()` and `Effect::block_on` start the tokio runtime on first use, as at 0.13.0.

`default-features = false` used to drop only `compute`; now it also drops the default runtime,
`TokioExecutor` and `Runtime::new`. A blocking edge that needs a fiber and finds no runtime
returns `Exit::Failure(Cause::Die(NoRuntimeInstalled))`, a defect and not a panic, whose message
names the fix. (A fiber-free effect, `succeed`/`sync` and `map`/`flat_map` chains over them,
still settles without a runtime.)

Before (0.13.0), a binary:

```toml
id_effect = { version = "0.13", default-features = false }
```

```rust,ignore
fn main() {
  let exit = program().block_on();
}
```

After, either install a runtime at the edge (the binary chooses the executor):

```toml
id_effect = { version = "0.13.1", default-features = false }
id_effect_tokio = "0.13.1"
```

```rust,ignore
fn main() {
  id_effect_tokio::install().expect("the first runtime installed");
  let exit = program().block_on();
}
```

or keep the lazy tokio runtime with the feature:

```toml
id_effect = { version = "0.13.1", default-features = false, features = ["tokio"] }
```

```bash
sed -E -i 's/^(id_effect = \{[^}]*default-features = false)( \})$/\1, features = ["tokio"]\2/' Cargo.toml
```

`Runtime::install(rt)` installs any runtime; it fails with `AlreadyInstalled` once one is
installed, or once the lazy default has started. `Runtime::try_global()` returns the installed
runtime or `NoRuntimeInstalled`. Tests built with `default-features = false` install the same way
(`let _ = id_effect_tokio::install();` at the top of each test).

**Libraries** should depend on `id_effect` with `default-features = false`, so they do not force
tokio on a binary that picks another executor. The id_effect satellites do this from 0.13.1.

## 3. `id_effect_rpc` without default features needs `server`

`id_effect_rpc` is a facade over `id_effect_rpc_core` (contract), `id_effect_rpc_client` (client)
and `id_effect_rpc_server` (server), and re-exports them at every 0.13.0 path (e6). Its defaults
are `client` and the new `server`. `ws`, `sse`, `events`, `mesh`, `channels`, `http3`,
`webtransport` and `test-util` imply `server`, so a dependency that names one of them needs no
change.

With `default-features = false` and none of those features, the server paths (`RpcGroup`,
`RpcServer`, `registry`, `server`, `handler`, `transport`, `batch`, `resume`, …) and the server
half of `#[rpc::service]` (`register`, `group`, `server`, `mount`) are gone.

Before (0.13.0):

```toml
id_effect_rpc = { version = "0.13", default-features = false }
```

After:

```toml
id_effect_rpc = { version = "0.13.1", default-features = false, features = ["server"] }
```

The client (`RpcClient`, `HttpTransport`) is always there now, in its portable form. Add
`"client"` as well to get it as 0.13.0's default feature gave it: `RpcClientError::Refused` and
`TransportError::Refused` carrying `id_effect_axum`'s `Problem`, calls run on `id_effect_axum`'s
executor, and `id_effect_platform`'s reqwest `HttpClientService`:

```toml
id_effect_rpc = { version = "0.13.1", default-features = false, features = ["client", "server"] }
```

```bash
sed -E -i 's/^(id_effect_rpc = \{[^}]*default-features = false)( \})$/\1, features = ["server"]\2/' Cargo.toml
```

`#[rpc::service]` and `#[derive(RpcErrorUnion)]` now read your `Cargo.toml` to find the RPC
crates (`proc-macro-crate`, renamed dependencies included). With the facade as a dependency
the expansion is that of 0.13.0. A crate that depends on the split crates instead gets the
contract half always, the client half with `id_effect_rpc_client`, and the server half with
`id_effect_rpc_server`. A `#[guard(..)]` procedure needs the server crate (a guard is a
`RouteGuard`); in a contract-only crate, procedures are `#[public]` or move to the server crate.

## 4. `id_effect_ai` without default features needs `native`

The vendors call the `HttpClient` port of `id_effect_platform_core`, so `id_effect_ai` builds for
the browser (e7). The reqwest client (`AiConfig::http`, `AiConfig::with_http`,
`AiConfig::http_client` and every vendor's `from_config`) is behind the new `native` feature, on
by default; `mcp` turns it on. 0.13.0's default feature set was empty, so a dependency with
`default-features = false` loses those items.

Before (0.13.0):

```toml
id_effect_ai = { version = "0.13", default-features = false, features = ["openai"] }
```

After:

```toml
id_effect_ai = { version = "0.13.1", default-features = false, features = ["native", "openai"] }
```

```bash
sed -E -i '/^id_effect_ai = \{.*default-features = false/ { /"native"/! s/features = \[/features = ["native", /; /features = \[/! s/default-features = false/default-features = false, features = ["native"]/ }' Cargo.toml
```

In the browser, leave `native` off and give the vendors an `HttpClientService` built on
`id_effect_platform_web::FetchHttpClient`.

## 5. `id_effect_fp` `parallel`

`id_effect_fp`'s rayon moved behind a new `parallel` feature, on by default, which also enables
`id_effect/compute`. In 0.13.0 the bulk collection ops (`vec::map`, `hash_map::map_values`,
`OrderedMultiMap::entries`, …) were parallel whatever the features; with
`default-features = false` they now run serially, with no rayon and no Fabric. The results are
the same, so this is a performance change only.

Before (0.13.0):

```toml
id_effect_fp = { version = "0.13", default-features = false }
```

After, to stay parallel:

```toml
id_effect_fp = { version = "0.13.1", default-features = false, features = ["parallel"] }
```

```bash
sed -E -i 's/^(id_effect_fp = \{[^}]*default-features = false)( \})$/\1, features = ["parallel"]\2/' Cargo.toml
```

## 6. `CompletionChunk` is `#[non_exhaustive]`

`id_effect_ai::CompletionChunk` gained `tool_calls`, `usage` and `stop_reason` and is
`#[non_exhaustive]` (e13), so outside the crate a struct literal does not compile and a struct
pattern needs `..`. A plain text chunk serializes as before. This matters mostly to custom
`LanguageModel` implementations and test doubles.

| 0.13.0 | 0.13.1 |
|---|---|
| `CompletionChunk { delta: d, done: false }` | `CompletionChunk::text(d)` |
| `CompletionChunk { delta: d, done: true }` | `CompletionChunk::text(d).with_done(true)` |
| `CompletionChunk { delta: String::new(), done: true }` | `CompletionChunk::end()` |
| `let CompletionChunk { delta, done } = chunk;` | `let CompletionChunk { delta, done, .. } = chunk;` |

```bash
grep -rlZ 'CompletionChunk {' --include='*.rs' . | xargs -0 sed -E -i \
  -e 's/CompletionChunk \{ *delta: *String::new\(\), *done: *true *\}/CompletionChunk::end()/g' \
  -e 's/CompletionChunk \{ *delta: *([^,{}]+), *done: *false *\}/CompletionChunk::text(\1)/g' \
  -e 's/CompletionChunk \{ *delta: *([^,{}]+), *done: *true *\}/CompletionChunk::text(\1).with_done(true)/g' \
  -e 's/CompletionChunk \{ *delta, *done *\}/CompletionChunk { delta, done, .. }/g' \
  -e 's/CompletionChunk::text\(([^()]*)\.into\(\)\)/CompletionChunk::text(\1)/g'
```

The last rule drops a `.into()` the old field needed: `text` takes `impl Into<String>`, and
`CompletionChunk::text("hi".into())` cannot infer the target type.

New builders for the new fields: `with_tool_calls`, `with_usage`, `with_stop_reason`.
`StreamAccumulator` folds a stream of chunks into a `ChatResponse`, and `ScriptedModel::chunks`
scripts exact chunks in tests.

## 7. `WakeSignal` is in the kernel

`WakeSignal`, the generation-counted wake-up of `id_effect_jobs`, moved to the kernel as
`id_effect::WakeSignal` (e11), because `id_effect_sql::pg::PgNotifications::wake` and
`id_effect_rpc`'s `EventSubscription::with_wake_signal` use it too. `id_effect_jobs` re-exports
it at its 0.13.0 path, `id_effect_jobs::WakeSignal` (the same type), so nothing breaks. To use
the new home:

```bash
grep -rlZ 'id_effect_jobs::WakeSignal' --include='*.rs' . | xargs -0 sed -i 's/id_effect_jobs::WakeSignal/id_effect::WakeSignal/g'
```

A grouped import (`use id_effect_jobs::{JobQueue, WakeSignal};`) keeps working as it is.

## 8. Moved paths

**None moved without a re-export at its 0.13.0 place.** Checked against the facades:

| What moved | New home | 0.13.0 path |
|---|---|---|
| The RPC contract, client and server | `id_effect_rpc_core`, `id_effect_rpc_client`, `id_effect_rpc_server` | every `id_effect_rpc::…` path, through the facade (the server ones need feature `server`, section 3) |
| `HttpClient`, `HttpRequest`, `HttpResponse`, `HttpBody`, `HttpClientService`, `execute`, `execute_stream`, `SsrfPolicy`, `IpCidr`, `SsrfBlocked`, `forbidden_range`, `HttpError`, `uri::{parse_uri, from_parts}` | `id_effect_platform_core` | every `id_effect_platform::…` path, re-exported |
| `WakeSignal` | `id_effect::WakeSignal` | `id_effect_jobs::WakeSignal`, re-exported (section 7) |
| The RPC client's `Problem` without feature `native` | a portable copy in `id_effect_rpc_client::problem` | with the facade's `client` (default) still `id_effect_axum`'s `Problem` |
| The Compute Fabric | still `id_effect::compute` (feature `compute`), re-exported by `id_effect_compute` | unchanged with the feature (section 1) |

Items that still exist but now sit behind a feature: `id_effect::compute::*` and
`id_effect::parallelism` (`compute`), `TokioExecutor` and `Runtime::new` (`tokio`, default), the
server half of `id_effect_rpc` (`server`, default) and `id_effect_ai`'s reqwest client (`native`,
default).

One more variant moved behind a feature: `HttpError::Reqwest` exists only with
`id_effect_platform_core`'s `reqwest` feature, which `id_effect_platform` turns on, so matches
through `id_effect_platform` are unchanged. Code that uses `id_effect_platform_core` directly
and must also build without that feature matches `HttpError` with a wildcard arm.

## 9. New crates

| Crate | Platform | Use it when |
|---|---|---|
| `id_effect_wasm` | portable (wasm32) | you run effects in the browser: `install()` puts `WasmExecutor` in the global slot; `.await` `Runtime::run` (a browser thread cannot `block_on`) |
| `id_effect_platform_web` | portable (wasm32) | you call HTTP from the browser: `FetchHttpClient` (SSRF-guarded `fetch`) behind the `HttpClientService` port, `CryptoRandom`, the `provide_fetch_http_client` layers |
| `id_effect_platform_core` | portable | you write code against the HTTP, clock or random ports that must build on both targets; native users keep importing `id_effect_platform` |
| `id_effect_rpc_client` | portable | you call an RPC service from the browser (feature `transport-web`: `FetchTransport`, `WebWsClient`, `EventSourceTransport`), or want a client without the server's dependencies |
| `id_effect_rpc_core` | portable | a contract crate shared by browser and server: wire types, codecs, `#[rpc::service]` contract half |
| `id_effect_rpc_server` | native | a server that wants the server half without the facade |
| `id_effect_compute` | native | you want the Compute Fabric (the same as `id_effect`'s `compute` feature) |

`id_effect_tokio` gains `install()`. Every crate's platform is in
[PORTABILITY.md](PORTABILITY.md); a native crate compiled for `wasm32` fails with a
`compile_error!` naming its portable alternative.

## 10. Browser quick start

A crate built for `wasm32-unknown-unknown` (no npm: `cargo` and `wasm-bindgen-cli`; the
workspace pins `wasm-bindgen = "=0.2.129"`):

```toml
[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
# Default features are harmless on wasm32: the tokio dependency is native-only.
id_effect = "0.13.1"
id_effect_wasm = "0.13.1"
id_effect_platform_web = "0.13.1"
id_effect_rpc_client = { version = "0.13.1", features = ["transport-web"] }
wasm-bindgen = "=0.2.129"
wasm-bindgen-futures = "0.4"
```

```rust,ignore
use std::sync::Arc;

use id_effect::{Exit, HNil, Runtime};
use id_effect_platform_web::FetchHttpClient;
use id_effect_platform_web::http::{HttpClientService, SsrfPolicy};
use id_effect_rpc_client::client::RpcClient;
use id_effect_rpc_client::transport::web::FetchTransport;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn start() {
  // Once per page: the browser executor becomes the global runtime.
  let _ = id_effect_wasm::install();
  wasm_bindgen_futures::spawn_local(async {
    // fetch, guarded: only the API host is allowed.
    let http = HttpClientService(Arc::new(FetchHttpClient::with_policy(
      SsrfPolicy::new().allow_hosts(["api.example.com"]),
    )));
    let transport = FetchTransport::new(RpcClient::new("https://api.example.com"), http);
    // A client generated by #[rpc::service] in a contract crate shared with the server.
    let notes = my_contract::NotesService::client(transport);
    match Runtime::global().run(notes.list::<HNil>()).await {
      Exit::Success(list) => { /* render */ }
      Exit::Failure(cause) => { /* show the failure */ }
    }
  });
}
```

```bash
cargo build --lib --release --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir site/pkg \
  target/wasm32-unknown-unknown/release/my_app.wasm
```

- `Effect::block_on` in the browser settles only fiber-free effects; anything else returns a
  `BlockOnUnsupported` defect. `.await` `Runtime::run` instead.
- `id_effect::time::{Instant, SystemTime}` read `performance.now()` and `Date.now()` in the
  browser; `std::time::Instant::now()` panics there.
- `FetchTransport` covers queries, mutations, server streams (NDJSON) and client streams;
  `WebWsClient` carries every kind, with credit backpressure and session resume; an
  `EventSource` reads subscriptions. Cross-origin, the server's CORS policy has to allow
  `x-rpc`, `x-rpc-version` and `content-type`.
- Behind `id_effect_axum`'s `SecurityLayer::recommended`, a same-origin call carries the session
  cookie, so it needs the CSRF token in `x-csrf-token` (`HttpTransport::with_header`, with the
  token the page rendered from the `CsrfToken` extractor).
- Complete examples: `examples/wasm-counter` (plain web-sys, an `Effect` per click),
  `examples/recipes/dioxus-ssr` (Dioxus SSR, hydrated; the browser calls a `#[rpc::service]`
  over `fetch` on `id_effect_wasm`), and `tests/rpc-web-interop` (every RPC kind over the three
  browser transports).
- Browser tests need no JS toolchain: `cargo test --target wasm32-unknown-unknown` with
  `CHROMEDRIVER=chromedriver` or `GECKODRIVER=geckodriver` (devenv supplies both, Chromium,
  Firefox and wasm-bindgen-cli).

## Changes that need no action

- A blocking edge (`Effect::block_on`, `try_block_on`, `LocalEffect::block_on`) settles a
  fiber-free effect without touching a runtime, so such effects no longer start the default
  tokio runtime. Code that relied on `block_on(succeed(..))` to start it should call
  `Runtime::global()`.
- `id_effect::time::Instant` is an alias of `std::time::Instant` on native, so
  `Executor::now()` and custom executors are unchanged.
- The portable satellites (`id_effect_optics`, `_fp`, `_fsm`, `_resilience`, `_logger`,
  `_config`, `_process`, `_authz`, `_i18n`, `_events`) depend on `id_effect` with
  `default-features = false`. A binary that relied on a satellite to bring the tokio runtime and
  disables `id_effect`'s defaults itself follows section 2.
- The RPC JSON codec and the MCP decoder refuse object keys in serde_json's
  `$serde_json::private::` namespace (a `Decode` error, `DecodeError::Invalid`). No legitimate
  peer sends them.
- `id_effect_rpc::client::ws::WsClientConfig::postcard` and `WsClient::over_postcard` take any
  `impl CodecSchemas`, which `RpcGroup` implements, so passing the group still compiles.
