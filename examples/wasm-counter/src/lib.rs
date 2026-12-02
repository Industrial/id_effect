//! A counter in the browser on [`id_effect_wasm`], with plain `web-sys` (no framework).
//!
//! [`run`] installs the browser runtime and mounts a button and a count into `<body>`. Every
//! click runs an [`Effect`]: a short delay on the executor's timer (`setTimeout`), then the
//! increment, then the DOM update with the new count. See `README.md` for building and serving
//! it.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use id_effect::{Effect, Exit, Never, Runtime, sleep, sync};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Element, HtmlElement};

/// The id of the button that increments.
pub const BUTTON_ID: &str = "increment";
/// The id of the element that shows the count.
pub const COUNT_ID: &str = "count";

/// One click: wait 10 ms on the executor's clock, then count it.
pub fn increment(count: Arc<AtomicU32>) -> Effect<u32, Never> {
  sleep(Duration::from_millis(10))
    .flat_map(move |()| sync(move || count.fetch_add(1, Ordering::SeqCst) + 1))
}

/// Installs the browser runtime (once) and mounts the counter into `<body>`.
///
/// # Errors
///
/// When there is no document or `<body>`, or the DOM refuses an element.
#[wasm_bindgen]
pub fn run() -> Result<(), JsValue> {
  // Already installed (a second `run`) is fine: the same executor is in place.
  let _ = id_effect_wasm::install();
  let document = web_sys::window()
    .and_then(|w| w.document())
    .ok_or_else(|| JsValue::from_str("no document"))?;
  let body = document
    .body()
    .ok_or_else(|| JsValue::from_str("no <body>"))?;

  let count_el = document.create_element("span")?;
  count_el.set_id(COUNT_ID);
  count_el.set_text_content(Some("0"));
  let button: HtmlElement = document.create_element("button")?.dyn_into()?;
  button.set_id(BUTTON_ID);
  button.set_text_content(Some("+1"));

  let count = Arc::new(AtomicU32::new(0));
  let on_click = Closure::<dyn FnMut()>::new({
    let count_el = count_el.clone();
    move || {
      let (count, count_el) = (Arc::clone(&count), count_el.clone());
      wasm_bindgen_futures::spawn_local(async move {
        if let Exit::Success(n) = Runtime::global().run(increment(count)).await {
          render(&count_el, n);
        }
      });
    }
  });
  button.set_onclick(Some(on_click.as_ref().unchecked_ref()));
  // The handler lives as long as the page.
  on_click.forget();

  body.append_child(&button)?;
  body.append_child(&count_el)?;
  Ok(())
}

fn render(el: &Element, n: u32) {
  el.set_text_content(Some(&n.to_string()));
}
