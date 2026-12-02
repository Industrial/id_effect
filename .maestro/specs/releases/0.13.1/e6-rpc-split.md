---
title: "RPC split: rpc_core, rpc_client, rpc_server behind the id_effect_rpc facade: e6-rpc-split"
slug: e6-rpc-split
mode: heavy
work_type: spec-slice
risk_class: high
version: 1
acceptance_criteria:
  - "`id_effect_rpc_core` (portable), `id_effect_rpc_client` (portable; `Transport` trait; `transport-native` keeps the tungstenite/reqwest code), `id_effect_rpc_server` (native)."
  - "`id_effect_rpc` becomes a facade with `client` and `server` features."
  - "`#[rpc]` macros generate code depending only on rpc_core for the contract half."
  - "All existing RPC test files pass unchanged through the facade."
  - "Gate: `moon run :test`; wasm32 check of rpc_core and rpc_client with `--no-default-features`. `git mv` first, refactor in a second commit."
  - "Owns: crates/id_effect_rpc_{core,client,server}/**, crates/id_effect_rpc/**, crates/id_effect_rpc_macros/**."
---

# e6-rpc-split

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 3. Blocked by: e2-core-runtime-split.

## Implementation notes

What landed, and where it departs from this spec, ADR 0017 §6 and `docs/PORTABILITY.md`.

**Layering.** Each crate re-exports the one below at the same module paths: `id_effect_rpc_client`
glob-re-exports `id_effect_rpc_core`, `id_effect_rpc_server` glob-re-exports the client, and a
module split across crates (`handler`, `kinds`, `registry`, `service`, `transport`, `wire`,
`client`) is re-declared in the upper crate with `pub use <lower>::<module>::*` plus its own items.
The facade is `pub use id_effect_rpc_server::*` (feature `server`, default) or
`pub use id_effect_rpc_client::*` without it. Every 0.13.0 path resolves through it unchanged.

**Module placement (deviations from PORTABILITY.md).**

- Core: `envelope`, `error`, `correlation`, `error_union`, `protocol` (now also `RPC_HEADER`,
  `VERSION_HEADER`), `serialization`, `span`, `contract`, `wire` (minus the batch decoder),
  `codec`, and the portable halves of `handler` (`WireSchema`, `IntoWireJson`, `json_pointer`),
  `kinds` (`Duplex`, `Subscription`, `SubscriptionItem`), `registry` (tag rules, stream limits),
  `service` (`types`, `RpcSchema`, `RpcErrorDecode`, `RpcService`, the macro helpers) and
  `transport` (`frame`, `REJECTED_TAG`).
- `cancel`, `resume`, `versioning` and `batch` stay on the server, not in core: they use tokio's
  runtime (`Notify`, `sleep`, `spawn`, `AbortHandle`) or axum. `wire::{BatchError,
  decode_batch}` are re-exported by the server's `wire`.
- `subscription` stays on the server whole (its source runs through `dispatch`); the client half
  of subscriptions is `service::call_subscribe` and `client::sse`/`ws`.
- `client::mesh` stays on the server (it needs the mesh endpoint and the registry); the server
  re-declares `client` as the client crate's module plus `mesh`.
- The WebSocket client's postcard schemas were the server's `RpcGroup`; they are now any
  `impl codec::CodecSchemas` (new trait in core), which `RpcGroup` implements, so 0.13.0 callers
  compile unchanged.
- `RpcClientError::Refused` / `TransportError::Refused` carry `id_effect_axum`'s `Problem` with
  the client's `native` feature (on through the facade and the server), else a portable copy.
  The client runs effects on `id_effect_axum`'s executor with `native`, else on the installed
  `Runtime`.
- `RpcError`'s `IntoResponse` is core feature `axum` (orphan rule); the server turns it on.
- The client keeps `tokio` with `sync` only on wasm32 (`ItemReceiver` is a public
  `tokio::sync::mpsc::Receiver`); the portability audit passes and lists tokio as a native dep.

**Macros.** `proc-macro-crate` reads the calling crate's manifest: with the facade every half
names `::id_effect_rpc` and the server half is wrapped in `id_effect_rpc::__rpc_server_half!`
(empty without `server`); otherwise the contract half names `id_effect_rpc_core` (or the client or
server, which re-export it), and the client and server halves are emitted only for their crates.
`contract()` is built from core types (`service::__private::procedure_contract`) instead of a
throwaway `RpcGroup`; the golden `rpc.contract.json` is unchanged. A guard's policy name comes from
`RouteGuard::policy` (server), so a guarded procedure needs the server crate (a clear compile error
otherwise). Without the server half the handler trait gets `#[allow(dead_code)]`.

**Test files that changed.** `crates/id_effect_rpc/tests/security_surface.rs`: its `OPT_OUTS`
source paths and `SCANNED` directories name files that moved (`id_effect_rpc/src/...` →
`id_effect_rpc_server/src/...`, and core and client added to the scan); the posture ids are
unchanged. Snapshots re-blessed for moved paths only: `tests/ui/error_type_not_a_union.stderr`
(also one more E0277 from the contract half's `union_schema` call), `tests/ui/type_without_schema.stderr`,
and three `tests/security_compile_fail/ui/*.stderr` (`MeshPeerGuard`'s file). The nightly-only
span hunks of `bidi_without_duplex` and `two_kinds_on_one_method` were not taken.

**Outside the owned paths (minimal):** `scripts/check-dangerous.sh` (moved file paths),
`scripts/validate-crate-packaging.sh` (levels: core 2, client and server 5, before the facade),
`crates/id_effect_kit/Cargo.toml` (`rpc` turns on `id_effect_rpc/server`), `fuzz/Cargo.toml`
(`server`) and the lockfiles of `fuzz/` and `examples/recipes/dioxus-ssr`, `.moon/workspace.yml`.

**Also fixed here:** the JSON codec refuses `$serde_json::private::` keys (fuzz crash of
`rpc_wire_request`).

**Deferred.**

- Tier conformance density (`N:`) fails for `id_effect_rpc_server` (115 tests for 18.8k lines,
  needs 236) and `id_effect_rpc_client` (26, needs 49): the integration suite that exercises them
  stays in `crates/id_effect_rpc/tests` by this leaf's own criterion. Moving it, or crediting a
  facade's suite to its crates, needs an owner decision.
- `git mv` first / refactor second: not done as two commits (the working tree is left for review).
- A server registering a service declared in a core-only contract crate (the server half cannot be
  added to a foreign type); `docs/MIGRATING-0.13.1.md` (the `server` feature for
  `default-features = false`) belongs to e14.
