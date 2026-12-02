# wasm-counter

A counter in the browser on `id_effect_wasm`, with plain `web-sys` and no framework. Every click
runs an `Effect` on the browser executor: a 10 ms delay on `setTimeout`, then the increment, then
the DOM update.

## Run it

Inside `devenv shell`, which supplies `wasm-bindgen` at the locked version:

```sh
cargo build -p wasm_counter --target wasm32-unknown-unknown --release
wasm-bindgen --target web --out-dir examples/wasm-counter/pkg \
  target/wasm32-unknown-unknown/release/wasm_counter.wasm
python3 -m http.server -d examples/wasm-counter 8080   # then open http://localhost:8080
```

## Test it in a browser

```sh
CHROMEDRIVER=chromedriver cargo test -p wasm_counter --target wasm32-unknown-unknown
GECKODRIVER=geckodriver  cargo test -p wasm_counter --target wasm32-unknown-unknown
```

`tests/counter.rs` mounts the counter in headless Chromium or Firefox, clicks the button and reads
the count from the DOM.
