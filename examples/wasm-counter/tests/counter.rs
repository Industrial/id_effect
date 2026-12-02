//! The counter runs in a real browser: mount it, click, read the DOM.
#![cfg(target_arch = "wasm32")]

use std::time::Duration;

use wasm_bindgen::JsCast;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use web_sys::HtmlElement;

wasm_bindgen_test_configure!(run_in_browser);

fn by_id(id: &str) -> HtmlElement {
  web_sys::window()
    .unwrap()
    .document()
    .unwrap()
    .get_element_by_id(id)
    .unwrap_or_else(|| panic!("no #{id}"))
    .dyn_into()
    .unwrap()
}

#[wasm_bindgen_test]
async fn clicks_count_through_effects() {
  wasm_counter::run().unwrap();
  let (button, count) = (
    by_id(wasm_counter::BUTTON_ID),
    by_id(wasm_counter::COUNT_ID),
  );
  assert_eq!(count.text_content().as_deref(), Some("0"));
  button.click();
  gloo_timers::future::sleep(Duration::from_millis(100)).await;
  assert_eq!(count.text_content().as_deref(), Some("1"));
  button.click();
  button.click();
  gloo_timers::future::sleep(Duration::from_millis(100)).await;
  assert_eq!(count.text_content().as_deref(), Some("3"));
}
