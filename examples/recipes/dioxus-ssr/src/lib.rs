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
//! - **`web`** (`wasm32-unknown-unknown`, the browser): [`hydrate`] attaches the same
//!   [`app::App`] to the server-rendered HTML; the data arrives in the page's hydration data, so
//!   the browser makes no RPC call of its own.
//!
//! See `README.md` for the build (no npm and no `dx`: `cargo` + `wasm-bindgen-cli`) and the book
//! chapter "Dioxus recipe" (part 6) for the walk-through.

#![deny(missing_docs)]

pub mod app;
#[cfg(feature = "server")]
pub mod rpc;
#[cfg(feature = "server")]
pub mod server;

/// The browser entry point: hydrate the server-rendered `<div id="main">` with [`app::App`]. The
/// page's nonce'd module script calls it once the wasm module is loaded.
#[cfg(feature = "web")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn hydrate() {
  console_error_panic_hook::set_once();
  dioxus::web::launch::launch_cfg(app::App, dioxus::web::Config::new().hydrate(true));
}
