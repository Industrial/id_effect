# Dioxus recipe: SSR and hydration on the id_effect host

[Dioxus](https://dioxuslabs.com) is a Rust UI framework: components render to HTML on the server
and the same components, compiled to WebAssembly, *hydrate* that HTML in the browser — they
attach to the existing DOM instead of re-rendering it. This chapter puts a Dioxus app on the
id_effect axum host: the page is a typed route behind the secure stack, and it loads its data
from an id_effect RPC service through the Rust client `#[rpc::service]` generates.

It is a **recipe**, not an integration crate (ADR 0015 D4): a complete project in
[`examples/recipes/dioxus-ssr`](https://github.com/Industrial/id_effect/tree/main/examples/recipes/dioxus-ssr),
outside the workspace, with its own `Cargo.lock` and its own CI job, `recipe-dioxus`. Copy it and
change it. id_effect's own server-rendered UI — maud views and htmx, no WebAssembly — is
[the previous chapter](./ch29-10-server-rendered-ui.md); reach for Dioxus when the page needs
client-side reactivity written in Rust. Dioxus is id_effect's UI recipe (owner decision
2026-11-28, ADR 0012 L7 and ADR 0015 D4 amendments).

| | |
|---|---|
| Dioxus | `dioxus =0.7.10`, no default features; `fullstack` + `server` / `web` (axum 0.8, the axum id_effect_axum uses) |
| Browser build | the `wasm32-unknown-unknown` target + `wasm-bindgen-cli =0.2.129` |
| npm / node_modules / bundler / `dx` | none |
| Data path | id_effect RPC through the generated `NotesClient`; no Dioxus server functions |
| Tests | `dioxus_recipe_ssr_renders`, `dioxus_recipe_calls_rpc` (+ the built bundle, + hydration in Chrome) |

## One crate, two builds

The recipe is one crate compiled twice, selected by a feature:

| Build | Feature | Target | What it contains |
|---|---|---|---|
| Server | `server` (default) | native | dioxus-server's SSR renderer, the id_effect host, the `Notes` RPC service and its generated client |
| Browser | `web` | `wasm32-unknown-unknown` | the same components and the `hydrate()` entry point; no id_effect crate at all |

`src/app.rs` is shared by both. Only the function that loads the notes differs: on the server it
calls the RPC service; in the browser it is never called while hydrating, because the server's
result travels inside the page.

```text
src/app.rs     App, NoteList, Counter — both builds
src/rpc.rs     #[rpc::service] trait Notes, the ServiceToken guard, NoteStore — server
src/server.rs  the typed routes, the security layer, PageRenderer, document(), NotesApi — server
src/lib.rs     hydrate() — browser
```

## The RPC service

The data lives behind an ordinary id_effect RPC service. Both procedures are **guarded** by a
service token: they serve the page renderer, a server, never the browser.

```rust
use std::sync::Arc;

use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use id_effect::{DynEnv, Effect, Never, fail, succeed};
use id_effect_axum::route::GuardFuture;
use id_effect_config::SecretString;
use id_effect_rpc as rpc;
use rpc::contract::ProcedureAccess;
use rpc::registry::RouteGuard;

#[derive(Clone, Debug, PartialEq, id_effect::Schema, serde::Serialize, serde::Deserialize)]
struct Note {
  id: i64,
  title: String,
}

#[derive(Clone, Debug, PartialEq, id_effect::Schema, serde::Serialize, serde::Deserialize)]
struct NewNote {
  title: String,
}

#[derive(Debug, PartialEq, rpc::RpcErrorUnion)]
enum NoteError {
  #[rpc(status = 422)]
  InvalidTitle { max: i64 },
}

/// The token the procedures expect; the host adds it to every request (`axum::Extension`).
#[derive(Clone)]
struct ExpectedToken(Arc<SecretString>);

/// Admits the expected token as the request's bearer token; anything else is a 401.
struct ServiceToken;

impl RouteGuard for ServiceToken {
  fn policy(&self) -> &str {
    "notes.service-token"
  }

  fn check<'a>(&'a self, parts: &'a Parts) -> GuardFuture<'a> {
    let presented = parts
      .headers
      .get(header::AUTHORIZATION)
      .and_then(|v| v.to_str().ok())
      .and_then(|v| v.strip_prefix("Bearer "));
    // No expected token installed: nobody gets in (fail closed). `SecretString` compares in
    // constant time.
    let admitted = match (parts.extensions.get::<ExpectedToken>(), presented) {
      (Some(ExpectedToken(expected)), Some(token)) => {
        **expected == SecretString::new(token.to_owned())
      }
      _ => false,
    };
    Box::pin(async move {
      if admitted { Ok(()) } else { Err(StatusCode::UNAUTHORIZED.into_response()) }
    })
  }
}

/// Notes for the page renderer.
#[rpc::service(version = 1)]
trait Notes {
  /// Every note, oldest first.
  #[query]
  #[guard(ServiceToken)]
  fn list(&self) -> Effect<Vec<Note>, Never, DynEnv>;

  /// Adds a note.
  #[mutation]
  #[guard(ServiceToken)]
  fn add(&self, note: NewNote) -> Effect<Note, NoteError, DynEnv>;
}

struct Store;

impl Notes for Store {
  fn list(&self) -> Effect<Vec<Note>, Never, DynEnv> {
    succeed(vec![Note { id: 1, title: "hello".into() }])
  }

  fn add(&self, note: NewNote) -> Effect<Note, NoteError, DynEnv> {
    if note.title.trim().is_empty() {
      return fail(NoteError::InvalidTitle { max: 120 });
    }
    succeed(Note { id: 2, title: note.title })
  }
}

// Every procedure carries the guard's policy in the contract.
for procedure in &NotesService::contract().procedures {
  assert_eq!(
    procedure.access,
    ProcedureAccess::Guarded { policies: vec!["notes.service-token".to_owned()] }
  );
}
# let _ = (Store, ExpectedToken(Arc::new(SecretString::new(String::new()))));
```

`#[rpc::service]` generates `NotesService` (it mounts the procedures under `POST /rpc` on a typed
router) and `NotesClient<T>`, the typed client over any transport. In the recipe, `Note` lives in
`src/app.rs` with serde derives for both builds and `id_effect::Schema` only on the server
(`#[cfg_attr(feature = "server", derive(id_effect::Schema))]`).


## The page

The components are plain Dioxus. `App` loads the notes with `use_server_future`: the server runs
the future while rendering and (with streaming off, dioxus-server's default) waits for it before
producing the HTML; Dioxus then serializes the value into the page's hydration data, so the
browser build picks it up instead of loading again. `use_server_future` is a hook, not a server
function: nothing is mounted for it, and the data still comes through id_effect RPC.

<!-- ignore: dioxus is not a book_snippets dependency (the recipe is outside the workspace) -->
```rust,ignore
#[component]
pub fn App() -> Element {
  let notes = use_server_future(load_notes)?;
  let view = match notes.cloned() {
    Some(Ok(notes)) => rsx! { NoteList { notes } },
    Some(Err(reason)) => rsx! { p { class: "error", role: "alert", "{reason}" } },
    None => rsx! { p { "Loading notes…" } },
  };
  rsx! {
    main {
      h1 { "Notes" }
      {view}
      Counter {}
    }
  }
}

/// Server: through the generated client the host provides as root context.
#[cfg(feature = "server")]
fn load_notes() -> impl Future<Output = Result<Vec<Note>, String>> + 'static {
  let api = try_consume_context::<crate::server::NotesApi>(); // read while the scope is current
  async move {
    match api {
      Some(api) => api.list().await,
      None => Err(NOTES_UNAVAILABLE.to_owned()),
    }
  }
}

/// Browser: never called while hydrating — the server's result is in the page.
#[cfg(not(feature = "server"))]
async fn load_notes() -> Result<Vec<Note>, String> {
  Err(NOTES_UNAVAILABLE.to_owned())
}
```

`Counter` is a button with a signal: the server renders "Clicked 0 times"; it counts only once
the wasm module has hydrated the page. The browser entry point hydrates `<div id="main">`:

<!-- ignore: wasm-bindgen and dioxus are not book_snippets dependencies -->
```rust,ignore
#[cfg(feature = "web")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn hydrate() {
  console_error_panic_hook::set_once();
  dioxus::web::launch::launch_cfg(app::App, dioxus::web::Config::new().hydrate(true));
}
```

## The host

The server side calls the RPC service through the generated client over HTTP, with the token as
`Authorization: Bearer`. The platform HTTP client keeps its SSRF guard, which refuses loopback
and private addresses; only the RPC host is allowlisted:

<!-- ignore: the recipe's NotesService lives in its own crate -->
```rust,ignore
let config = HttpClientConfig::default()
  .allow_hosts([rpc_host]) // only the RPC service's host, nothing else
  .with_timeout(RPC_TIMEOUT);
let transport = HttpTransport::new(
  RpcClient::new(base_url),
  HttpClientService::new(ReqwestHttpClient::from_config(&config)),
)
.with_bearer(token)?; // a SecretString; redacted in Debug
let client = NotesService::client(transport);
```

The page handler is an axum handler on a typed route. It renders `App` with dioxus-server's
`FullstackState` (the `NotesApi` as root context), then writes the document around the rendered
body. dioxus-server 0.7 writes two inline scripts — its streaming bootstrap and the hydration
data — with no way to give them a nonce, so `document()` stamps the request's `CspNonce` on every
`<script` start tag it rendered and adds the module script that loads the bundle. Untrusted text
cannot forge such a tag: Dioxus escapes `<` in text and attribute values (`&#60;`).

<!-- ignore: dioxus is not a book_snippets dependency -->
```rust,ignore
impl PageRenderer {
  pub fn new(api: NotesApi) -> Self {
    let config = ServeConfig::builder().context(api); // no dx-built public/index.html
    Self { state: FullstackState::new(config, App) }
  }

  pub async fn render(&self, nonce: CspNonce, request: Request) -> Response {
    let rendered = FullstackState::render_handler(State(self.state.clone()), request).await;
    // … buffer the body, then:
    // document(&html, nonce.as_str()) → our <head>, Dioxus's <body> content with the nonce on
    // every <script, and
    // <script type="module" nonce="…">import init, { hydrate } from "/pkg/dioxus_recipe.js"; …</script>
  }
}

pub fn routes(config: &RecipeConfig, store: NoteStore, api: NotesApi) -> Router<DynEnv> {
  let renderer = PageRenderer::new(api);
  let page = move |nonce: CspNonce, request: Request| {
    let renderer = renderer.clone();
    async move { renderer.render(nonce, request).await }
  };
  NotesService::mount(Router::new(), store)                  // POST /rpc, guarded procedures
    .route(public(Method::GET, "/", get(page)))              // the page
    .route(public(Method::GET, "/pkg/{*file}", get_service(serve_dir(&config.site_root))))
}
```

`public(..)` is `Endpoint::from_parts(RouteInfo::new(method, path), handler).public()`: every
route declares its access, and the typed router answers anything else with `404`. Dioxus's own
`serve_dioxus_application` is not used — it would mount an undeclared catch-all fallback and the
server-function routes.

## The security layer and the CSP

The application is the typed router plus `SecurityLayer::recommended`: CSRF on every unsafe
method, the security headers, and a nonce-based CSP. Two adjustments, neither of them a
`dangerous_*` opt-out:

- **`'wasm-unsafe-eval'`** in `script-src`: browsers refuse to compile WebAssembly under a CSP
  without it. It admits wasm compilation only — not JavaScript `eval`, not an inline script
  without the nonce.
- **`csrf_exempt_bearer()`**: the renderer's RPC calls carry a bearer token and no cookie, which a
  browser cannot send cross-site on its own. A call that carries a cookie is still checked.

```rust
use id_effect_axum::server::security::{ContentSecurityPolicy, CookieKey, CspNonce, SecurityLayer};

let policy = ContentSecurityPolicy::recommended().script_src(&["'wasm-unsafe-eval'"]);
let nonce = CspNonce::generate();
let header = policy.header_value_with_nonce(&nonce).expect("a valid policy");
let header = header.to_str().expect("ascii");
assert!(header.contains(&format!("script-src 'self' 'nonce-{nonce}' 'wasm-unsafe-eval'")));
assert!(header.contains("object-src 'none'"));
assert!(!header.contains("'unsafe-inline'"));

let security = SecurityLayer::recommended(CookieKey::generate())
  .csrf_exempt_bearer()
  .csp(policy)
  .expect("the policy validates");
# let _ = security;
```

The browser never holds the service token. Its own RPC call goes to a second service,
`NotesFeed` (`src/feed.rs`), whose one procedure is a `#[public]` read-only query returning what
the page already shows. The contract is compiled into both builds; the server registers both
services in one `RpcGroup` under the same `POST /rpc`, and the guarded `Notes` procedures stay
out of the browser's reach.

```rust,ignore
#[rpc::service(version = 1)]
pub trait NotesFeed {
  #[query]
  #[public]
  fn notes(&self) -> Effect<Vec<Note>, Never, DynEnv>;
}
```

"Refresh notes" calls it from the browser as an `Effect`: `hydrate` installs `id_effect_wasm`
(`id_effect_wasm::install()`), and the click runs the generated `NotesFeedClient` over
`HttpTransport` on `id_effect_platform_web`'s `FetchHttpClient` (`fetch`, SSRF guard kept, only
the page's host allowed) with `Runtime::run(..).await`. Because the call carries the session
cookie, the CSRF layer checks it: the page renders the session's token into
`<meta name="csrf-token">` (the `CsrfToken` extractor), and the client sends it as
`x-csrf-token` (`HttpTransport::with_header`). Writes from the browser would follow the same
shape on a session-authenticated procedure, never with the service token.

## Building without npm or `dx`

The browser half is the same crate built for `wasm32-unknown-unknown` with feature `web`, then
bound by `wasm-bindgen-cli` — whose version must equal the `wasm-bindgen` in `Cargo.lock`.
`scripts/build-site.sh` checks the version and runs both steps:

```bash
cd examples/recipes/dioxus-ssr
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.129 --locked
scripts/build-site.sh     # cargo rustc --lib --target wasm32-unknown-unknown --no-default-features --features web --crate-type cdylib
                          # wasm-bindgen --target web --out-dir target/site/pkg --out-name dioxus_recipe …
cargo run                 # http://localhost:3000
```

The output is `target/site/pkg/dioxus_recipe.js`, `dioxus_recipe_bg.wasm` and `snippets/` (the
inline JavaScript of dioxus-web and its interpreter). The `dx` CLI is not needed: the recipe
uses none of what only `dx` provides — no `asset!()`, no generated `index.html`, no hot reload,
no server functions. There is no npm, no `node_modules` and no bundler either. On a nightly
toolchain without the target's prebuilt std, `BUILD_STD=1 scripts/build-site.sh` builds std from
`rust-src`.

## Tests and CI

```bash
cargo nextest run --manifest-path examples/recipes/dioxus-ssr/Cargo.toml
```

- `dioxus_recipe_ssr_renders`: the page from a host on a loopback port — the notes from the RPC
  service, untrusted text escaped, the app pre-rendered for hydration, the hydration data and the
  module script in the page; the CSP nonce on every `<script>`, a fresh nonce per response, the
  security headers and the CSRF cookie; `/pkg/…` served with its media types, any undeclared path
  `404`; every route and procedure with an access decision and an empty posture registry.
- `dioxus_recipe_calls_rpc`: the generated `NotesClient` over HTTP — `list`, `add`, the typed
  `NoteError`; the page shows what the service now holds; a wrong token is `401` and no token
  `403` before any procedure runs; a renderer holding the wrong token renders "unavailable" and
  no data.
- `dioxus_recipe_serves_built_bundle`: the real bundle; required in CI
  (`DIOXUS_RECIPE_REQUIRE_SITE=1`), skipped locally when it has not been built.
- `dioxus_recipe_browser_calls_feed`: the browser's call, natively — the page's CSRF token and
  cookie admit `NotesFeed.notes`; without the token it is `403`; `Notes.list` with them is still
  `401` (no service token).
- `dioxus_recipe_hydrates_in_browser`: headless Chromium under the real CSP — the counter counts
  once hydrated, the notes survive hydration, and "Refresh notes" brings a note added after the
  page loaded, through the browser's own `fetch` RPC call on `id_effect_wasm`; required in CI
  (`ID_EFFECT_REQUIRE_BROWSER=1`).

The CI job `recipe-dioxus` installs the pinned toolchain with the wasm target and
`wasm-bindgen-cli`, checks that the recipe's `Cargo.lock` still matches the workspace crates,
checks formatting and clippy for both builds, builds the bundle and runs the tests in Chrome. It
joins `ci-pass` once it has been green twice.

This recipe is not counted toward the `web.ui` row of the scorecard (check #7, a framework
integration): it is outside the published crates.
