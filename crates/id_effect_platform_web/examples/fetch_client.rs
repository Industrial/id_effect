//! Builds the browser clients and shows what the guarded fetch client refuses before any request
//! is made. In a page, provide `provide_fetch_http_client()` and `.await` the effect on the
//! `id_effect_wasm` runtime; see the crate README.
//!
//! On native this only constructs the clients and checks URLs: `fetch` and `crypto` need a
//! browser.

use id_effect_platform_web::FetchHttpClient;

fn main() {
  let client = FetchHttpClient::new();
  let policy = client.policy().expect("a guarded client has a policy");
  for url in [
    "https://api.example.com/v1/items",
    "http://169.254.169.254/latest/meta-data/",
    "data:text/plain,hi",
  ] {
    match policy.check_url(url) {
      Ok(()) => println!("would fetch: {url}"),
      Err(blocked) => println!("refused: {url}: {blocked}"),
    }
  }
  println!("{client:?}");
}
