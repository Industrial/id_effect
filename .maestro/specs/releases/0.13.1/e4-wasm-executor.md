---
title: "id_effect_wasm executor and executor-agnostic conformance suite: e4-wasm-executor"
slug: e4-wasm-executor
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "New crate `id_effect_wasm` implements `Executor` with `wasm-bindgen-futures::spawn_local`, gloo-timers sleep and `performance.now()`."
  - "`install()` sets the global runtime."
  - "Interruption, finalizers, `race` and `timeout` behave as on tokio, proven by core's executor-agnostic conformance tests under `wasm-bindgen-test` in headless Chromium and Firefox."
  - "`examples/wasm-counter` (plain web-sys, no Dioxus) runs."
  - "Gate: `wasm-pack test --headless --chrome --firefox crates/id_effect_wasm`; native conformance under tokio uses the same suite."
  - "Owns: crates/id_effect_wasm/**, tests/conformance/*, examples/wasm-counter/**."
---

# e4-wasm-executor

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 3. Blocked by: e2-core-runtime-split.
