---
title: "Release 0.13.1 Portable: changelog, migration guide, CI matrix, tag: e14-release-0-13-1"
slug: e14-release-0-13-1
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "CHANGELOG 0.13.1 and `docs/MIGRATING-0.13.1.md` list every moved path with a sed or `id-effect migrate` rule."
  - "The full CI matrix (native and portability) is green."
  - "Tag `v0.13.1`; every published crate is published to crates.io (owner, ADR 0017 Q2); the CHANGELOG entry and the migration guide open with the warning that `cargo update` moves `^0.13` users onto this breaking release."
  - "The `test-id_effect-webapp` and Leptos recipes use browser Effects."
  - "Gate: CI release workflow (witnessed by CI)."
  - "Owns: CHANGELOG.md, docs/MIGRATING-0.13.1.md, Cargo.toml versions, recipes."
---

# e14-release-0-13-1

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 5. Blocked by: e1-adr-portable, e2-core-runtime-split, e3-compute-split, e4-wasm-executor, e5-portable-satellites, e6-rpc-split, e7-platform-split, e8-rpc-web-transport, e9-platform-marking-ci, e10-sql-pg-extensions, e11-pg-notify-source, e12-ws-stream-source, e13-ai-streaming-loop.
