---
title: "Core runtime split: tokio behind a native-only default feature, portable clock and seed: e2-core-runtime-split"
slug: e2-core-runtime-split
mode: heavy
work_type: spec-slice
risk_class: high
version: 4
acceptance_criteria:
  - "Per ADR 0017 §1 as revised on 2026-11-21 (owner, Q1): `id_effect` keeps its name; tokio becomes an optional dependency declared under `[target.'cfg(not(target_family = \"wasm\"))'.dependencies]` and enabled by a new default feature `tokio`. `cargo tree -p id_effect -e normal --no-default-features | grep -c tokio` = 0, and `cargo tree -p id_effect -e normal --target wasm32-unknown-unknown | grep -c tokio` = 0 with default features."
  - "`TokioExecutor`, `Runtime::new()` and the lazy default behind `Runtime::global()` compile only under `cfg(all(feature = \"tokio\", not(target_family = \"wasm\")))`. `id_effect_tokio` re-exports `TokioExecutor` and adds `install()`. (`run_main` already exists, in `id_effect_cli::run`; it is not duplicated.)"
  - "`Runtime::install(Runtime) -> Result<(), AlreadyInstalled>` fills the process-wide slot. With the slot empty: native + `tokio` starts the tokio default runtime as at 0.13.0; native without `tokio` makes `block_on` a `Die(NoRuntimeInstalled)` whose message names `id_effect_tokio::install()`; wasm32 makes `block_on` and `try_block_on` a typed `BlockOnUnsupported` defect."
  - "Clock: `id_effect::time::Instant` (an alias for `web_time::Instant`, which is `std::time::Instant` on native; ADR 0017 §2 as amended at e2) is what `Executor::now()` returns, and replaces `std::time::Instant` in every kernel file outside `compute/` (22 files). No `std::time::Instant` import remains in `crates/id_effect/src` outside `compute/` and `time.rs` (source scan; clippy cannot tell the alias from the std type)."
  - "`random.rs` reads the wall clock through `id_effect::time::SystemTime` instead of `std::time::SystemTime` (ADR 0017 §4 as amended at e2). The `kernel/bind.rs` `std::thread::spawn` calls are `#[cfg(test)]` only and stay."
  - "`cargo check -p id_effect --target wasm32-unknown-unknown --no-default-features` exits 0, and so does the same check with default features."
  - "The whole workspace test suite is green on native with default features: no test deleted, only moved. The 1,146 `block_on` call sites are unchanged."
  - "`TestExecutor` is unaffected; virtual time still works with the new `Instant`."
  - "Gate: `moon run :test`; `bash scripts/portability-audit.sh id_effect` shows `pass`; `cargo semver-checks` against v0.13.0 attached (expected breaking: `Executor::now()` return type; listed)."
  - "Owns: crates/id_effect/Cargo.toml, crates/id_effect/src/** (runtime, kernel/bind.rs, random.rs, the 21 Instant files, a new time module), crates/id_effect_tokio/**, clippy.toml (disallowed-types), .cargo/config.toml (wasm32 getrandom cfg), Cargo.lock, CHANGELOG.md (append-only)."
---

# e2-core-runtime-split

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from
`/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed
to 0.13.1 by owner decision 2026-11-20).

Wave 2. Blocked by: e1-adr-portable. Lands alone in its wave (plan: "Land it alone").

Version 3 (2026-11-21): the plan's "TokioExecutor moves to id_effect_tokio" and "core has no tokio"
became the native-only default feature of ADR 0017 §1. The owner chose this on 2026-11-21, after the
facade design (version 2) turned out to need tokio code in the kernel anyway.
