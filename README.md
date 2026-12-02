# id_effect

**id_effect** is a typed effect runtime for Rust: `Effect<A, E, R>`, capability-based dependency injection, structured concurrency, resilience, pull-based streams and a first-class testing kit — plus OTP-grade supervision and distribution for **long-running supervised services, daemons and CLIs**. The design is inspired by [Effect](https://effect.website) (Effect-TS) and Erlang/OTP: programs describe work as lazy values, wire dependencies through the type system, run under an explicit runtime, and recover under supervision.

It is growing into a batteries-included platform ([ADR 0012](docs/adrs/0012-platform-vision.md)): the compiler checks your dependencies, errors and resources, the runtime supervises them, and one command gets you a production-shaped service. Today it ships the runtime, supervision, and integrations for Axum and SQL; further effect-native batteries (migrations, auth, jobs, mail, storage, an in-app console) and the `id_effect_kit` facade and `id-effect` CLI are planned for the releases leading to 1.0.

<!-- Badge row 1: CI & quality -->
[![CI](https://github.com/Industrial/id_effect/actions/workflows/ci.yml/badge.svg)](https://github.com/Industrial/id_effect/actions/workflows/ci.yml)
[![Docs & Pages](https://github.com/Industrial/id_effect/actions/workflows/docs.yml/badge.svg)](https://github.com/Industrial/id_effect/actions/workflows/docs.yml)
[![Security Audit](https://github.com/Industrial/id_effect/actions/workflows/audit.yml/badge.svg)](https://github.com/Industrial/id_effect/actions/workflows/audit.yml)
[![CodeQL](https://github.com/Industrial/id_effect/actions/workflows/codeql.yml/badge.svg)](https://github.com/Industrial/id_effect/actions/workflows/codeql.yml)
[![codecov](https://codecov.io/gh/Industrial/id_effect/branch/main/graph/badge.svg)](https://codecov.io/gh/Industrial/id_effect)

<!-- Badge row 2: crates.io -->
[![crates.io](https://img.shields.io/crates/v/id_effect.svg)](https://crates.io/crates/id_effect)
[![docs.rs](https://docs.rs/id_effect/badge.svg)](https://docs.rs/id_effect)
[![downloads](https://img.shields.io/crates/d/id_effect.svg)](https://crates.io/crates/id_effect)

<!-- Badge row 3: repository health -->
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/Industrial/id_effect/badge)](https://scorecard.dev/viewer/?uri=github.com/Industrial/id_effect)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![MSRV](https://img.shields.io/badge/MSRV-1.94-orange.svg)](https://www.rust-lang.org)
[![Edition](https://img.shields.io/badge/edition-2024-orange.svg)](https://doc.rust-lang.org/edition-guide/rust-2024/)
[![GitHub Stars](https://img.shields.io/github/stars/Industrial/id_effect?style=social)](https://github.com/Industrial/id_effect/stargazers)

### Start with the book

**[Typed Effects in Rust](https://industrial.github.io/id_effect/)** is the main way to learn **id_effect**: from `Effect<A, E, R>` and the `effect!` macro, through capabilities and providers, to concurrency, resources, scheduling, streams, schema, testing and supervision. The API docs answer “what does this type do?”; the book answers “how do I think in effects?”.

- **Read online:** [Typed Effects in Rust](https://industrial.github.io/id_effect/) (GitHub Pages)
- **Terminology:** [Glossary](https://industrial.github.io/id_effect/appendix-c-glossary.html)
- **Upgrading:** [Migration guide to 0.13.1](docs/MIGRATING-0.13.1.md) (from 0.13.0; breaking, and `cargo update` moves `^0.13` onto it), [to 0.13](docs/MIGRATION-0.13.md) (from 0.12), [to 0.7](docs/MIGRATION-0.7.md) (from 0.6), [to 0.6](docs/MIGRATION-0.6.md) (from 0.4 / 0.5), the other `docs/MIGRATION-*.md` guides, and the [CHANGELOG](CHANGELOG.md)
- **Stability:** [semver, deprecation and MSRV policy](docs/STABILITY.md)
- **Source:** [`crates/id_effect/book/`](crates/id_effect/book/) (build locally with `mdbook build crates/id_effect/book`)

---

## Overview

**id_effect** models programs as **descriptions** of work (`Effect` values) rather than immediate side effects. You compose them, attach requirements to the type signature, and run them when you choose:

- **`Effect<A, E, R>`** — success type `A`, error type `E`, requirements `R`.
- **Capabilities and providers** — typed dependency injection: declare what an effect needs (`caps!`, `need`), provide it once at the edge as a `Layer` (`#[derive(ProviderSpecDerive)]`, `provide_layer`).
- **`pipe!` and `effect!`** — composition and do-notation-style blocks without hiding what the types mean.
- **Structured concurrency and resilience** — fibers, scopes, cancellation, `Schedule`-driven retry, circuit breakers.
- **Pull-based streams** — bounded-memory, incremental operators that work on infinite sources.
- **Supervision and distribution** — `id_effect_process` (processes, links, monitors, supervision trees, gen_statem-style FSMs) and `id_effect_node` (Process Mesh across nodes).
- **Testing kit** — the deterministic `TestExecutor` (virtual clock: `run_until_stalled`, `advance`, `next_timer_deadline`), a seeded/fed `TestRandom`, and capability mocks provided as layers.

The core crate runs effects as fibers on a pluggable executor (a multi-thread `TokioExecutor` in production, the deterministic `TestExecutor` with a virtual clock in tests): `Runtime::run(eff).await` in async code, `Effect::block_on` / `Runtime::block_on` at a synchronous edge. The default `compute` feature adds the parallel Compute Fabric; `id_effect_tokio` is the Tokio runtime adapter.

---

## Crates in this workspace

<!-- crates:begin (generated by scripts/readme-crates.sh; do not edit) -->

**Core**

| Crate | Version | Platform | Description |
|-------|---------|----------|-------------|
| [`id_effect`](crates/id_effect) | [![crates.io](https://img.shields.io/crates/v/id_effect.svg)](https://crates.io/crates/id_effect) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Effect<A, E, R>: lazy Send effects over a typed capability list, run on a fiber runtime (Tokio executor), with layers, streams, schedules and coordination |
| [`id_effect_compute`](crates/id_effect_compute) | [![crates.io](https://img.shields.io/crates/v/id_effect_compute.svg)](https://crates.io/crates/id_effect_compute) | ![native](https://img.shields.io/badge/platform-native-blue) | Compute Fabric for id_effect (native): resource-aware admission, adaptive Rayon parallelism for bulk operations, sysinfo telemetry |
| [`id_effect_config`](crates/id_effect_config) | [![crates.io](https://img.shields.io/crates/v/id_effect_config.svg)](https://crates.io/crates/id_effect_config) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Configuration for id_effect: Config descriptors, ConfigProvider and Figment/serde loading |
| [`id_effect_logger`](crates/id_effect_logger) | [![crates.io](https://img.shields.io/crates/v/id_effect_logger.svg)](https://crates.io/crates/id_effect_logger) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | EffectLogger capability for id_effect: log levels, annotations and pluggable backends over tracing |
| [`id_effect_macro`](crates/id_effect_macro) | [![crates.io](https://img.shields.io/crates/v/id_effect_macro.svg)](https://crates.io/crates/id_effect_macro) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Declarative macros re-exported by id_effect: pipe!, err! |
| [`id_effect_platform_core`](crates/id_effect_platform_core) | [![crates.io](https://img.shields.io/crates/v/id_effect_platform_core.svg)](https://crates.io/crates/id_effect_platform_core) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Portable platform ports for id_effect: the HttpClient port and its request/response types, the SSRF policy, Clock and Random |
| [`id_effect_platform_web`](crates/id_effect_platform_web) | [![crates.io](https://img.shields.io/crates/v/id_effect_platform_web.svg)](https://crates.io/crates/id_effect_platform_web) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Browser implementations of the id_effect platform ports: an HttpClient over fetch, a Random over crypto.getRandomValues |
| [`id_effect_proc_macro`](crates/id_effect_proc_macro) | [![crates.io](https://img.shields.io/crates/v/id_effect_proc_macro.svg)](https://crates.io/crates/id_effect_proc_macro) | ![build](https://img.shields.io/badge/platform-host%20build-lightgrey) | Procedural `effect!` macro for the `effect` crate (proc-macro only; declarative macros live in `id_effect_macro`) |
| [`id_effect_resilience`](crates/id_effect_resilience) | [![crates.io](https://img.shields.io/crates/v/id_effect_resilience.svg)](https://crates.io/crates/id_effect_resilience) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Resilience patterns for id_effect: circuit breaker, Schedule-driven retry, rate limiter, bulkhead, hedged requests, fallback, policy pipelines |
| [`id_effect_tokio`](crates/id_effect_tokio) | [![crates.io](https://img.shields.io/crates/v/id_effect_tokio.svg)](https://crates.io/crates/id_effect_tokio) | ![native](https://img.shields.io/badge/platform-native-blue) | Tokio runtime adapter for id_effect: TokioRuntime over the 0.7-kernel TokioExecutor (fibers as tokio tasks) |
| [`id_effect_wasm`](crates/id_effect_wasm) | [![crates.io](https://img.shields.io/crates/v/id_effect_wasm.svg)](https://crates.io/crates/id_effect_wasm) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Browser executor for id_effect: fibers on the JS event loop (wasm-bindgen-futures), timers from setTimeout, performance.now() for the clock |

**Runtime and supervision**

| Crate | Version | Platform | Description |
|-------|---------|----------|-------------|
| [`id_effect_fsm`](crates/id_effect_fsm) | [![crates.io](https://img.shields.io/crates/v/id_effect_fsm.svg)](https://crates.io/crates/id_effect_fsm) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Typed finite-state machines with Effect-valued transitions, derive(Fsm), sagas, and a gen_statem-style process behaviour for id_effect |
| [`id_effect_node`](crates/id_effect_node) | [![crates.io](https://img.shields.io/crates/v/id_effect_node.svg)](https://crates.io/crates/id_effect_node) | ![native](https://img.shields.io/badge/platform-native-blue) | Distribution layer for the id_effect Process Mesh: node identity, cookie handshake, and pluggable transports (InMemory/TCP/QUIC) |
| [`id_effect_process`](crates/id_effect_process) | [![crates.io](https://img.shields.io/crates/v/id_effect_process.svg)](https://crates.io/crates/id_effect_process) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | BEAM/OTP-style processes, links, monitors, and supervision trees for id_effect |

**Integrations**

| Crate | Version | Platform | Description |
|-------|---------|----------|-------------|
| [`id_effect_axum`](crates/id_effect_axum) | [![crates.io](https://img.shields.io/crates/v/id_effect_axum.svg)](https://crates.io/crates/id_effect_axum) | ![native](https://img.shields.io/badge/platform-native-blue) | Axum and Tower integration for id_effect — Send-safe Effect handlers, request-scoped capabilities, host lifecycle |
| [`id_effect_cli`](crates/id_effect_cli) | [![crates.io](https://img.shields.io/crates/v/id_effect_cli.svg)](https://crates.io/crates/id_effect_cli) | ![native](https://img.shields.io/badge/platform-native-blue) | CLI helpers for id_effect: optional clap, Exit/Cause → ExitCode, tracing buffer, run_main |
| [`id_effect_events`](crates/id_effect_events) | [![crates.io](https://img.shields.io/crates/v/id_effect_events.svg)](https://crates.io/crates/id_effect_events) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Event sourcing, projections, and CQRS boundaries for id_effect programs |
| [`id_effect_opentelemetry`](crates/id_effect_opentelemetry) | [![crates.io](https://img.shields.io/crates/v/id_effect_opentelemetry.svg)](https://crates.io/crates/id_effect_opentelemetry) | ![native](https://img.shields.io/badge/platform-native-blue) | OpenTelemetry tracing, metrics and logs integration for id_effect (OTLP export, propagation) |
| [`id_effect_platform`](crates/id_effect_platform) | [![crates.io](https://img.shields.io/crates/v/id_effect_platform.svg)](https://crates.io/crates/id_effect_platform) | ![native](https://img.shields.io/badge/platform-native-blue) | Platform capability traits (HTTP, FS, subprocess commands) for id_effect — @effect/platform-style boundaries |
| [`id_effect_rpc_macros`](crates/id_effect_rpc_macros) | [![crates.io](https://img.shields.io/crates/v/id_effect_rpc_macros.svg)](https://crates.io/crates/id_effect_rpc_macros) | ![build](https://img.shields.io/badge/platform-host%20build-lightgrey) | Procedural macros for id_effect_rpc: `#[rpc::service]` services with typed procedures, clients and contracts |
| [`id_effect_sql`](crates/id_effect_sql) | [![crates.io](https://img.shields.io/crates/v/id_effect_sql.svg)](https://crates.io/crates/id_effect_sql) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Driver-agnostic SQL client traits for id_effect — @effect/sql-style boundaries |
| [`id_effect_tool`](crates/id_effect_tool) | [![crates.io](https://img.shields.io/crates/v/id_effect_tool.svg)](https://crates.io/crates/id_effect_tool) | ![build](https://img.shields.io/badge/platform-host%20build-lightgrey) | The `id-effect` command: `id-effect new` scaffolds a service, worker, CLI or cluster node on id_effect_kit; `id-effect migrate` runs SQL migrations |

**Platform (batteries)**

| Crate | Version | Platform | Description |
|-------|---------|----------|-------------|
| [`id_effect_admin`](crates/id_effect_admin) | [![crates.io](https://img.shields.io/crates/v/id_effect_admin.svg)](https://crates.io/crates/id_effect_admin) | ![native](https://img.shields.io/badge/platform-native-blue) | Admin back office for id_effect services: entity registration, guarded list/detail/edit pages and per-action permissions |
| [`id_effect_ai`](crates/id_effect_ai) | [![crates.io](https://img.shields.io/crates/v/id_effect_ai.svg)](https://crates.io/crates/id_effect_ai) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Provider-neutral LLM chat, streaming and test doubles for id_effect, secure by default |
| [`id_effect_auth`](crates/id_effect_auth) | [![crates.io](https://img.shields.io/crates/v/id_effect_auth.svg)](https://crates.io/crates/id_effect_auth) | ![native](https://img.shields.io/badge/platform-native-blue) | Authentication for id_effect services: password hashing, sessions, JWT, API-key and OIDC credentials |
| [`id_effect_authz`](crates/id_effect_authz) | [![crates.io](https://img.shields.io/crates/v/id_effect_authz.svg)](https://crates.io/crates/id_effect_authz) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Authorization for id_effect services: roles and permissions, named and resource policies, route guards |
| [`id_effect_console`](crates/id_effect_console) | [![crates.io](https://img.shields.io/crates/v/id_effect_console.svg)](https://crates.io/crates/id_effect_console) | ![native](https://img.shields.io/badge/platform-native-blue) | Operator console for id_effect services: live fibers, jobs and queues behind authorization guards |
| [`id_effect_i18n`](crates/id_effect_i18n) | [![crates.io](https://img.shields.io/crates/v/id_effect_i18n.svg)](https://crates.io/crates/id_effect_i18n) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Internationalization for id_effect services: locales, message catalogs and per-request locale selection |
| [`id_effect_jobs`](crates/id_effect_jobs) | [![crates.io](https://img.shields.io/crates/v/id_effect_jobs.svg)](https://crates.io/crates/id_effect_jobs) | ![native](https://img.shields.io/badge/platform-native-blue) | Background jobs for id_effect services: a Postgres SKIP LOCKED queue, workers, retries and cron |
| [`id_effect_kit`](crates/id_effect_kit) | [![crates.io](https://img.shields.io/crates/v/id_effect_kit.svg)](https://crates.io/crates/id_effect_kit) | ![native](https://img.shields.io/badge/platform-native-blue) | One front door to id_effect: a single dependency with feature flags per battery and a prelude |
| [`id_effect_mail`](crates/id_effect_mail) | [![crates.io](https://img.shields.io/crates/v/id_effect_mail.svg)](https://crates.io/crates/id_effect_mail) | ![native](https://img.shields.io/badge/platform-native-blue) | Outgoing mail for id_effect services: SMTP, the SendGrid API, templates and delivery through jobs |
| [`id_effect_messaging`](crates/id_effect_messaging) | [![crates.io](https://img.shields.io/crates/v/id_effect_messaging.svg)](https://crates.io/crates/id_effect_messaging) | ![native](https://img.shields.io/badge/platform-native-blue) | Messaging for id_effect services: a broker-agnostic MessageBroker, in-memory broker, outbox, inbox and relay |
| [`id_effect_redis`](crates/id_effect_redis) | [![crates.io](https://img.shields.io/crates/v/id_effect_redis.svg)](https://crates.io/crates/id_effect_redis) | ![native](https://img.shields.io/badge/platform-native-blue) | Redis for id_effect services: pooled client layer, typed key-value, hash and JSON stores, a Cache backend, pub/sub streams, a Redis Streams message broker, sessions and rate limits |
| [`id_effect_rpc`](crates/id_effect_rpc) | [![crates.io](https://img.shields.io/crates/v/id_effect_rpc.svg)](https://crates.io/crates/id_effect_rpc) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Typed RPC for id_effect: procedures with access decisions, a serde contract, HTTP dispatch and a Rust client (ADR 0014); the facade over id_effect_rpc_core, _client and _server (ADR 0017) |
| [`id_effect_rpc_client`](crates/id_effect_rpc_client) | [![crates.io](https://img.shields.io/crates/v/id_effect_rpc_client.svg)](https://crates.io/crates/id_effect_rpc_client) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | The portable RPC client of id_effect: RpcClient, the RpcTransport of generated clients, HTTP and SSE over the HttpClient port, WebSocket on native (ADR 0014, ADR 0017) |
| [`id_effect_rpc_core`](crates/id_effect_rpc_core) | [![crates.io](https://img.shields.io/crates/v/id_effect_rpc_core.svg)](https://crates.io/crates/id_effect_rpc_core) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | The portable contract half of id_effect's typed RPC: wire types, procedure kinds, schemas, codecs, error unions, cursors and contracts (ADR 0014, ADR 0017) |
| [`id_effect_rpc_server`](crates/id_effect_rpc_server) | [![crates.io](https://img.shields.io/crates/v/id_effect_rpc_server.svg)](https://crates.io/crates/id_effect_rpc_server) | ![native](https://img.shields.io/badge/platform-native-blue) | The native RPC server of id_effect: procedure registry with access decisions, HTTP dispatch on axum, WebSocket, SSE, WebTransport and mesh transports, channels (ADR 0014, ADR 0017) |
| [`id_effect_storage`](crates/id_effect_storage) | [![crates.io](https://img.shields.io/crates/v/id_effect_storage.svg)](https://crates.io/crates/id_effect_storage) | ![native](https://img.shields.io/badge/platform-native-blue) | Object storage for id_effect services: one store interface over file-system, in-memory and S3-compatible backends |
| [`id_effect_test`](crates/id_effect_test) | [![crates.io](https://img.shields.io/crates/v/id_effect_test.svg)](https://crates.io/crates/id_effect_test) | ![native](https://img.shields.io/badge/platform-native-blue) | Integration-test support for id_effect: effect-native containers, per-test database isolation, fixtures |
| [`id_effect_workflow`](crates/id_effect_workflow) | [![crates.io](https://img.shields.io/crates/v/id_effect_workflow.svg)](https://crates.io/crates/id_effect_workflow) | ![native](https://img.shields.io/badge/platform-native-blue) | Durable workflows for id_effect services: journaled steps replayed on resume, on id_effect_sql and id_effect_jobs |

**Maintenance (frozen API)**

| Crate | Version | Platform | Description |
|-------|---------|----------|-------------|
| [`id_effect_fp`](crates/id_effect_fp) | [![crates.io](https://img.shields.io/crates/v/id_effect_fp.svg)](https://crates.io/crates/id_effect_fp) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Functional-programming toolkit for id_effect: algebraic type classes, persistent collections, STM (maintenance tier) |
| [`id_effect_optics`](crates/id_effect_optics) | [![crates.io](https://img.shields.io/crates/v/id_effect_optics.svg)](https://crates.io/crates/id_effect_optics) | ![portable](https://img.shields.io/badge/platform-native%20%2B%20wasm32-brightgreen) | Functional optics — Lens, Prism, Traversal, JSON patch, and schema field paths for id_effect |

**Labs (unpublished, no guarantees)**

| Crate | Version | Platform | Description |
|-------|---------|----------|-------------|
| [`id_effect_parse`](labs/id_effect_parse) | unpublished | — | Parser combinators, pretty printing, invertible codecs, and value diffs for id_effect |

Tiers and their quality bar: [ADR 0010](docs/adrs/0010-crate-tiers.md), [docs/QUALITY_BAR.md](docs/QUALITY_BAR.md).
Platform: *native + wasm32* crates compile for the browser with default features off; *native* crates refuse wasm with a `compile_error!` naming the alternative ([ADR 0017](docs/adrs/0017-portable-by-default.md), [docs/PORTABILITY.md](docs/PORTABILITY.md)).
<!-- crates:end -->

---

## Minimal example

Add the crate:

```toml
[dependencies]
id_effect = "0.13"
```

```rust
use id_effect::{Effect, Never, succeed};

fn greet(name: &str) -> Effect<String, Never> {
    succeed(format!("Hello, {name}!"))
}

fn main() {
    let exit = greet("world").block_on();
    println!("{exit:?}");
}
```

For a guided path through the API, read [**Typed Effects in Rust**](https://industrial.github.io/id_effect/) first, then use the numbered examples under [`crates/id_effect/examples/`](crates/id_effect/examples/) and [docs.rs](https://docs.rs/id_effect).

**CLI template:** [`examples/cli-minimal/`](examples/cli-minimal/) is the project template: `clap` + [`id_effect_cli`](crates/id_effect_cli) + [`id_effect_config`](crates/id_effect_config) (`Secret`). Run:

```bash
devenv shell -- cargo run -p cli_minimal -- --token dummy
```

---

## Documentation

| Resource | Link |
|----------|------|
| **Book (primary learning path)** | [**Typed Effects in Rust**](https://industrial.github.io/id_effect/) — [glossary](https://industrial.github.io/id_effect/appendix-c-glossary.html) |
| **CLI with `clap` + `ExitCode`** | [CLI with clap (`id_effect_cli`)](https://industrial.github.io/id_effect/part3/ch16-00-cli-with-clap.html) |
| API reference | [docs.rs/id_effect](https://docs.rs/id_effect) |
| Examples | [`crates/id_effect/examples/`](crates/id_effect/examples/) |

---

## Development

This repository uses [devenv](https://devenv.sh). Run commands inside the dev shell:

```bash
devenv shell -- <command>
```

Common [Moon](https://moonrepo.dev) tasks:

```bash
# Format
devenv shell -- moon run :format

# Check + clippy
devenv shell -- moon run :clippy

# Tests (nextest)
devenv shell -- moon run :test

# Coverage (96% threshold)
devenv shell -- moon run :coverage

# Build
devenv shell -- moon run :build

# Run examples for a crate
devenv shell -- moon run id_effect_lib:examples

# Security audit
devenv shell -- moon run :audit

# API docs + mdBook
devenv shell -- moon run :docs :book

# CI parity (same as GitHub moon-ci job)
devenv shell -- bash scripts/ci-local.sh affected

# Pre-push checks (ci-local + coverage + audit)
devenv shell -- pre-push
```

### Continuous integration

| Workflow | Triggers | What it does |
|----------|----------|--------------|
| [CI](https://github.com/Industrial/id_effect/actions/workflows/ci.yml) | push/PR → `main` | Format, clippy, nextest, coverage (≥ 96 %), MSRV (1.94), Postgres integration, labs workspace, minimal versions, packaging, version drift, matrix (stable+beta × linux+mac+win) |
| [Docs & Pages](https://github.com/Industrial/id_effect/actions/workflows/docs.yml) | push/PR → `main` | API docs + mdBook → GitHub Pages |
| [Security Audit](https://github.com/Industrial/id_effect/actions/workflows/audit.yml) | daily + `Cargo.lock` changes | `cargo audit` |
| [Publish](https://github.com/Industrial/id_effect/actions/workflows/publish.yml) | `v*.*.*` tag | Test, package, SLSA Build L3 provenance and SBOMs, publish in dependency order, verify crates.io against the provenance, GitHub Release ([docs/RELEASING.md](docs/RELEASING.md)) |

### Releases

```bash
# 1. Bump [workspace.package] version in the root Cargo.toml (all crates inherit it;
#    keep labs/Cargo.toml in lockstep) and move CHANGELOG "Unreleased" under the version.
# 2. bash scripts/validate-crate-packaging.sh   # publish order + packaging check
# 3. Merge, then tag the merge commit with an annotated tag; CI publishes in dependency order
git tag -a v0.13.1 -m "v0.13.1"
git push origin v0.13.1
```

The publish order has one source: `scripts/validate-crate-packaging.sh --print-order`. Labs crates are never published.

Publishing uses the `CARGO_REGISTRY_TOKEN` secret of the `crates-io` GitHub environment, which also creates new crates on their first publish; the full flow and the owner steps are in [docs/RELEASING.md](docs/RELEASING.md). `CODECOV_TOKEN` is optional for coverage uploads.

---

## Coverage

[![codecov](https://codecov.io/gh/Industrial/id_effect/branch/main/graph/badge.svg)](https://codecov.io/gh/Industrial/id_effect)

CI enforces **≥ 96%** lines, regions, and functions via `cargo llvm-cov nextest`
(`scripts/llvm-cov-nextest.sh`).

![Coverage sunburst](https://codecov.io/gh/Industrial/id_effect/branch/main/graphs/sunburst.svg)

---

## Star history

[![Star History Chart](https://api.star-history.com/svg?repos=Industrial/id_effect&type=Date)](https://star-history.com/#Industrial/id_effect&Date)

---

## Contributors

Thanks to everyone who has contributed patches, reported issues, or improved the types.

[![Contributors](https://contrib.rocks/image?repo=Industrial/id_effect)](https://github.com/Industrial/id_effect/graphs/contributors)

---

## License

This project is licensed under the [MIT License](LICENSE) from 0.8.0 onwards. Versions up to
and including 0.7.0 were published under CC-BY-SA-4.0 and keep that license. Contributions
require a DCO sign-off; see [CONTRIBUTING.md](CONTRIBUTING.md).
