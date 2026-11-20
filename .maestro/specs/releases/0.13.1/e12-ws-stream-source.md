---
title: "id_effect_platform::ws::connect stream source with reconnect: e12-ws-stream-source"
slug: e12-ws-stream-source
mode: heavy
work_type: spec-slice
risk_class: low
version: 1
acceptance_criteria:
  - "`id_effect_platform::ws::connect(url, policy) -> Stream<WsMessage, WsError>` follows the SSRF policy, uses rustls, sends ping and pong, and supports a `Reconnect` schedule with a subscribe-on-connect hook."
  - "The portable web-sys twin lives in platform_web after e7."
  - "Tests use a local tungstenite server and cover drop and reconnect."
  - "Gate: `moon run :test`."
  - "Owns: crates/id_effect_platform/src/ws.rs and its tests."
---

# e12-ws-stream-source

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 2. Blocked by: p0-checkout-reconcile.
