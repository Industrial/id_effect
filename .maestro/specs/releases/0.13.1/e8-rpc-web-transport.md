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

## Implementation notes

- **Where.** `crates/id_effect_rpc_client/src/transport/web/` behind feature `transport-web`
  (implies `sse`; adds `wasm-bindgen =0.2.129`, `js-sys`, `web-sys`, `send_wrapper`). The crate
  gained a local `transport` module that re-exports `id_effect_rpc_core::transport` at the same
  paths and adds `transport::web`. The feature compiles on native too, so
  `--all-features` builds; connecting there fails.
- **WebSocket (`WebWsClient`).** It offers `idrpc.json.v1` and checks the subprotocol the
  server picked. Frames are routed by call id from the socket's `message` events, with no
  spawned task. Credits are granted back half a window at a time as items are read, and client
  items are sent only against granted credits, as on native. Resume is opt-in
  (`WebWsConfig::resumable(true)`). On a lost socket, server streams and two-way streams stay
  detached. `WebWsClient::reconnect` opens a new socket and sends
  `resume {session, calls: [{id, cursor}]}` with the last sequence cursor each call received
  (`c1.` of sequence 0 when none). It reports whether the server adopted the session. Each
  socket is a numbered generation: an item received on an earlier generation is not credited
  again, because the resume counts it. A two-way stream's send window restarts at the first
  credit after the resume. Queries, mutations, client streams and subscriptions end with the
  socket. A subscription resumes from `WebWsCall::last_cursor` in a new call. The native
  `WsClient` does not resume sessions; that gap is unchanged.
- **EventSource (`EventSourceTransport`, `EventSourceCall`).** The browser's own reconnect
  resumes a subscription (`Last-Event-ID`). A lost server stream ends, because the server would
  start it over. An `EventSource` cannot set headers, so two limits follow. The call goes to the
  newest version the server serves (no `x-rpc-version`). A resume from an explicit cursor goes
  over `fetch` instead, through the native `client::sse` reader on the same `HttpClientService`.
  A refusal before the stream starts is a transport error, because the browser hides the
  response.
- **fetch (`FetchTransport`).** Queries and mutations use `HttpTransport`, batched. Server
  streams are read as NDJSON from `POST /rpc/{tag}`. Client streams are sent as one NDJSON body
  once the input ends, because browsers do not stream request bodies over HTTP/1.1. A broken or
  cut NDJSON body ends with a `Cancelled` exit. Subscriptions and two-way streams answer
  `Unsupported`.
- **Twin test.** The test lives in its own crate, `tests/rpc-web-interop`
  (`rpc_web_interop`, `publish = false`, tier `example`), not in
  `crates/id_effect_rpc/tests/browser_wasm.rs`. Cargo builds a package's dev-dependencies for
  the test target, and the facade's dev-dependencies (tokio `rt-multi-thread`, quinn,
  headless_chrome, criterion, sqlx through id_effect_test, …) do not build for
  `wasm32-unknown-unknown`. The new crate keeps the server (axum, tokio, `id_effect_rpc_server`
  with `ws` and `sse`) in `cfg(not(wasm32))` dependencies and the client in wasm32
  dev-dependencies.
- **Harness.** `tests/rpc-web-interop/run.sh` (inside `devenv shell`) works in three steps.
  First it builds and starts the `rpc-web-interop-server` binary on an ephemeral loopback port.
  The binary writes its URL to a file atomically and stops itself after `--ttl-secs`. Then the
  script compiles the URL into the wasm tests as `ID_EFFECT_RPC_INTEROP_URL` (`option_env!`) and
  runs them with `CHROMEDRIVER=chromedriver`, then `GECKODRIVER=geckodriver`. A trap kills the
  server on exit. The script fails if a driver is missing or if no test passed. The server
  answers CORS for any origin without credentials. Its WebSocket allows the origins
  `http://127.0.0.1:*` and `http://localhost:*`, where the wasm-bindgen-test-runner page lives.
  Without the variable the wasm tests return at once, so a plain wasm32 `cargo test` stays green.
  The moon task is `id_effect_rpc_client:browser`.
- **Forced disconnect.** The client drops the socket (`WebWsClient::disconnect`, what a network
  loss does) mid-stream. The server keeps the detached call producing into the replay buffer.
  `reconnect` then resumes it. The test checks the full sequence 1..=60 and that the session was
  adopted. For a subscription, the call ends with the socket and a new call resumes from its
  cursor (no gap, no duplicate). Over `EventSource`, the test resumes from an explicit cursor
  over `fetch`.
- **Deferred.** WebTransport in the browser. web-sys exposes it only under
  `--cfg=web_sys_unstable_apis`. Firefox and Safari lack the `serverCertificateHashes` pinning
  a development server needs. The WebSocket covers every kind meanwhile; see the
  `transport::web` docs. Postcard (`idrpc.postcard.v1`) over the browser WebSocket is also
  deferred: the web client is JSON only. The acceptance criterion's `wasm-pack test` gate is
  replaced by wasm-bindgen-test-runner with chromedriver and geckodriver from devenv, per ADR 0017
  Q4.
