---
title: "ADR 0017 portable by default: runtime, clock, Send, randomness, marking, splits, semver: e1-adr-portable"
slug: e1-adr-portable
mode: heavy
work_type: spec-slice
risk_class: high
version: 1
acceptance_criteria:
  - "Write `docs/adrs/0017-portable-by-default.md` deciding: (1) default runtime: core has no default executor; `Runtime::global()` is supplied by `id_effect_tokio::install()` or the `#[id_effect::main]` / `run_main` edge, with migration for `Runtime::global` users; (2) clock: `Executor::now()` returns `id_effect::time::Instant` over `web_time::Instant`, all `std::time::Instant` uses in core replaced; (3) Send: `Effect` stays `Send`; on wasm32 `spawn_local` returns `Ok`, `LocalEffect` for JS-touching code, no `unsafe`; (4) randomness: `getrandom` `wasm_js` backend behind the target cfg; (5) marking: `[package.metadata.id_effect] platform = \"portable\" | \"native\" | \"build\"` plus `compile_error!` on `target_family = \"wasm\"` naming the portable alternative; (6) crate splits and renames with compatibility facades; (7) semver: shipped as 0.13.1 by owner decision (2026-11-20) although breaking; the migration guide lists every moved path."
  - "Gate: ADR review by the owner; `roam_impact` on `Runtime`, `TokioExecutor`, `Executor::now`, `RpcClient` recorded in the ADR."
  - "Owns: docs/adrs/0017-portable-by-default.md, .maestro/specs/releases/0.13.1.md."
---

# e1-adr-portable

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 1. Blocked by: e0-portability-audit.
