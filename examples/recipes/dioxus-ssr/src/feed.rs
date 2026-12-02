//! The `NotesFeed` RPC service: the notes, read-only, for the browser. Compiled in both builds:
//! the server implements it (`rpc::NoteStore`) and mounts it next to the guarded `Notes`
//! procedures; the browser calls it through the generated [`NotesFeedClient`].
//!
//! The procedure is `#[public]`: it returns what the page already shows to anyone. Writes stay
//! in the `Notes` service, behind the service token the browser never has.
//!
//! **In the browser** (`fetch_notes`, feature `web`): the generated client runs over
//! `HttpTransport` (a `POST /rpc` with `x-rpc: 1`) on `id_effect_platform_web`'s
//! `FetchHttpClient`, as an `Effect` on the `id_effect_wasm` runtime that `hydrate` installs.
//! The page is behind `SecurityLayer::recommended`, so the call carries the page's CSRF token
//! (the [`CSRF_META`] tag the server renders) in [`CSRF_HEADER`]; the browser sends the
//! session's CSRF cookie with it (a same-origin `fetch`). The fetch client's SSRF guard is kept
//! and allows only the page's own host.

use id_effect::{DynEnv, Effect, Never};
use id_effect_rpc as rpc;

use crate::app::Note;

/// The `<meta name="…">` the page carries its CSRF token in.
pub const CSRF_META: &str = "csrf-token";

/// The header the browser echoes the CSRF token in (`id_effect_axum`'s `CSRF_HEADER`).
pub const CSRF_HEADER: &str = "x-csrf-token";

/// The notes, read-only, for anyone the page is served to.
#[rpc::service(version = 1)]
pub trait NotesFeed {
  /// Every note, oldest first: the list the page renders.
  #[query]
  #[public]
  fn notes(&self) -> Effect<Vec<Note>, Never, DynEnv>;
}

#[cfg(feature = "web")]
mod browser {
  use std::sync::Arc;

  use id_effect::{Cause, Exit, HNil, Runtime};
  use id_effect_platform_web::FetchHttpClient;
  use id_effect_platform_web::http::{HttpClientService, SsrfPolicy};
  use id_effect_rpc::RpcClient;
  use id_effect_rpc::service::HttpTransport;

  use super::{CSRF_HEADER, CSRF_META, NotesFeedClient, NotesFeedService};
  use crate::app::{NOTES_UNAVAILABLE, NotesView};

  /// The generated client for this page: its own origin, the fetch client allowed to reach
  /// only the page's host, and the page's CSRF token on every call.
  fn client() -> Result<NotesFeedClient<HttpTransport>, String> {
    let window = web_sys::window().ok_or("no window")?;
    let location = window.location();
    let origin = location.origin().map_err(|_| "no page origin")?;
    let host = location.hostname().map_err(|_| "no page host")?;
    let token = window
      .document()
      .and_then(|doc| {
        doc
          .query_selector(&format!("meta[name=\"{CSRF_META}\"]"))
          .ok()
          .flatten()
      })
      .and_then(|meta| meta.get_attribute("content"))
      .ok_or("no CSRF token in the page")?;
    let http = HttpClientService(Arc::new(FetchHttpClient::with_policy(
      SsrfPolicy::new().allow_hosts([host]),
    )));
    let transport = HttpTransport::new(RpcClient::new(origin), http)
      .with_header(CSRF_HEADER, token)
      .map_err(|e| e.to_string())?;
    Ok(NotesFeedService::client(transport))
  }

  /// `NotesFeed.notes`, called from the browser: the generated client's `Effect`, run on the
  /// installed `id_effect_wasm` runtime. A failure is logged to the console and shown as
  /// [`NOTES_UNAVAILABLE`].
  pub async fn fetch_notes() -> NotesView {
    let unavailable = |reason: String| {
      web_sys::console::warn_1(&format!("dioxus_recipe: NotesFeed.notes failed: {reason}").into());
      NOTES_UNAVAILABLE.to_owned()
    };
    let client = client().map_err(unavailable)?;
    let runtime = Runtime::try_global().map_err(|e| unavailable(e.to_string()))?;
    match runtime.run(client.notes::<HNil>()).await {
      Exit::Success(notes) => Ok(notes),
      Exit::Failure(Cause::Fail(e)) => Err(unavailable(format!("{e:?}"))),
      Exit::Failure(cause) => Err(unavailable(format!("{cause:?}"))),
    }
  }
}

#[cfg(feature = "web")]
pub use browser::fetch_notes;
