---
title: "Platform marking metadata, compile_error guards and the portability CI job: e9-platform-marking-ci"
slug: e9-platform-marking-ci
mode: heavy
work_type: spec-slice
risk_class: low
version: 1
acceptance_criteria:
  - "Every crate has `[package.metadata.id_effect] platform`."
  - "Every native crate has the `compile_error!` guard with its \"use X instead\" message."
  - "CI job `portability` checks every portable crate on wasm32 and asserts each native crate fails on wasm32 with the guard message."
  - "`docs/PORTABILITY.md` is generated from the metadata; the README has a badge table."
  - "Gate: CI `portability` job green (witnessed by CI)."
  - "Owns: crates/*/Cargo.toml, native crates' lib.rs, scripts/portability-check.sh, .github/workflows/ci.yml, moon.yml."
---

# e9-platform-marking-ci

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 4. Blocked by: e5-portable-satellites, e6-rpc-split, e7-platform-split.

## Implementation notes (2026-12-02)

- **Marking.** Every workspace member (51) declares `[package.metadata.id_effect] platform`.
  - 22 `portable`: `id_effect`, `id_effect_macro`, optics, fp, fsm, resilience, logger, config,
    process, authz, i18n, events, ai, sql, the `id_effect_rpc` facade, rpc_core, rpc_client,
    platform_core, platform_web, wasm, `examples/wasm-counter` and `tests/rpc-web-interop`.
  - 25 `native`: tokio, compute, platform, rpc_server, axum, redis, jobs, workflow, messaging,
    mail, storage, auth, node, opentelemetry, test, admin, console, cli and kit, plus the native
    examples book-snippets, cli-minimal, http-showcase, ledger, relay and pipeline.
  - 4 `build`: `id_effect_proc_macro`, `id_effect_rpc_macros`, `id_effect_tool` and
    `security_compile_fail`.
- **Departures from e0.**
  - `id_effect_sql` is portable. With default features off it is the `SqlClient` port,
    `SqlValue` and `TestSqlClient`. `id_effect_events` (portable, e5) depends on it
    unconditionally, so a guard would have broken events on wasm32. The drivers stay features.
  - The `id_effect_rpc` facade is portable with default features off. Its default `server`
    feature brings in `id_effect_rpc_server`, whose guard then fires.
- **Guard.** Each native crate root has the guard as its first item after the inner docs and
  attributes: `#[cfg(target_family = "wasm")] compile_error!("<crate> is native-only: <why>. In
  the browser, <alternative>.")`. No portable crate reaches a native crate on wasm32. Native
  dependencies of portable crates are either optional (`id_effect_ai`'s `native`,
  `id_effect_rpc_client`'s `transport-native`) or target-gated (`rpc-web-interop`'s server).
- **Check.** `scripts/portability-check.sh` reads `cargo metadata`.
  - It fails on a missing or unknown `platform`. It fails on a native crate root that does not
    start with the guard, and on a guard in a crate not marked native.
  - Each portable crate gets `cargo check -p <c> --lib --target wasm32-unknown-unknown
    --no-default-features`, one crate at a time, so features do not unify across crates.
  - Each native crate root is compiled alone with `rustc --target wasm32-unknown-unknown`, and
    the guard must be its first error. A cargo build cannot show the guard for most native
    crates, because mio or socket2 fails before cargo reaches the crate.
  - It checks that `docs/PORTABILITY.md` and the README crate table are current. `--docs`
    regenerates the first, and `scripts/readme-crates.sh` (now with a Platform column) the
    second.
  - It takes 4–5 s with a warm `target/portability-audit`. The moon task is
    `effect:portability`.
- **CI.**
  - Job `portability` uses the pinned toolchain with the wasm32 target and Swatinem cache key
    `portability`, and runs `bash scripts/portability-check.sh`. It is in `ci-pass`.
  - Job `browser` runs the three browser suites directly with cargo: `id_effect_wasm:test`,
    `id_effect_platform_web:test`, and `id_effect_rpc_client:browser`
    (`tests/rpc-web-interop/run.sh`). Their moon dependencies are the format and clippy gates,
    which moon-ci already runs.
  - `browser` uses the runner's Chrome, Firefox and drivers, and wasm-bindgen-cli 0.2.129 from
    taiki-e/install-action, checked against Cargo.lock. Following the recipe-dioxus rule, it
    joins `ci-pass` only after it has been green twice.
