# Recipe: Dioxus SSR + hydration on the id_effect host

[Dioxus](https://dioxuslabs.com) renders the page on the server and hydrates it in the browser;
the id_effect axum host serves it through typed routes behind the secure stack; the page's data
comes from an id_effect RPC service through the Rust client `#[rpc::service]` generates.

This is a **recipe**, not an integration crate (ADR 0015 D4): it lives outside the workspace
(the root `Cargo.toml` excludes `examples/recipes`), has its own `Cargo.lock`, and is built and
tested by the CI job `recipe-dioxus`. Book chapter: *Dioxus recipe* (part 6,
`crates/id_effect/book/src/part6/ch29-11-dioxus-recipe.md`).

| Piece | Where |
|---|---|
| The UI (both builds) | `src/app.rs`: `App`, `NoteList`, `Counter` |
| The RPC service, its guard and store | `src/rpc.rs`: `#[rpc::service] trait Notes`, `ServiceToken`, `NoteStore` |
| The host | `src/server.rs`: `routes`, `app`, `PageRenderer`, `document`, `NotesApi` (the generated `NotesClient` over HTTP) |
| The browser entry point | `src/lib.rs`: `hydrate()` (feature `web`) |
| Tests | `tests/recipe.rs` |

## Pins

| What | Version |
|---|---|
| `dioxus` | `=0.7.10`, no default features; `macro`, `html`, `signals`, `hooks`, `fullstack`, plus `server` on the server and `web` in the browser |
| `axum` | `0.8.9` (the axum id_effect_axum and dioxus-server 0.7.10 both use) |
| `wasm-bindgen` / `wasm-bindgen-cli` | `=0.2.129` (must be equal) |
| `console_error_panic_hook` | `=0.1.7` |
| `headless_chrome` (tests) | `=1.0.22` |
| Rust | the repository's pinned toolchain (`rust-toolchain.toml`), plus the `wasm32-unknown-unknown` target |
| `dx` (`dioxus-cli`) | **not used** |

## Build: no npm, no `dx`

The browser half is this same crate compiled for **`wasm32-unknown-unknown`** with feature
`web`, bound by **`wasm-bindgen-cli`** (`--target web`) into `target/site/pkg`. There is no npm,
no `node_modules`, no bundler and no `dx`: `cargo` and `wasm-bindgen` are the whole tool chain.
`scripts/build-site.sh` runs both steps and checks that the installed `wasm-bindgen-cli` matches
`Cargo.lock`.

`dx` is not needed because the recipe uses none of what only `dx` provides: no `asset!()`
(the stylesheet is a plain route), no generated `index.html` (the host writes the document
around what Dioxus renders), no hot reload, and no server functions. What hydration needs —
the server's pre-rendered node ids and hydration data, and dioxus-web's interpreter — is plain
crate code, and its inline JavaScript lands in `pkg/snippets/` through wasm-bindgen.

```bash
cd examples/recipes/dioxus-ssr
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.129 --locked
scripts/build-site.sh            # → target/site/pkg/dioxus_recipe.js + dioxus_recipe_bg.wasm + snippets/
cargo run                        # http://localhost:3000
```

On a nightly toolchain without the target's prebuilt std, `BUILD_STD=1 scripts/build-site.sh`
builds std from `rust-src` (`-Zbuild-std`).

Environment of the server: `DIOXUS_RECIPE_ADDR` (default `127.0.0.1:3000`),
`DIOXUS_RECIPE_SITE_ROOT` (default `target/site`), `NOTES_SERVICE_TOKEN` (default: a random
token per start). Open `http://localhost:3000`, not the IP address: the CSRF cookie is `__Host-`
and `Secure`, which browsers accept on `localhost` only.

The recipe's `Cargo.lock` is its own, so a workspace change that raises a dependency floor of
an id_effect crate (as #235 did for `cookie`) leaves it stale and `--locked` fails. Refresh it
with `cargo check` here, without `--locked`: it moves only what the new requirement forces.

## Test

```bash
cargo nextest run --manifest-path examples/recipes/dioxus-ssr/Cargo.toml
```

- `dioxus_recipe_ssr_renders` — the document Dioxus renders on the host: notes from the RPC
  service, untrusted text escaped, pre-rendered for hydration, the hydration data and the module
  script that loads the bundle; a nonce CSP whose nonce is on every script; the security headers
  and CSRF cookie; the bundle and stylesheet public, everything else `404`; every route and
  procedure with an access decision and no `dangerous_*` opt-out in the process.
- `dioxus_recipe_calls_rpc` — the generated `NotesClient` over HTTP: `list`, `add`, the typed
  `NoteError`; the page shows what the service holds; a wrong token is `401` (the guard) and no
  token `403` (CSRF: only bearer calls skip it), both before any procedure runs; a
  cookie-carrying call without a CSRF token is `403` even with the right token; a renderer with
  the wrong token renders "unavailable" and no data (fail closed).
- `dioxus_recipe_serves_built_bundle` — the real bundle from `scripts/build-site.sh`, served with
  its media types. Skipped when absent, unless `DIOXUS_RECIPE_REQUIRE_SITE=1` (CI).
- `dioxus_recipe_browser_calls_feed` — the browser's call, natively: with the page's CSRF token
  and cookie, `NotesFeed.notes` answers; without the token it is `403` (CSRF); `Notes.list` with
  them is still `401` (the browser has no service token).
- `dioxus_recipe_hydrates_in_browser` — headless Chromium loads the page under the real CSP,
  the counter starts counting (the wasm attached), the notes survive hydration, and "Refresh
  notes" shows a note added after the page loaded, fetched by the browser itself over `fetch` as
  an `Effect` on `id_effect_wasm`. Skipped unless
  `ID_EFFECT_REQUIRE_BROWSER=1` (CI), which needs Chromium on `PATH` (or `CHROME=<path>`) and the
  built bundle.

## Secure by default

- **Typed routes, deny by default.** `GET /`, `GET /pkg/{*file}` and `GET /recipe.css` are
  `.public()` endpoints; `POST /rpc` carries the `Notes` procedures, each `#[guard(ServiceToken)]`,
  and the browser's read-only `NotesFeed.notes`, `#[public]`.
  Any other path is a `404` from the typed router. `serve_dioxus_application` is not used: it
  would add an untyped catch-all fallback and the server-function routes.
- **The 0.11 security stack.** `SecurityLayer::recommended`: CSRF on every unsafe method, the
  security headers, and a nonce CSP. dioxus-server 0.7 writes two inline scripts (its streaming
  bootstrap and the hydration data) with no nonce hook, so `server::document` stamps the
  request's `CspNonce` on every `<script` start tag it rendered and on the module script it adds;
  untrusted text cannot forge such a tag, since Dioxus escapes `<` in text and attribute values.
  The only addition to `ContentSecurityPolicy::recommended()` is `'wasm-unsafe-eval'`, which
  browsers require to compile WebAssembly under a CSP; it does not allow JavaScript `eval`.
- **Service token, server side only.** The renderer calls `/rpc` with `Authorization: Bearer`
  and no cookie; `csrf_exempt_bearer()` lets exactly such calls skip the CSRF check (a browser
  cannot send them cross-site on its own). The browser never sees the token: the first data
  arrives in the page's hydration data (a `use_server_future`, not a server function).
- **Browser Effects, CSRF kept.** "Refresh notes" calls `NotesFeed.notes` (`src/feed.rs`: a
  `#[public]` read-only query, the same list the page shows) from the browser: the generated
  `NotesFeedClient` over `HttpTransport` on `id_effect_platform_web`'s `FetchHttpClient`, run as
  an `Effect` on the `id_effect_wasm` runtime `hydrate` installs. The call carries the session
  cookie, so it echoes the page's CSRF token (`<meta name="csrf-token">`, rendered from the
  `CsrfToken` extractor) as `x-csrf-token`. The fetch client's SSRF guard allows only the page's
  host. The guarded `Notes` procedures answer the browser `401`.
- **SSRF guard kept.** The platform HTTP client still refuses private and loopback addresses;
  only the RPC host is allowlisted (`HttpClientConfig::allow_hosts`).
- **No `dangerous_*` opt-out** is taken; the test asserts the posture registry is empty.

## Where to go from here

- Writes from the browser: the `NotesFeed` pattern (the CSRF header, `fetch`, `id_effect_wasm`)
  on a session-authenticated procedure, never the service token. (Dioxus server functions would
  work too, but they bypass the typed router's access report; keep data on id_effect RPC.)
- Several pages: `dioxus-router` with one typed `.public()` (or `.guard(..)`) endpoint per route.
- Production: a `--release` server (a debug build also writes Dioxus's hydration debug types
  and source locations into the page), `wasm-opt -Oz` on `dioxus_recipe_bg.wasm` (binaryen,
  optional), the cookie key from config (`CookieKey::layer`) instead of `CookieKey::generate()`.
