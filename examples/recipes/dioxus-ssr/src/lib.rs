//! Recipe: [Dioxus](https://dioxuslabs.com) server-side rendering with hydration on the
//! id_effect axum host, calling an id_effect RPC service through its generated Rust client.
//!
//! One crate, two builds:
//!
//! - **`server`** (default): [`server`] mounts the Dioxus page and the wasm bundle as public
//!   typed routes and the [`rpc::Notes`] service as guarded procedures on one
//!   `id_effect_axum::route::Router`, behind `SecurityLayer::recommended` (CSRF, a nonce CSP,
//!   the security headers). While rendering, the page loads its data through
//!   [`rpc::NotesClient`] — the client `#[rpc::service]` generated — with a service token the
//!   browser never sees.
//! - **`web`** (`wasm32-unknown-unknown`, the browser): `hydrate` installs the `id_effect_wasm`
//!   runtime and attaches the same [`app::App`] to the server-rendered HTML. The first data
//!   arrives in the page's hydration data; "Refresh notes" reloads it from the browser through
//!   [`feed::NotesFeedClient`] (the public, read-only [`feed::NotesFeed`] service) over `fetch`,
//!   as an `Effect` run by `id_effect_wasm`.
//!
//! See `README.md` for the build (no npm and no `dx`: `cargo` + `wasm-bindgen-cli`) and the book
//! chapter "Dioxus recipe" (part 6) for the walk-through.

#![deny(missing_docs)]

pub mod app;
pub mod feed;
#[cfg(feature = "server")]
pub mod rpc;
#[cfg(feature = "server")]
pub mod server;

/// The browser entry point: install the `id_effect_wasm` runtime (the page's effects run on it)
/// and hydrate the server-rendered `<div id="main">` with [`app::App`]. The page's nonce'd module
/// script calls it once the wasm module is loaded.
#[cfg(feature = "web")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn hydrate() {
  console_error_panic_hook::set_once();
  // Called once per page; a second call keeps the runtime already installed.
  let _ = id_effect_wasm::install();
  dioxus::web::launch::launch_cfg(app::App, dioxus::web::Config::new().hydrate(true));
}
