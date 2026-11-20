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
