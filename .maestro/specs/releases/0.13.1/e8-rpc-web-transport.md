---
title: "RPC web transport: WebSocket, fetch NDJSON and EventSource for rpc_client: e8-rpc-web-transport"
slug: e8-rpc-web-transport
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "`id_effect_rpc_client` feature `transport-web` implements `Transport` over web-sys `WebSocket` (subprotocol `idrpc.json.v1`, credit backpressure, resume via the session replay buffer), plus fetch for HTTP/NDJSON and `EventSource` for SSE."
  - "The headless-browser test (`crates/id_effect_rpc/tests/browser.rs`) gets a Rust-wasm twin passing against the same server for query, mutation, server stream and subscription with resume after a forced disconnect."
  - "WebTransport is explicitly deferred and documented."
  - "Gate: `wasm-pack test --headless --chrome`; browser interop test green in CI."
  - "Owns: crates/id_effect_rpc_client/src/transport/web/**, crates/id_effect_rpc/tests/browser_wasm.rs."
---

# e8-rpc-web-transport

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 4. Blocked by: e4-wasm-executor, e6-rpc-split, e7-platform-split.
