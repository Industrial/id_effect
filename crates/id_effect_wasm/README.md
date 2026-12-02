# id_effect_wasm

The browser executor for [`id_effect`](https://github.com/Industrial/id_effect) (ADR 0017).
`WasmExecutor` runs fibers on the JavaScript event loop (`wasm_bindgen_futures::spawn_local`),
sleeps on `setTimeout`, and reads `performance.now()` for the clock.

```rust,no_run
use std::time::Duration;
use id_effect::{Effect, Exit, Never, Runtime, sleep};

id_effect_wasm::install().expect("installed once");
wasm_bindgen_futures::spawn_local(async {
  let eff: Effect<u32, Never> = sleep(Duration::from_millis(10)).map(|()| 42);
  assert_eq!(Runtime::global().run(eff).await, Exit::Success(42));
});
```

A browser thread cannot park, so `Effect::block_on` only settles effects that need no fiber. For
anything else it returns a `BlockOnUnsupported` defect; `.await` `Runtime::run` instead.

The executor-agnostic conformance suite (`id_effect::testing::conformance`) checks interruption,
finalizers, `race` and `timeout`. It runs here in headless Chromium and Firefox, and on native
under tokio:

```sh
CHROMEDRIVER=chromedriver cargo test -p id_effect_wasm --target wasm32-unknown-unknown
GECKODRIVER=geckodriver  cargo test -p id_effect_wasm --target wasm32-unknown-unknown
```

`examples/wasm-counter` (at the repository root) is a complete page built on it.
