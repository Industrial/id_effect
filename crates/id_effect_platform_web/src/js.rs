//! The JavaScript global scope (a window or a worker) and JS error messages.

use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Crypto, Request, Window, WorkerGlobalScope};

/// The global scope: a page's `window` or a worker's `self`.
pub(crate) enum Global {
  Window(Window),
  Worker(WorkerGlobalScope),
}

impl Global {
  /// The current global scope, or an error outside a window and a worker.
  pub(crate) fn get() -> Result<Self, String> {
    let global = js_sys::global();
    if let Some(window) = global.dyn_ref::<Window>() {
      return Ok(Self::Window(window.clone()));
    }
    if let Some(worker) = global.dyn_ref::<WorkerGlobalScope>() {
      return Ok(Self::Worker(worker.clone()));
    }
    Err("no window or worker global scope (not running in a browser)".into())
  }

  /// `fetch(request)`.
  pub(crate) fn fetch(&self, request: &Request) -> js_sys::Promise {
    match self {
      Self::Window(w) => w.fetch_with_request(request),
      Self::Worker(w) => w.fetch_with_request(request),
    }
  }

  /// The global `crypto`.
  pub(crate) fn crypto(&self) -> Result<Crypto, JsValue> {
    match self {
      Self::Window(w) => w.crypto(),
      Self::Worker(w) => w.crypto(),
    }
  }

  /// `location.href`, the base a relative URL is resolved against.
  pub(crate) fn location_href(&self) -> Option<String> {
    let location = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("location")).ok()?;
    js_sys::Reflect::get(&location, &JsValue::from_str("href"))
      .ok()?
      .as_string()
  }
}

/// A thrown JS value as text: `name: message` for an `Error` or a `DOMException`, else its
/// string form.
pub(crate) fn message(value: &JsValue) -> String {
  let field = |key: &str| {
    js_sys::Reflect::get(value, &JsValue::from_str(key))
      .ok()
      .and_then(|v| v.as_string())
      .filter(|s| !s.is_empty())
  };
  match (field("name"), field("message")) {
    (Some(name), Some(msg)) => format!("{name}: {msg}"),
    (None, Some(msg)) => msg,
    (Some(name), None) => name,
    (None, None) => value.as_string().unwrap_or_else(|| format!("{value:?}")),
  }
}

// What a thrown value can be: browser APIs throw `Error`s and `DOMException`s, but a JS value of
// any shape can reach `message` through a rejected promise.
#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
  use super::*;
  use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

  wasm_bindgen_test_configure!(run_in_browser);

  fn object(pairs: &[(&str, &str)]) -> JsValue {
    let obj = js_sys::Object::new();
    for (k, v) in pairs {
      js_sys::Reflect::set(&obj, &JsValue::from_str(k), &JsValue::from_str(v)).unwrap();
    }
    obj.into()
  }

  #[wasm_bindgen_test]
  fn errors_read_as_name_and_message() {
    let err = js_sys::TypeError::new("Failed to fetch");
    assert_eq!(message(&err.into()), "TypeError: Failed to fetch");
    assert_eq!(
      message(&object(&[("name", ""), ("message", "only a message")])),
      "only a message"
    );
    assert_eq!(message(&object(&[("name", "AbortError")])), "AbortError");
  }

  #[wasm_bindgen_test]
  fn other_values_read_as_their_string_or_debug_form() {
    assert_eq!(message(&JsValue::from_str("thrown text")), "thrown text");
    let shown = message(&JsValue::from_f64(42.0));
    assert!(shown.contains("42"), "{shown}");
  }

  #[wasm_bindgen_test]
  fn the_global_scope_of_a_page_is_its_window() {
    assert!(matches!(Global::get(), Ok(Global::Window(_))));
    let href = Global::get()
      .unwrap()
      .location_href()
      .expect("a page has a location");
    assert!(href.starts_with("http://"), "{href}");
  }
}
