# id_effect_platform_web

Browser implementations of the [`id_effect`](https://github.com/Industrial/id_effect) platform
ports (ADR 0017 §6), for `wasm32-unknown-unknown` in a window or a worker.

- `FetchHttpClient`: the `HttpClient` port of `id_effect_platform_core` over `fetch`. A guarded
  client (the default) checks every URL against its `SsrfPolicy` before `fetch` is called (the
  scheme is `http` or `https`, a literal-IP host is not in a forbidden range; a relative URL is
  resolved against the page first) and does not follow redirects. Every request has a deadline
  (30 s unless the request sets one) and the body cap holds as chunks arrive. `execute_stream`
  reads the response's `ReadableStream` chunk by chunk.
- `CryptoRandom`: the `Random` port over `crypto.getRandomValues`.
- `SystemClock` (re-exported from the core crate) reads `performance.now()` and `Date.now()` in
  the browser.

Run effects on the browser executor (`id_effect_wasm`) and `.await` them: `fetch` needs the
JavaScript event loop.

```rust,no_run
use id_effect::{Exit, Runtime};
use id_effect_platform_web::http::{HttpClientEnv, HttpRequest, execute};
use id_effect_platform_web::provide_fetch_http_client;

id_effect_wasm::install().expect("installed once");
wasm_bindgen_futures::spawn_local(async {
  let program = execute::<HttpClientEnv, _>(HttpRequest::get("https://example.com/"))
    .provide_layer(provide_fetch_http_client());
  if let Exit::Success(res) = Runtime::global().run(program).await {
    assert_eq!(res.status, 200);
  }
});
```

A page calling its own origin on a private or loopback address allows it explicitly:
`provide_fetch_http_client_with(SsrfPolicy::new().allow_hosts(["127.0.0.1"]))`.
`FetchHttpClient::dangerous_unguarded()` drops the URL check (for `data:` and `blob:` URLs) and
records the opt-out in the posture registry.

The browser tests run in headless Chromium and Firefox, with no network:

```sh
CHROMEDRIVER=chromedriver cargo test -p id_effect_platform_web --target wasm32-unknown-unknown
GECKODRIVER=geckodriver  cargo test -p id_effect_platform_web --target wasm32-unknown-unknown
```
