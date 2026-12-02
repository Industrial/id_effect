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

## Implementation notes (2026-12-02)

- Behind a new `ws` feature of `id_effect_platform` (tokio-tungstenite =0.29.0, the pin axum's
  realtime layer and the RPC client use). The moon `test` task runs with `--features ws`.
- `connect(url, WsPolicy)`: the policy bundles the SSRF policy, extra CA roots, ping interval,
  `Reconnect` (wraps any `id_effect::Schedule<_, WsError>`, restarted after each successful
  connection), the `on_connect` hook and the buffer size.
- AC 2 (the web-sys twin in platform_web) belongs to e7, which creates platform_web.

Wave 2. Blocked by: p0-checkout-reconcile.
