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
