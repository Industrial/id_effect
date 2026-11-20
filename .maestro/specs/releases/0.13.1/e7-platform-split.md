---
title: "Platform split: platform_core ports, native platform, fetch-based platform_web: e7-platform-split"
slug: e7-platform-split
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "`id_effect_platform_core` (portable): `HttpClient`, `Clock`, `Random` port traits, request/response types, `SsrfPolicy`."
  - "Native `id_effect_platform` keeps reqwest, fs, process, quic, acme and implements the ports."
  - "`id_effect_platform_web` (or a module in `id_effect_wasm`) provides a fetch-based `HttpClient`."
  - "id_effect_ai vendors depend on the `HttpClient` port, not reqwest; it must compile for the browser."
  - "Gate: `moon run :test`; wasm32 check of platform_core and platform_web."
  - "Owns: crates/id_effect_platform_core/**, crates/id_effect_platform_web/**, crates/id_effect_platform/**, crates/id_effect_ai/Cargo.toml, crates/id_effect_ai/src/http_util.rs."
---

# e7-platform-split

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 3. Blocked by: e2-core-runtime-split.
