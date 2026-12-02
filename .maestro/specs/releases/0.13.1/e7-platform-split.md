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

## Implementation notes

Landed 2026-12-02, together with the e5 remainder for `id_effect_ai`.

- **Crates.** `crates/id_effect_platform_core` (portable, tier core) and
  `crates/id_effect_platform_web` (portable, wasm32, tier core), each with a README, an example,
  a `moon.yml` and `[package.metadata.id_effect] platform = "portable"`. `platform_web` is its own
  crate, not a module of `id_effect_wasm`.
- **Moved to core, re-exported by `id_effect_platform` at every 0.13.0 path.** `http::{HttpMethod,
  HttpRequest, HttpResponse, HttpBody, StreamingHttpResponse, response_body_stream, HttpClient,
  HttpClientService, HttpClientEnv, http_client_env, provide_http_client, execute,
  execute_stream}`, `http::ssrf::{SsrfPolicy, IpCidr, SsrfBlocked, forbidden_range,
  DANGEROUS_ALLOW_PRIVATE_NETWORKS}` (the posture id keeps its 0.13.0 string), `error::HttpError`,
  `uri::{parse_uri, from_parts}`. No 0.13.0 path of `id_effect_platform` was removed.
- **`HttpError::Reqwest`** carries a `reqwest::Error` and its callers use `is_timeout()` /
  `is_connect()`, so it could not become a portable variant. It exists behind the core crate's
  `reqwest` feature (off by default), which `id_effect_platform` enables. A feature that adds an
  enum variant breaks exhaustive matches in crates that do not expect it, so portable code
  matches `HttpError` with a wildcard arm (documented on the type). The fetch client, like the
  HTTP/3 client before it, reports transport failures as `InvalidRequest("fetch: …")`.
- **`HttpBody`'s live sources.** The private `BodySource::{Reqwest, H3}` variants could not move.
  Core adds the `HttpBodySource` trait and `HttpBody::from_source`; the native reqwest/HTTP/3 body
  and the fetch `ReadableStream` body implement it. The body's lock is `futures::lock::Mutex`
  (was tokio's). Additions to the public API: `HttpBodySource`, `HttpBody::from_source`,
  `HttpRequest::max_body`, `HttpMethod::as_str`, `SsrfPolicy::{check_parsed, check_host}` and
  `SsrfBlocked::new` made public (they were crate-private).
- **Clock and Random.** The kernel has `Executor::now` and a non-cryptographic `id_effect::Random`,
  but no wall-clock or random-bytes port, so core defines minimal ones: `Clock` (`now`,
  `system_time`) with `SystemClock` over `id_effect::time` (which is already `performance.now()` /
  `Date.now()` on wasm32, so `platform_web` re-exports it rather than adding a second clock), and
  `Random` (`fill_bytes`, `next_u64`) with `RandomError`. Implementations: `OsRandom`
  (`id_effect_platform::random`, getrandom 0.3, already in the tree), `CryptoRandom`
  (`platform_web`, `crypto.getRandomValues` through web-sys, so no getrandom `wasm_js` cfg flag is
  needed), and `id_effect::Random` itself for seeded tests. `ClockService` / `RandomService`
  wrap them as capabilities.
- **Fetch client.** `execute` and `execute_stream` both read the body through the response's
  `ReadableStream` reader, chunk by chunk, under the body cap (a declared `Content-Length` over the
  cap fails before the first read). The deadline is `AbortSignal.timeout` and covers the body. A
  guarded client applies the SSRF checks that need no DNS (scheme, literal-IP host), resolves a
  relative URL against `location.href` first, and sets `redirect: "manual"`: a redirect fails
  with `InvalidRequest`, since the page cannot check the hop's target.
  `FetchHttpClient::dangerous_unguarded` (posture id
  `id_effect_platform_web::FetchHttpClient::dangerous_unguarded`) is for `data:` / `blob:` URLs.
  JS handles and futures are wrapped in `send_wrapper::SendWrapper`; `wasm-bindgen = "=0.2.129"`.
- **`id_effect_ai`.** Depends on `id_effect_platform_core` always and on `id_effect_platform`
  only through a new `native` feature (default on; `mcp` implies it). Behind `native`:
  `AiConfig::http`, `AiConfig::with_http`, `AiConfig::http_client`, the vendors' `from_config`,
  the `HttpError::Reqwest` timeout arm of `From<HttpError> for AiError`, and the examples that
  build the reqwest client (`required-features` gained `native`). `cursor/agents.rs` reads
  `id_effect::time::Instant`. In 0.13.0 the crate's default features were empty, so a dependent
  with `default-features = false` must now add `native` to keep those items (CHANGELOG, Changed).
- **Gates run.** `scripts/portability-audit.sh id_effect_platform_core id_effect_platform_web
  id_effect_ai`: 3/3 pass with no native crate in their wasm32 trees; `id_effect_ai` also checks on
  wasm32 with `openai,anthropic,ollama,cursor,tools,embeddings,test-util`. `cargo check --workspace
  --all-targets --all-features`, clippy `-D warnings` (native for the four touched crates, wasm32
  for core, web and the ai portable features), `cargo fmt --all --check`,
  `scripts/tier-conformance.sh id_effect_platform_core id_effect_platform_web` (PASS), nextest
  (core 36, web 2 native, platform 219 with `http3,ws,test-util`, ai 188 with all features,
  opentelemetry 45, kit posture 12), and the browser suite (10 tests) in headless Chromium and
  Firefox.
- **Not done here.** The native `compile_error!` guard and `platform = "native"` marking of
  `id_effect_platform` (e9's portability job). A web-sys WebSocket in `platform_web` (e12, as
  `docs/PORTABILITY.md` plans). A timeout of the fetch client maps to `AiError::Upstream`, not
  `AiError::Timeout` (that arm matches reqwest's error only).
