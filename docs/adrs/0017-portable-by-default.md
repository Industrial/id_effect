# ADR 0017 — Portable by default

## Status

**Accepted** by the owner 2026-11-20 (proposed the same day). Q1 revised on 2026-11-21 to a
native-only `tokio` feature with no rename (§1). Q3, Q4 and Q5 as defaulted. **Q2 overturned: 0.13.1
is published to crates.io**, so §7's warning goes at the top of the 0.13.1 CHANGELOG entry and of
`docs/MIGRATING-0.13.1.md`. Release 0.13.1 "Portable", leaf `e1-adr-portable`
(`.maestro/specs/releases/0.13.1/e1-adr-portable.md`). The release is the id_effect half of the
heimdall-platform mission, where it was planned as 0.15.0; the owner renamed it to 0.13.1 on
2026-11-20. The number 0017 skips 0016, which `release/0.14.0` (ADR 0016, sweep and promote) already
uses.

Owner decisions already taken, and not re-asked here:
- the wasm-first restructure (heimdall D1): portable by default, with code that cannot run in a
  browser moved into its own crates marked `native`;
- the release number (0.13.1, although breaking);
- no JavaScript toolchain in the repository (L12).

The open questions are at the end, with the owner's answers.

## Context

The audit (leaf e0, `docs/PORTABILITY.md`, `scripts/portability-audit.sh`) checks every workspace
member on `wasm32-unknown-unknown --no-default-features`. At v0.13.0, 4 of 42 compile, and nothing
that depends on the kernel does. In order of reach:

1. `id_effect` requires `tokio` with `rt-multi-thread`, which tokio rejects on wasm. The tokio code
   is three files (`runtime/tokio.rs`, `runtime/runtime.rs`, `runtime/mod.rs`, 18 references).
2. `Runtime::global()` (`runtime/runtime.rs:199`) lazily starts that tokio runtime, and
   `Effect::block_on` (`kernel/edge.rs:20`) is `Runtime::global().block_on(self)`.
3. 33 of the 34 satellites depend on `id_effect` with default features, so they all pull
   `compute` (rayon, sysinfo).
4. Time and OS calls that panic or fail to link on wasm32-unknown-unknown:
   - `std::time::Instant` in 21 kernel files outside `compute/`;
   - `SystemTime::now()` in `random.rs:148`;
   - `std::thread::spawn` in `kernel/bind.rs:439,485`;
   - direct rayon calls in `schema/order.rs` and `streaming/stream.rs`.
5. Three randomness sources need wasm opt-ins: getrandom 0.2 (feature `js`), getrandom 0.3 (cfg
   `getrandom_backend="wasm_js"`) and uuid (feature `js`).

### Blast radius

`roam_impact` was the planned tool, but the roam index was 104 days stale and `roam index` did not
finish within 10 minutes on the loaded build machine. These counts come from a textual scan of
`crates/` and `examples/` at `release/0.13.1` (sources equal v0.13.0):

| Symbol | References | Files | Crates |
|--------|-----------:|------:|-------:|
| `block_on(` (`Effect::block_on`, `Runtime::block_on`, `LocalEffect::block_on`) | 1,146 (1,280 with `block_on` anywhere) | 447 | 34 |
| `run_blocking(` | 84 | — | — |
| `.now()` (all clocks) | 193 | 80 | 15 |
| `TokioExecutor` | 103 | 37 | 10 |
| `Runtime::global` | 66 | 33 | 11 (12 files in `id_effect`, 7 in `id_effect_rpc`) |
| `run_main` | 54 | 15 | 5 |
| `RpcClient` | 270 | 21 | 5 |

The blocking edge is the cost centre. A design that makes each of the 1,146 `block_on` sites install a
runtime first is a breaking change in 447 files. A design that keeps `Effect::block_on` working
unchanged on native moves the break to `Cargo.toml` lines.

## Decision

### 1. Default runtime — tokio behind a native-only default feature

*Revised 2026-11-21 (owner, Q1 revisited). The first version renamed the kernel `id_effect_core` and
made `id_effect` a facade that would install `id_effect_tokio` lazily. That cannot be built
reliably: Rust has no life-before-main, so the facade gets no chance to register a runtime before
`Effect::block_on` (a kernel method) runs. `linkme` and `inventory` registrations in a crate that
nothing references can be dropped by the linker. And the kernel cannot depend on `id_effect_tokio`,
which depends on the kernel. Lazy tokio therefore needs tokio code in the kernel behind a feature.
Once that is so, the rename adds nothing, and it is dropped.*

- **The crate keeps its name, `id_effect`.** tokio becomes an optional dependency declared only for
  non-wasm targets, enabled by a new default feature `tokio`:

  ```toml
  [features]
  default = ["tokio"]
  tokio = ["dep:tokio"]

  [target.'cfg(not(target_family = "wasm"))'.dependencies]
  tokio = { version = "1.50", optional = true, features = ["rt", "rt-multi-thread", "sync", "time", "macros"] }
  ```

  `TokioExecutor`, `Runtime::new()` (the tokio default runtime) and the lazy default behind
  `Runtime::global()` compile under `cfg(all(feature = "tokio", not(target_family = "wasm")))`.
  Because the dependency is target-gated, **default features are harmless on wasm32**: there the
  feature enables nothing, and nothing has to set `default-features = false` just to compile for
  the browser.
- **`Runtime::global()`** returns the runtime installed in a process-wide slot
  (`Runtime::install(Runtime) -> Result<(), AlreadyInstalled>`). If the slot is empty:
  - **native with `tokio`:** it starts the default tokio runtime on first use, exactly as at 0.13.0;
  - **native without `tokio`:** `Effect::block_on` returns
    `Exit::Failure(Cause::Die(NoRuntimeInstalled))`, a defect and not a panic, and the message names
    `id_effect_tokio::install()` and `Runtime::install`;
  - **wasm32:** `block_on` and `try_block_on` are always the typed defect `BlockOnUnsupported`,
    because a browser thread cannot park. `Runtime::run(..)` (the async edge) is the only edge there,
    on the runtime that `id_effect_wasm::install()` puts in the slot.
- **`id_effect_tokio`** keeps `TokioRuntime` (owned and ambient tokio runtimes, `run`, `fork`,
  `spawn`, `block_on`), re-exports `TokioExecutor`, and adds `install()` and the `run_main` edge. It
  depends on `id_effect` with the `tokio` feature.
- **`#[id_effect::main]`.** No such macro exists at v0.13.0 (zero references). `run_main` is the
  edge. This ADR does not add the macro; see open question Q3.
- **Migration for `Runtime::global` users:**
  - default features, on native or wasm32: nothing to change to compile. In the browser, call
    `id_effect_wasm::install()` at the edge and use `Runtime::run(..)` instead of `block_on`.
  - `default-features = false` on native: call `id_effect_tokio::install()`, or `Runtime::install`
    with any executor, before the first edge.
  - Libraries: depend on `id_effect` with `default-features = false`, so they don't force tokio on
    binaries that pick another executor. Only the binary's edge chooses the executor.

e2's first acceptance criterion becomes: `cargo tree -p id_effect -e normal --no-default-features`
and `cargo tree -p id_effect -e normal --target wasm32-unknown-unknown` (default features) both
contain no tokio.

### 2. Clock

- **Type.** `id_effect::time::Instant` is a **type alias** for `web_time::Instant`: `performance.now()`
  on wasm32. On every other target `web_time` re-exports `std::time::Instant`, so the alias *is* the
  `std` type there. `Executor::now()` returns it, and every `std::time::Instant` in core is replaced
  (22 files at e2, outside `compute/`, which e3 moves out). *(e2, 2026-11-21: an alias, not the
  newtype first written here. The alias keeps the type identical on native, so `Executor::now()`
  does not change type there and §7's break 2 disappears. The newtype bought nothing an alias
  doesn't.)*
- **Drift guard.** Because the alias equals `std::time::Instant` on native, clippy's
  `disallowed_types` cannot tell them apart. The guard is a source scan, run by the portability job
  (e9), for the calls that panic on wasm32: `Instant::now()` and `SystemTime::now()` on the
  `std::time` types in portable crates. Naming `std::time::SystemTime` as a conversion type (as
  `scheduling/datetime.rs` does for jiff) is fine.
- **`TestExecutor`** keeps virtual time. Its `Instant` is the same type, advanced by
  `advance`. No test changes.
- **Wall clock.** `SystemTime::now()` (`random.rs:148`) is replaced by `id_effect::time::SystemTime`
  (`web_time::SystemTime`, `Date.now()` on wasm32).

### 3. Send

- **`Effect` stays `Send`.** On wasm32, `Executor::spawn` takes the same `Send` futures and runs
  them with `wasm_bindgen_futures::spawn_local`. The browser main thread is single-threaded, so this
  is sound with no `unsafe`.
- **`LocalEffect`** (exists at v0.13.0, `kernel/local.rs`) is the type for code that touches
  `JsValue` and other `!Send` handles. `spawn_local` on `id_effect_wasm` returns `Ok`. On
  `TokioExecutor` it stays what it is today.
- **`std::thread::spawn` in `kernel/bind.rs`** is test code only (`#[cfg(test)]`, the interrupt
  tests), so it needs no change. *(Found at e2.)*

### 4. Randomness

- **Backends.** getrandom 0.3 with the `wasm_js` backend, selected by
  `[target.'cfg(all(target_arch = "wasm32", target_os = "unknown"))'.dependencies]` plus the cfg
  flag in `.cargo/config.toml` for that target. getrandom 0.2 (pulled in transitively) gets
  feature `js` under the same target table. uuid gets `js`.
- **Seeding.** Core's `random.rs` keeps its 0.13.0 seed (OS-seeded `RandomState` hashing keys, the
  thread id, a process counter and the wall clock), with the wall clock read through
  `id_effect::time::SystemTime`. Core takes no getrandom dependency. Seeded test generators are
  unchanged. *(e2, 2026-11-21: first written as "seeds from getrandom". Only the clock call
  panicked on wasm32, and the seed is not used for security, so the smaller change was kept.
  The getrandom backends above apply to the satellites, e5.)*

### 5. Marking

- **Metadata.** Every crate declares
  `[package.metadata.id_effect] platform = "portable" | "native" | "build"`.
- **Guard.** Every `native` crate starts its `lib.rs` with:

  ```rust
  #[cfg(target_family = "wasm")]
  compile_error!("id_effect_sql is native-only: it needs sockets and a database driver. \
                  In the browser, call the server through id_effect_rpc_client.");
  ```

  The message names the portable alternative (the table in `docs/PORTABILITY.md`, column "Portable
  alternative").
- **CI.** The `portability` job (leaf e9) checks every `portable` crate on wasm32, and asserts that
  every `native` crate *fails* there with its guard message, so marking cannot drift.

### 6. Crate splits and renames

| New crate | From | Class | Facade that keeps 0.13.0 paths |
|-----------|------|-------|--------------------------------|
| `id_effect` (kept, not renamed) | — | portable | default feature `tokio` (native-only dependency) keeps the lazy tokio runtime |
| `id_effect_tokio` (extended) | `install()`, `run_main`; re-exports `TokioExecutor` | native | — |
| `id_effect_wasm` | new | portable (wasm32) | — |
| `id_effect_compute` | `id_effect/src/compute/` | native | `id_effect` feature `compute` (off by default from 0.13.1) |
| `id_effect_rpc_core` | `id_effect_rpc` portable modules | portable | `id_effect_rpc` re-exports it |
| `id_effect_rpc_client` | `id_effect_rpc::client`, the client half of `subscription` | portable | `id_effect_rpc` feature `client` |
| `id_effect_rpc_server` | `server`, `handler`, `registry`, `channels`, `transport/*` | native | `id_effect_rpc` feature `server` |
| `id_effect_platform_core` | `HttpClient` / `Clock` / `Random` ports, `uri`, `SsrfPolicy` | portable | `id_effect_platform` re-exports it |
| `id_effect_platform_web` | new (fetch, `performance.now`, `crypto.getRandomValues`) | portable (wasm32) | — |

Module lists per crate are in `docs/PORTABILITY.md`. Satellites in the portable set (e5) keep their
names. Their native parts move behind a `native` feature, which is on by default wherever the 0.13.0
behaviour needs it. A sibling crate is used only where the native part brings a heavy dependency
(`id_effect_events` keeps `sql_journal` behind `native`, not in a new crate).

### 7. Semver

- **The version is a patch, but the change breaks.** 0.13.1 is a breaking release under a patch
  number, by owner decision. Cargo treats `0.13.1` as compatible with `^0.13`, so `cargo update`
  moves 0.13.0 users onto it.
- **Default features and facades are the mitigation.** With default features on native, `id_effect`
  behaves as at 0.13.0, and the `id_effect_rpc` and `id_effect_platform` facades keep every 0.13.0
  path. The breaks that remain are:
  1. `compute` is off by default (`par`, `parallelism` and the compute fabric need `features =
     ["compute"]`);
  2. *(withdrawn at e2: `id_effect::time::Instant` is an alias that equals `std::time::Instant` on
     native, so `Executor::now()` keeps its type there; §2)*;
  3. `default-features = false` users must install a runtime;
  4. paths that move out of a facade's re-exports, each listed in `docs/MIGRATING-0.13.1.md` with a
     sed rule.
- **Evidence.** `cargo semver-checks` runs against v0.13.0 for every published crate, and its report
  is attached to e2, e6, e7 and e14.

## Consequences

- **Browsers.** heimdall's Dioxus SPA, and any wasm32 consumer, uses real `Effect`s, `Layer`s,
  `stm`, `streaming` and the RPC client in the browser. They share the contract crates with the
  server.
- **Native users.** Users who keep default features see no source change. Libraries should switch to
  `default-features = false` so they stop forcing tokio and rayon on their users. The id_effect
  satellites do this in e5.
- **Tests.** The 1,146 `block_on` call sites keep working on native, because the default `tokio`
  feature keeps the lazy runtime. Tests built with `default-features = false` install explicitly.
  The executor-agnostic conformance suite (e4) runs under both executors.
- **One kernel crate.** No new kernel name on crates.io. The tokio executor stays in the kernel's
  source tree, behind a feature, which the original plan wanted moved out entirely; the
  `cfg(all(feature = "tokio", not(target_family = "wasm")))` boundary and e9's portability job keep
  it out of every wasm build.
- **CI.** CI gains a wasm32 matrix (e9) and headless browser runs (e4, e8), which are slower.

## Alternatives considered

- **A. Literal plan: `id_effect` has no tokio at all, and no lazy runtime.** Every binary, test and
  example calls `id_effect_tokio::install()`, or the first `block_on` is a `NoRuntimeInstalled`
  defect. That touches up to 447 files in 34 crates for no gain to native users, and breaks every
  downstream test suite at `cargo update` (0.13.1 is semver-compatible). Rejected (Q1).
- **B. Rename the kernel to `id_effect_core` and make `id_effect` a facade** (the first version of §1,
  accepted on 2026-11-20 and revised on 2026-11-21). The facade cannot install tokio lazily without
  tokio code in the kernel: there is no life-before-main, link-time registries (`linkme`,
  `inventory`) can lose entries from unreferenced crates, and the kernel cannot depend on
  `id_effect_tokio`. With a kernel feature required anyway, the rename only adds a crate. Rejected.
- **B′. A plain `tokio` feature without the target gate.** On wasm32, default features would then
  fail to compile in tokio, and portability would rest on every satellite setting
  `default-features = false`. The audit shows that hygiene already fails (33/34 satellites take
  default features). The target-gated dependency of §1 makes the default harmless instead. Rejected.
- **C. `!Send` effects on wasm.** That would need a parallel `Effect` type or `unsafe impl Send`.
  `spawn_local` on a single-threaded target makes `Send` free. Rejected.
- **D. `wasm32-wasip2` instead of the browser.** It is a separate target, and its sockets would
  keep tokio usable. It is out of scope; D1 targets the browser first. The marking scheme leaves
  room for a later `platform = "wasi"`.

## Open questions (answered by the owner, 2026-11-20)

| # | Question | Answer |
|---|----------|--------|
| Q1 | How does the kernel lose tokio while 0.13.0's lazy `block_on` keeps working? | 2026-11-20: facade. **Revised 2026-11-21: a native-only default feature `tokio` on `id_effect`, with no rename** (§1; the facade is Alternative B). e2's AC1 is measured with `--no-default-features` and on the wasm32 tree. |
| Q2 | Publish a breaking 0.13.1 to crates.io, or only tag it for git consumers (heimdall pins the tag)? | **Publish to crates.io** (default overturned). `cargo update` moves `^0.13` users onto 0.13.1, so the CHANGELOG and the migration guide lead with that warning. |
| Q3 | Add a `#[id_effect::main]` attribute macro? | No. `run_main` stays the edge; the macro is a later additive change. |
| Q4 | Browser tests without a JS toolchain (L12): `wasm-bindgen-test-runner` with `chromedriver`/`geckodriver` from devenv, with no npm and no `package.json`. Does that satisfy L12? | Yes. e8's twin of `tests/browser.rs` is Rust-only. |
| Q5 | `compute` off by default from 0.13.1? | Yes. A native default that pulls rayon defeats point 3 of the Context. |

## References

- `docs/PORTABILITY.md`, `scripts/portability-audit.sh` (leaf e0)
- `.maestro/specs/releases/0.13.1.md` and leaves under `.maestro/specs/releases/0.13.1/`
- heimdall-platform plan, Phase 1b and decision log (D1, D5)
- ADR 0011 (fiber runtime, `Send`, typed `R`), ADR 0012 (platform vision), ADR 0013 (secure by default)
