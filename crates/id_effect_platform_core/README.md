# id_effect_platform_core

The portable platform ports of [`id_effect`](https://github.com/Industrial/id_effect)
(ADR 0017 §6). It has no runtime, socket or OS dependency, so the same code builds for native
targets and for the browser (`wasm32-unknown-unknown`).

- `http`: the `HttpClient` port, `HttpRequest` / `HttpResponse` / `StreamingHttpResponse` /
  `HttpBody`, the `HttpClientService` capability (`provide_http_client`, `execute`,
  `execute_stream`) and the outbound `SsrfPolicy` (`IpCidr`, `SsrfBlocked`).
- `error`: `HttpError`.
- `clock`: the `Clock` port and `SystemClock` (`std::time` on native, `performance.now()` and
  `Date.now()` in the browser).
- `random`: the `Random` port (random bytes from the host).
- `uri`: `http::Uri` helpers.

Implementations: `id_effect_platform` (native: reqwest, the DNS side of the SSRF guard, the OS
random source), which re-exports everything here at its 0.13.0 paths, and
`id_effect_platform_web` (browser: `fetch`, `crypto.getRandomValues`). Library code that only
needs the ports depends on this crate and runs in both places.

```rust
use id_effect::{Effect, Exit, fail, succeed};
use id_effect_platform_core::error::HttpError;
use id_effect_platform_core::http::{
  HttpClient, HttpClientEnv, HttpRequest, HttpResponse, StreamingHttpResponse, execute,
  provide_http_client,
};

struct Canned;

impl HttpClient for Canned {
  fn execute(&self, req: HttpRequest) -> Effect<HttpResponse, HttpError> {
    succeed(HttpResponse { status: 200, headers: vec![], body: req.url.into_bytes() })
  }

  fn execute_stream(&self, _req: HttpRequest) -> Effect<StreamingHttpResponse, HttpError> {
    fail(HttpError::InvalidRequest("no streaming in this double".into()))
  }
}

let program = execute::<HttpClientEnv, _>(HttpRequest::get("https://example.com/hi"))
  .provide_layer(provide_http_client(Canned));
let Exit::Success(res) = program.block_on() else { panic!("request failed") };
assert_eq!(res.body, b"https://example.com/hi");
```

The `reqwest` feature (off by default) adds `HttpError::Reqwest`, the variant
`id_effect_platform`'s reqwest client fails with. Code that must build without it matches
`HttpError` with a wildcard arm.
