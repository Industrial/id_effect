//! The host: one `id_effect_axum::route::Router` serving
//!
//! - `GET /` — the Dioxus page, server-rendered by dioxus-server's renderer (**public**);
//! - `GET /pkg/{*file}` — the wasm bundle the page's module script loads (**public**);
//! - `GET /recipe.css` — the stylesheet (**public**);
//! - `POST /rpc` — the [`Notes`](crate::rpc::Notes) procedures (**guarded** by
//!   [`ServiceToken`](crate::rpc::ServiceToken)) and the read-only
//!   [`NotesFeed`](crate::feed::NotesFeed) procedure the browser calls (**public**);
//!
//! behind `SecurityLayer::recommended`: CSRF on every unsafe method (the page's server-side RPC
//! calls carry a bearer token and no cookie, so `csrf_exempt_bearer` lets exactly those through;
//! the browser's calls echo the page's CSRF token, rendered into a `<meta>` tag), the
//! recommended security headers, and a nonce CSP whose nonce is on every script of the page.
//! Anything else is a `404` (the typed router's deny-by-default layer). No `dangerous_*` opt-out
//! is taken, and no Dioxus server function is registered: `serve_dioxus_application` (which
//! would add a catch-all fallback and the server-function routes) is deliberately not used.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, get_service};
use axum::{Extension, Router as AxumRouter};
use dioxus::server::{FullstackState, ServeConfig};
use id_effect::{DynEnv, HNil};
use id_effect_axum::route::{Endpoint, Public, RouteInfo, Router};
use id_effect_axum::server::security::{
  ContentSecurityPolicy, CookieKey, CspNonce, CsrfToken, SecurityError, SecurityLayer,
};
use id_effect_axum::{ConnectionLimits, run_with_env, serve_dir, serve_listener};
use id_effect_config::SecretString;
use id_effect_platform::http::{HttpClientConfig, HttpClientService, ReqwestHttpClient};
use id_effect_rpc::service::{HttpHeaderError, HttpTransport};
use id_effect_rpc::{RpcClient, RpcGroup, RpcServer};

use crate::app::{App, NOTES_UNAVAILABLE, NotesView};
use crate::feed::{CSRF_META, NotesFeedService};
use crate::rpc::{ExpectedToken, NoteStore, NotesClient, NotesService};

/// The wasm-bindgen output name: `/pkg/dioxus_recipe.js` and `/pkg/dioxus_recipe_bg.wasm`.
pub const OUTPUT_NAME: &str = "dioxus_recipe";

/// The directory under the site root holding the wasm bundle (`/pkg/…`).
pub const PKG_DIR: &str = "pkg";

/// Where the stylesheet is served.
pub const STYLESHEET_PATH: &str = "/recipe.css";

/// The page title.
pub const TITLE: &str = "Notes — id_effect + Dioxus";

/// The stylesheet (a file in the crate, served from memory).
const STYLESHEET: &str = include_str!("../assets/recipe.css");

/// How long one server-side RPC call may take before the page renders without its data.
pub const RPC_TIMEOUT: Duration = Duration::from_secs(5);

/// The largest page the renderer may produce (the whole document is buffered to stamp nonces).
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;

/// What the host needs.
#[derive(Clone, Debug)]
pub struct RecipeConfig {
  /// The directory holding `pkg/` (`scripts/build-site.sh` writes `target/site/pkg`).
  pub site_root: PathBuf,
  /// The token the `Notes` procedures expect, and that the page renderer sends.
  pub service_token: SecretString,
  /// Where the page renderer reaches the `Notes` service: this host (`http://127.0.0.1:<port>`)
  /// in the recipe; a separate backend works the same way.
  pub rpc_url: String,
}

/// Why the host could not be built.
#[derive(Debug)]
pub enum RecipeError {
  /// The RPC URL is not an absolute `http(s)` URL with a host.
  InvalidRpcUrl(String),
  /// The service token is not a valid header value.
  InvalidToken(HttpHeaderError),
  /// The CSP did not validate.
  Security(SecurityError),
}

impl std::fmt::Display for RecipeError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::InvalidRpcUrl(url) => write!(f, "invalid RPC URL {url:?}"),
      Self::InvalidToken(e) => write!(f, "invalid service token: {e}"),
      Self::Security(e) => write!(f, "security configuration: {e}"),
    }
  }
}

impl std::error::Error for RecipeError {}

/// The `Notes` client the page renders with: the generated [`NotesClient`] over HTTP, carrying
/// the service token as `Authorization: Bearer`. Provided to Dioxus as root context.
#[derive(Clone, Debug)]
pub struct NotesApi {
  client: Arc<NotesClient<HttpTransport>>,
}

impl NotesApi {
  /// A client of the service at `base_url` (its `/rpc` endpoint) sending `token`.
  ///
  /// The platform HTTP client's SSRF guard refuses loopback and private addresses; the RPC
  /// host — and only it — is allowlisted (`allow_hosts`), so the renderer can reach a service on
  /// the same machine without opening the guard for anything else.
  pub fn connect(base_url: &str, token: SecretString) -> Result<Self, RecipeError> {
    let host = rpc_host(base_url)?;
    let config = HttpClientConfig::default()
      .allow_hosts([host])
      .with_timeout(RPC_TIMEOUT);
    let transport = HttpTransport::new(
      RpcClient::new(base_url),
      HttpClientService::new(ReqwestHttpClient::from_config(&config)),
    )
    .with_bearer(token)
    .map_err(RecipeError::InvalidToken)?;
    Ok(Self {
      client: Arc::new(NotesService::client(transport)),
    })
  }

  /// The generated client itself.
  pub fn client(&self) -> &NotesClient<HttpTransport> {
    &self.client
  }

  /// `Notes.list`, for the page: the notes, or [`NOTES_UNAVAILABLE`] (the cause goes to stderr,
  /// never into the HTML).
  pub async fn list(&self) -> NotesView {
    let client = Arc::clone(&self.client);
    run_with_env(HNil, move |_| client.list::<HNil>())
      .await
      .into_result()
      .map_err(|cause| {
        eprintln!("dioxus_recipe: Notes.list failed: {cause:?}");
        NOTES_UNAVAILABLE.to_owned()
      })
  }
}

/// The host part of `url`, for the SSRF allowlist.
fn rpc_host(url: &str) -> Result<String, RecipeError> {
  let invalid = || RecipeError::InvalidRpcUrl(url.to_owned());
  let uri: Uri = url.parse().map_err(|_| invalid())?;
  match uri.scheme_str() {
    Some("http" | "https") => {}
    _ => return Err(invalid()),
  }
  uri.host().map(str::to_owned).ok_or_else(invalid)
}

/// The CSP: [`ContentSecurityPolicy::recommended`] (`script-src 'self' 'nonce-…'`,
/// `default-src 'self'`, `object-src 'none'`, …) plus `'wasm-unsafe-eval'`, which browsers
/// require before they compile WebAssembly under a CSP. It admits wasm compilation only — not
/// `eval` of JavaScript, not inline scripts without the nonce.
pub fn content_security_policy() -> ContentSecurityPolicy {
  ContentSecurityPolicy::recommended().script_src(&["'wasm-unsafe-eval'"])
}

/// The Dioxus renderer of the page: dioxus-server's SSR pool for [`App`], with the [`NotesApi`]
/// as root context. Streaming stays off (the default), so every `use_server_future` resolves
/// before the HTML is produced.
#[derive(Clone)]
pub struct PageRenderer {
  state: FullstackState,
}

impl PageRenderer {
  /// A renderer whose pages load their notes through `api`.
  pub fn new(api: NotesApi) -> Self {
    // `ServeConfig::new()` would look for a `dx`-built `public/index.html`; the recipe writes
    // its own document around the rendered body instead ([`document`]).
    let config = ServeConfig::builder().context(api);
    Self {
      state: FullstackState::new(config, App),
    }
  }

  /// Render the page for `request` and wrap it in the document, every script carrying `nonce`
  /// and the session's `csrf` token in the page for the browser's own RPC calls.
  pub async fn render(&self, nonce: CspNonce, csrf: CsrfToken, request: Request) -> Response {
    let rendered = FullstackState::render_handler(State(self.state.clone()), request).await;
    let (parts, body) = rendered.into_parts();
    let html = match axum::body::to_bytes(body, MAX_PAGE_BYTES).await {
      Ok(bytes) if parts.status.is_success() => String::from_utf8(bytes.to_vec()).ok(),
      _ => None,
    };
    match html.and_then(|html| document(&html, nonce.as_str(), csrf.as_str())) {
      Some(page) => (
        [(
          header::CONTENT_TYPE,
          HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        page,
      )
        .into_response(),
      None => {
        eprintln!("dioxus_recipe: the page did not render ({})", parts.status);
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
      }
    }
  }
}

/// The HTML document around what Dioxus rendered: our `<head>` (title, stylesheet, the CSRF
/// token as `<meta name="csrf-token">`, which the browser echoes on its `NotesFeed` calls) and
/// the rendered `<body>` content — `<div id="main">` with the pre-rendered app, the hydration data
/// script and Dioxus's streaming bootstrap — followed by the module script that loads
/// `/pkg/dioxus_recipe.js` and its wasm and calls [`crate::hydrate`].
///
/// dioxus-server 0.7 writes its two inline scripts without a nonce attribute and has no hook to
/// add one, so every `<script` start tag of the rendered fragment gets this response's nonce.
/// Untrusted text cannot forge such a tag: Dioxus escapes `<` in text and attribute values.
/// `csrf_token` is the masked token (base64url, so it needs no escaping in the attribute).
/// `None` when `rendered` is not a whole document.
pub fn document(rendered: &str, nonce: &str, csrf_token: &str) -> Option<String> {
  let head = between(rendered, "<head>", "</head>")?;
  let body = between(rendered, "<body>", "</body>")?;
  let nonce_attr = format!(" nonce=\"{nonce}\"");
  let stamp = |fragment: &str| fragment.replace("<script", &format!("<script{nonce_attr}"));
  Some(format!(
    "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n\
     <meta charset=\"utf-8\" />\n\
     <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" />\n\
     <meta name=\"{CSRF_META}\" content=\"{csrf_token}\" />\n\
     <title>{TITLE}</title>\n\
     <link rel=\"stylesheet\" href=\"{STYLESHEET_PATH}\" />\n\
     {head}\n</head>\n<body>\n{body}\n\
     <script type=\"module\"{nonce_attr}>import init, {{ hydrate }} from \"/{PKG_DIR}/{OUTPUT_NAME}.js\"; \
     await init({{ module_or_path: \"/{PKG_DIR}/{OUTPUT_NAME}_bg.wasm\" }}); hydrate();</script>\n\
     </body>\n</html>\n",
    head = stamp(head.trim()),
    body = stamp(body.trim()),
  ))
}

/// The text between the first `open` and the last `close` of `html`.
fn between<'a>(html: &'a str, open: &str, close: &str) -> Option<&'a str> {
  let start = html.find(open)? + open.len();
  let end = html.rfind(close)?;
  (start <= end).then(|| &html[start..end])
}

/// The typed routes (before the security layer): pages and assets public, the `Notes`
/// procedures guarded, the read-only `NotesFeed` procedure public. Exposed so tests can read its
/// access report.
pub fn routes(config: &RecipeConfig, store: NoteStore, api: NotesApi) -> Router<DynEnv> {
  let renderer = PageRenderer::new(api);
  let page = move |nonce: CspNonce, csrf: CsrfToken, request: Request| {
    let renderer = renderer.clone();
    async move { renderer.render(nonce, csrf, request).await }
  };
  // Both services in one group, served under one `POST /rpc`.
  let mut group = RpcGroup::new();
  NotesService::register(&mut group, store.clone());
  NotesFeedService::register(&mut group, store);
  RpcServer::new(group)
    .mount(Router::new())
    .route(public(Method::GET, "/", get(page)))
    .route(public(
      Method::GET,
      "/pkg/{*file}",
      get_service(serve_dir(&config.site_root)),
    ))
    .route(public(Method::GET, STYLESHEET_PATH, get(stylesheet)))
}

/// The whole application: [`routes`] with the expected service token and the secure stack.
pub fn app(config: &RecipeConfig, store: NoteStore) -> Result<AxumRouter, RecipeError> {
  let api = NotesApi::connect(&config.rpc_url, config.service_token.clone())?;
  let security = SecurityLayer::recommended(CookieKey::generate())
    // The renderer's RPC calls: bearer token, no cookie (a browser cannot forge those).
    .csrf_exempt_bearer()
    .csp(content_security_policy())
    .map_err(RecipeError::Security)?;
  Ok(
    routes(config, store, api)
      .with_state(DynEnv::new())
      .into_axum()
      .layer(Extension(ExpectedToken::new(config.service_token.clone())))
      .layer(security),
  )
}

/// Serve [`app`] on `listener` until `shutdown` resolves.
pub async fn serve(
  listener: tokio::net::TcpListener,
  config: RecipeConfig,
  store: NoteStore,
  shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
  let app = app(&config, store).map_err(std::io::Error::other)?;
  serve_listener(listener, app, ConnectionLimits::new(), shutdown).await
}

/// `http://<addr>`: the RPC URL of a host listening on `addr`.
pub fn local_url(addr: SocketAddr) -> String {
  format!("http://{addr}")
}

/// A typed endpoint anyone may call, from a plain method router.
fn public(
  method: Method,
  path: &str,
  handler: axum::routing::MethodRouter<DynEnv>,
) -> Endpoint<DynEnv, Public> {
  Endpoint::from_parts(RouteInfo::new(method, path), handler).public()
}

async fn stylesheet() -> Response {
  (
    [
      (
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/css; charset=utf-8"),
      ),
      (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
    ],
    STYLESHEET,
  )
    .into_response()
}

/// A random service token (256 bits, hex) for a host configured without one.
pub fn generate_service_token() -> SecretString {
  use rand::RngCore;
  let mut bytes = [0u8; 32];
  rand::rng().fill_bytes(&mut bytes);
  SecretString::new(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
