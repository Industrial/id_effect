---
title: "Core runtime split: no tokio in id_effect, executor moves to id_effect_tokio: e2-core-runtime-split"
slug: e2-core-runtime-split
mode: heavy
work_type: spec-slice
risk_class: high
version: 2
acceptance_criteria:
  - "The kernel crate is renamed `id_effect_core` and has no tokio dependency: `cargo tree -p id_effect_core -e normal | grep -c tokio` = 0, and the same for `-p id_effect --no-default-features`. `id_effect` becomes the facade of ADR 0017 §1 (re-exports core; default `tokio` feature installs `id_effect_tokio` on first use of `Runtime::global()`), so the 1,146 `block_on` call sites keep working unchanged on native (owner, ADR 0017 Q1, 2026-11-20)."
  - "`TokioExecutor` and the global runtime installer move to `id_effect_tokio`."
  - "`Instant` is abstracted."
  - "`block_on` stays available on native through `id_effect_tokio`; on wasm32 it is a typed `BlockOnUnsupported` defect."
  - "`cargo check -p id_effect --target wasm32-unknown-unknown --no-default-features` exits 0."
  - "The whole workspace test suite is green on native: no test deleted, only moved."
  - "`TestExecutor` is unaffected; virtual time still works."
  - "Gate: `moon run :test`; wasm32 check of core; `cargo semver-checks` report attached (expected breaking, listed)."
  - "Owns: crates/id_effect/Cargo.toml, crates/id_effect/src/runtime/**, crates/id_effect/src/streaming/window.rs, crates/id_effect/src/random.rs, crates/id_effect_tokio/**, every crate calling `Runtime::global` without an installer."
---

# e2-core-runtime-split

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 2. Blocked by: e1-adr-portable.
