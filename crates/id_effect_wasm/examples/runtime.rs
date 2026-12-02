//! Builds the browser runtime and names its executor. In a page, call `id_effect_wasm::install()`
//! instead and `.await` `Runtime::global().run(..)`; see `examples/wasm-counter` at the
//! repository root for a complete page.
//!
//! On native this only constructs the runtime: the executor needs a JavaScript event loop to run
//! fibers.

fn main() {
  let rt = id_effect_wasm::runtime();
  println!("id_effect runtime on {:?}", id_effect_wasm::WasmExecutor);
  drop(rt);
}
