---
title: "Portable satellites compile on wasm32 with default features off: e5-portable-satellites"
slug: e5-portable-satellites
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "Each crate in the portable set compiles on wasm32 with default features off; native-only bits move behind a `native` feature or a sibling crate, per ADR 0017."
  - "Portable set at minimum: _optics, _fp, _fsm, _resilience, _logger, _config, _process, _authz, _i18n, _events, plus _ai portable core (types, tools, structured; vendors stay native)."
  - "Split this leaf per crate with maestro_task_split when started."
  - "Gate: the e0 wasm32 matrix restricted to these crates is green; `moon run :test` green."
  - "Owns: each listed crate's Cargo.toml and lib-level cfg."
---

# e5-portable-satellites

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 3. Blocked by: e2-core-runtime-split.
