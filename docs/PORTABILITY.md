# Portability — which crates run in the browser

Status: **audit at v0.13.0** (leaf e0 of 0.13.1 "Portable"). It is the input to ADR 0017
(`docs/adrs/0017-portable-by-default.md`, leaf e1), which decides the splits proposed here. Leaf e9
replaces this hand-written classification with one generated from each crate's
`[package.metadata.id_effect] platform`.

Reproduce the audit with `devenv shell -- bash scripts/portability-audit.sh`. For every workspace member
it runs `cargo check -p <c> --target wasm32-unknown-unknown --no-default-features` and
`cargo tree -p <c> -e normal --target wasm32-unknown-unknown --no-default-features`, then writes
`.tmp/portability-audit/{results.tsv,table.md,logs/}`. The measured table is at the end of this file.

## Classes

| Class | Meaning | Marking after e9 |
|-------|---------|------------------|
| **portable** | Must compile on `wasm32-unknown-unknown` and on native, with default features off. | `platform = "portable"` |
| **portable-core + native feature** | A portable core, with the native parts behind a `native` feature or in a sibling crate. | `platform = "portable"` (the native parts are feature-gated) |
| **native-only** | Server, OS or socket bound. | `platform = "native"`, plus a `compile_error!` on `target_family = "wasm"` that names the portable alternative |
| **build-time** | Proc macros and tools that run on the host. | `platform = "build"` |

## Findings at v0.13.0

Measured with 1.99.0-nightly (af3d95584) at `release/0.13.1` HEAD, whose crate sources equal v0.13.0.
Only 4 of 42 workspace members pass: `id_effect_macro`, the two proc-macro crates (which build for the
host anyway), and the empty `security_compile_fail` harness.

1. **Core blocks everything.** `id_effect` has a required `tokio` dependency with `rt-multi-thread`
   (`crates/id_effect/Cargo.toml`), and tokio refuses wasm with "Only features sync,macros,io-util,rt,time
   are supported on wasm". Every satellite fails on this before reaching its own code. The tokio code
   itself is small: `runtime/tokio.rs` (12 references), `runtime/runtime.rs` (5) and `runtime/mod.rs`
   (1).
2. **Satellites take core's default features.** 33 of the 34 satellites declare `id_effect` without
   `default-features = false`; only `id_effect_i18n` sets it. So `--no-default-features` on a satellite
   still pulls `compute`, and with it rayon and sysinfo. Even after e2 and e3, every portable satellite
   needs `default-features = false` on its `id_effect` dependency.
3. **Clock and time hazards in core**, beyond the `executor.rs` and `window.rs` the plan names:
   - `std::time::Instant` (which panics at `now()` on wasm32-unknown-unknown) is used in 21 non-compute
     files: `kernel/{bind,macro_support,runloop}.rs`, `runtime/{executor,fiber_registry,tokio}.rs`,
     `streaming/{pump,time,window}.rs`, `scheduling/{cron,schedule}.rs`,
     `resource/{cache,gate,pool}.rs`, `coordination/supervisor.rs`,
     `observability/{mod,metric,registry,runtime_metrics,tracing}.rs` and `testing/test_executor.rs`.
   - `random.rs:148` seeds from `SystemTime::now()`, which also panics on wasm32-unknown-unknown.
   - `kernel/bind.rs:439,485` spawns OS threads (`std::thread::spawn`).
   - `schema/order.rs:173` and `streaming/stream.rs:1105,1115` call rayon directly, outside `compute/`.
4. **Randomness.** Two getrandom generations are in the tree: 0.2 (needs feature `js`) and 0.3 (needs
   `--cfg getrandom_backend="wasm_js"`). `uuid` (in `id_effect_events`) needs its `js` feature. ADR 0017
   §4 has to cover all three.
5. **mio and socket2** come in through tokio's `net` feature (via reqwest, sqlx, redis, lettre,
   testcontainers, hyper). They mark a crate as native-only, unless that dependency moves behind a
   feature.

## Classification and split proposals

"Blockers" names the crate's *own* wasm hazards, the ones still there once core is fixed (from
`cargo tree` and a source scan for `tokio::`, `Instant` and native-only dependencies).

### portable

| Crate | Blockers of its own | Proposal |
|-------|---------------------|----------|
| `id_effect` | tokio (`runtime/tokio.rs`, `runtime/runtime.rs`); rayon and sysinfo (`compute/`, plus `schema/order.rs` and `streaming/stream.rs`); `Instant` in 21 files; `SystemTime` in `random.rs`; `std::thread` in `kernel/bind.rs` | **e2 (ADR 0017 §1):** make tokio an optional, native-only dependency under a default feature `tokio` (`TokioExecutor` and the lazy global runtime behind `cfg(all(feature = "tokio", not(target_family = "wasm")))`; `id_effect_tokio` re-exports it and adds `install()`); add `id_effect::time::Instant` over `web_time::Instant` and use it for every `Instant`; seed `random.rs` from getrandom; put `kernel/bind.rs` thread spawning behind `cfg(not(target_family = "wasm"))`. **e3:** move `compute/` to `id_effect_compute`; `par.rs` and `parallelism.rs` fall back to serial behind a `Parallelism` port; the rayon paths in `schema/order.rs` and `streaming/stream.rs` go through that port. Remove `compute` from the default features. |
| `id_effect_macro` | none (passes today) | Mark `platform = "portable"`. |
| `id_effect_optics` | none of its own | Set `default-features = false` on `id_effect`. |
| `id_effect_fp` | none of its own (rayon reaches it only through core's default features) | Set `default-features = false` on `id_effect`; put any rayon use behind a `parallel` feature (e3). |
| `id_effect_fsm` | none of its own | Set `default-features = false` on `id_effect`. |
| `id_effect_resilience` | `Instant` in `clock.rs`, `circuit_breaker.rs` and `rate_limiter.rs`; `tokio` in `hedged.rs` | Use `id_effect::time::Instant`; rewrite `hedged.rs` on core `race` and `sleep` instead of tokio. |
| `id_effect_logger` | `Instant` in `sample.rs` | Use `id_effect::time::Instant`. Providers that write files or stdout go behind `native`. |

### portable-core + native feature

| Crate | Portable core | Behind `native` (or a sibling crate) |
|-------|---------------|---------------------------------------|
| `id_effect_config` | `config_desc`, `error`, `profile`, `provider`, `providers` (env and in-memory), `secret` | `vault` (HTTP client), `watch` (file watcher), and file providers |
| `id_effect_process` | `addr`, `cell`, `exit`, `mailbox`, `msg`, `pid`, `process`, `supervisor`, `timer` | `node` and `dynamic` where they use OS time or threads; replace `Instant` in both |
| `id_effect_authz` | `attr`, `audit`, `policy`, `principal`, `rbac`, `registry`, `resource`, `tenant`, `testing` | `guard.rs`'s `tokio::sync::Mutex` becomes a core or futures primitive, so `guard` stays portable |
| `id_effect_i18n` | `args`, `catalog`, `current`, `locale`, `negotiate`, `schema_messages` | `axum` (already a separate module), `maud` |
| `id_effect_events` | `envelope`, `error`, `cqrs`, `projection`, `snapshot`, `subscription`, the `event_store` trait | `sql_journal` (sqlx), and `edge` and `projection_runner` (tokio). `uuid` needs `js` on wasm32 |
| `id_effect_ai` | `chat`, `structured`, `tools`, `stream`, `agent`, `error`, `retry`, `testing`, `embeddings` types | `vendors/*`, `http_util` (reqwest; becomes the `HttpClient` port in e7), `mcp` (stdio, http, tokio), `cursor`, `tracing_util` |
| `id_effect_rpc` | becomes a facade (e6) | — |
| → `id_effect_rpc_core` (new, portable) | `envelope`, `wire`, `codec`, `contract`, `kinds`, `error`, `error_union`, `resume`, `versioning`, `correlation`, `serialization`, `protocol`, `span`, `cancel`, `batch` | — |
| → `id_effect_rpc_client` (new, portable) | `client` (minus `client/mesh.rs`), the `Transport` trait, the client half of `subscription` | `transport-native`: `client/ws.rs` (tokio-tungstenite), reqwest; `transport-web` (e8): web-sys |
| → `id_effect_rpc_server` (new, native) | — | `server`, `handler`, `service`, `registry`, `channels`, `idempotency`, `openapi`, `asyncapi`, `transport/{ws,sse,mesh,webtransport}`, axum and h3 |
| `id_effect_platform` | becomes the native half (e7) | — |
| → `id_effect_platform_core` (new, portable) | the `HttpClient`, `Clock` and `Random` port traits; request/response types; `uri`; `SsrfPolicy` (the policy type from `http/ssrf.rs`, without its resolver) | — |
| → `id_effect_platform_web` (new, wasm32) | a `fetch` `HttpClient`, a `performance.now` `Clock`, a `crypto.getRandomValues` `Random`, and later a web-sys WebSocket (e12) | — |

In the rpc production modules, tokio is mostly test code (`#[tokio::test]` ×11). The runtime calls
outside tests are `tokio::spawn` ×3, `time::sleep` ×2, `task::yield_now` ×2, `runtime::Handle` ×2 and
`task::AbortHandle` ×1, in the modules meant for rpc_core. They move onto core `fork`, `sleep` and
`yield` before the split.

### native-only

| Crate | Native because | Portable alternative named in its `compile_error!` |
|-------|----------------|------------------------------------------------------|
| `id_effect_tokio` | tokio `rt-multi-thread` (the native executor) | `id_effect_wasm` |
| `id_effect_compute` (new, e3) | rayon, sysinfo | core's serial `Parallelism` |
| `id_effect_platform` (native half) | reqwest, h3/quinn, fs, process, acme | `id_effect_platform_core` + `id_effect_platform_web` |
| `id_effect_rpc_server` (new, e6) | axum, h3, webtransport | `id_effect_rpc_client` |
| `id_effect_axum` | axum, hyper, tower-http | `id_effect_rpc_client` (browser side) |
| `id_effect_sql` | sqlx, PostgreSQL/MySQL/SQLite drivers | — (server-side; the browser goes through rpc) |
| `id_effect_redis` | redis, mio | — |
| `id_effect_jobs` | sqlx, the pg worker | — |
| `id_effect_workflow` | sqlx, the pg engine | — |
| `id_effect_messaging` | sqlx (outbox), mio | — (its `memory` broker could become portable later; not in 0.13.1) |
| `id_effect_mail` | lettre, socket2, tokio-rustls | — |
| `id_effect_storage` | local fs, s3 via reqwest | — (the `store` trait and `memory` could become portable later) |
| `id_effect_auth` | `jwks` (HTTP), `session/layer` and `middleware` (axum), `throttle` | — (`jwt`, `totp` and `password` could become a portable core later) |
| `id_effect_node` | sockets, the mesh transport | — |
| `id_effect_opentelemetry` | the OTLP exporter, axum | — |
| `id_effect_test` | testcontainers, bollard, socket2 | — |
| `id_effect_admin` | axum, tower-http | — |
| `id_effect_console` | axum | — |
| `id_effect_cli` | terminal, process, tokio | — |
| `id_effect_kit` | the batteries bundle; re-exports native crates | — (a later `kit-web` could bundle the portable set) |

### build-time

| Crate | Notes |
|-------|-------|
| `id_effect_proc_macro` | proc macro, built for the host; the expanded code has to stay portable (e9 checks it through the portable crates). |
| `id_effect_rpc_macros` | proc macro; per e6, the contract half it generates depends only on `id_effect_rpc_core`. |
| `id_effect_tool` | the `id-effect` CLI (generate, migrate, doctor). |

### workspace members that are not shipped

`book_snippets`, `cli_minimal`, `http_showcase`, the reference apps `ledger`, `pipeline` and `relay`,
and the `security_compile_fail` harness are examples or tests. They are native (except the harness, a
trybuild driver) and stay out of the portability CI matrix. `examples/wasm-counter` (e4) is the first
example to target wasm32.

## New crates

| Crate | Class | Leaf |
|-------|-------|------|
| `id_effect_compute` | native-only | e3 |
| `id_effect_wasm` | portable (wasm32 executor: `spawn_local`, gloo-timers, `performance.now`) | e4 |
| `id_effect_rpc_core` | portable | e6 |
| `id_effect_rpc_client` | portable (`transport-native`, `transport-web` features) | e6, e8 |
| `id_effect_rpc_server` | native-only | e6 |
| `id_effect_platform_core` | portable | e7 |
| `id_effect_platform_web` | portable, wasm32 | e7 |

`id_effect_tokio` already exists at v0.13.0 (one 387-line `lib.rs`), so e2 extends it.

## Measured table (v0.13.0 sources)

<!-- generated: scripts/portability-audit.sh → .tmp/portability-audit/table.md -->
Generated by `scripts/portability-audit.sh` on d841ab10
with rustc 1.99.0-nightly (af3d95584 2026-07-09). 4 of 42 crates pass `cargo check`.

| Crate | Kind | Check | Blocked by | Native deps in wasm32 tree | First error |
|-------|------|-------|-----------|-----------------------------|-------------|
| `book_snippets` | lib | fail | mio,socket2,wait-timeout | aws-lc-rs,aws-lc-sys,axum,bollard,h3,h3-quinn,home,hyper,hyper-util,lettre,libc,libsqlite3-sys,mio,quinn,quinn-proto,quinn-udp,rayon,rayon-core,redis,reqwest,ring,rustls-platform-verifier,socket2,sqlx,sqlx-core,sysinfo,tempfile,testcontainers,tokio,tokio-rustls,tokio-tungstenite,tower-http | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `cli_minimal` | lib | fail | mio | mio,rayon,rayon-core,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `http_showcase` | lib | fail | getrandom,mio,socket2 | aws-lc-rs,aws-lc-sys,axum,home,hyper,hyper-util,libc,mio,rayon,rayon-core,reqwest,socket2,sqlx,sqlx-core,sysinfo,tokio,tower-http | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_admin` | lib | fail | getrandom,mio | axum,hyper,hyper-util,mio,rayon,rayon-core,reqwest,sysinfo,tokio,tower-http | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_ai` | lib | fail | mio | mio,rayon,rayon-core,reqwest,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_auth` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_authz` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_axum` | lib | fail | getrandom,mio | axum,hyper,hyper-util,mio,rayon,rayon-core,reqwest,sysinfo,tokio,tower-http | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_cli` | lib | fail | mio | mio,rayon,rayon-core,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_config` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_console` | lib | fail | getrandom,mio | axum,hyper,hyper-util,mio,rayon,rayon-core,reqwest,sysinfo,tokio,tower-http | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_events` | lib | fail | tokio,uuid | rayon,rayon-core,sysinfo,tokio | `uuid-1.28.0/src/rng.rs:104:5: error: to use `uuid` on `wasm32-unknown-unknown`, specify a source of randomness using one of the `js`, `rn` |
| `id_effect_fp` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_fsm` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_i18n` | lib | fail | tokio | tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_jobs` | lib | fail | mio | mio,rayon,rayon-core,sqlx,sqlx-core,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_kit` | lib | fail | mio | mio,rayon,rayon-core,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect` | lib | fail | tokio | tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_logger` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_macro` | lib | pass | — | — |  |
| `id_effect_mail` | lib | fail | mio,socket2 | aws-lc-rs,aws-lc-sys,lettre,mio,rayon,rayon-core,reqwest,socket2,sysinfo,tokio,tokio-rustls | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_messaging` | lib | fail | mio | mio,rayon,rayon-core,sqlx,sqlx-core,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_node` | lib | fail | getrandom,mio | mio,rayon,rayon-core,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_opentelemetry` | lib | fail | getrandom,mio | axum,hyper,hyper-util,mio,rayon,rayon-core,sysinfo,tokio | `getrandom-0.3.4/src/backends.rs:194:17: error: The wasm32-unknown-unknown targets are not supported by default; you may need to enable th` |
| `id_effect_optics` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_platform` | lib | fail | mio | mio,rayon,rayon-core,reqwest,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_process` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_proc_macro` | proc-macro | pass | (host) | — |  |
| `id_effect_redis` | lib | fail | mio | mio,rayon,rayon-core,redis,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_resilience` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_rpc` | lib | fail | getrandom,mio | axum,hyper,hyper-util,mio,rayon,rayon-core,reqwest,sysinfo,tokio,tower-http | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_rpc_macros` | proc-macro | pass | (host) | — |  |
| `id_effect_sql` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_storage` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_test` | lib | fail | mio,socket2 | axum,bollard,home,hyper,hyper-util,libc,mio,rayon,rayon-core,socket2,sysinfo,testcontainers,tokio,tokio-rustls | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `id_effect_tokio` | lib | fail | tokio | rayon,rayon-core,sysinfo,tokio | `tokio-1.53.3/src/lib.rs:479:1: error: Only features sync,macros,io-util,rt,time are supported on wasm.` |
| `id_effect_tool` | lib | fail | getrandom,home,mio,uuid | aws-lc-rs,aws-lc-sys,axum,home,hyper,hyper-util,mio,rayon,rayon-core,reqwest,sqlx,sqlx-core,sysinfo,tokio,tower-http | `getrandom-0.2.17/src/lib.rs:346:9: error: the wasm*-unknown-unknown targets are not supported by default, you may need to enable the "js"` |
| `id_effect_workflow` | lib | fail | mio | mio,rayon,rayon-core,sqlx,sqlx-core,sysinfo,tokio | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `ledger` | lib | fail | getrandom,home,mio,socket2,uuid | aws-lc-rs,aws-lc-sys,axum,home,hyper,hyper-util,lettre,libc,mio,rayon,rayon-core,redis,reqwest,socket2,sqlx,sqlx-core,sysinfo,tokio,tokio-rustls,tower-http | `socket2-0.6.5/src/lib.rs:184:1: error[E0583]: file not found for module `sys`` |
| `pipeline` | lib | fail | getrandom,home,mio,uuid | aws-lc-rs,aws-lc-sys,axum,home,hyper,hyper-util,mio,rayon,rayon-core,reqwest,rustls-platform-verifier,sqlx,sqlx-core,sysinfo,tokio,tokio-rustls,tokio-tungstenite,tower-http | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `relay` | lib | fail | getrandom,mio | aws-lc-rs,aws-lc-sys,axum,h3,h3-quinn,home,hyper,hyper-util,libc,mio,quinn,quinn-proto,quinn-udp,rayon,rayon-core,reqwest,ring,rustls-platform-verifier,socket2,sqlx,sqlx-core,sysinfo,tokio,tokio-rustls,tokio-tungstenite,tower-http | `mio-1.2.4/src/lib.rs:44:1: error: This wasm target is unsupported by mio. If using Tokio, disable the net feature.` |
| `security_compile_fail` | lib | pass | — | — |  |
