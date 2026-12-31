# `id_effect_cli`

Thin helpers for building **CLIs whose bodies are [`Effect`](https://docs.rs/id_effect/latest/id_effect/kernel/struct.Effect.html) programs**:

- Map [`Exit`](https://docs.rs/id_effect/latest/id_effect/enum.Exit.html) / [`Cause`](https://docs.rs/id_effect/latest/id_effect/enum.Cause.html) / `Result` to [`std::process::ExitCode`].
- [`run_main`](https://docs.rs/id_effect_cli/latest/id_effect_cli/fn.run_main.html) — the program edge: optional in-process tracing buffer (`RunMainConfig::with_tracing`: `id_effect::install_tracing_layer` + its span hook), then `block_on` on the default `id_effect::Runtime`, then stderr logging and `Exit` → exit code mapping. Takes an `Effect` or `LocalEffect` plus its environment (`HNil` when it needs nothing).
- Graceful Ctrl-C: `run_main` runs the program as a root fiber and the first Ctrl-C interrupts it (finalizers run, exit `130`); a second Ctrl-C exits `130` at once. Opt out with `RunMainConfig::minimal().ctrl_c(false)`.
- The whole `main`: `main_code(parse, program, usage)` parses the arguments into an `Invocation` (`Help` prints the usage and exits `0`; a parse error prints it and exits `2`), then runs the program `on_executor` (on a fiber of the runtime's executor, inside its tokio context) under `run_main`. `Failed` prints a typed failure as its message (`Failed::prefixed("tool")` for `map_err`) instead of `Debug`.
- Optional [`clap`](https://docs.rs/clap) (feature `clap`, on by default).
- Shell completions (feature `completions`): embed `completions::CompletionsArgs` as a subcommand and call `completions::generate::<Cli>(&args, &mut std::io::stdout())`.

## Quick start

```rust
use std::process::ExitCode;

use id_effect::{Effect, HNil, fail, succeed};
use id_effect::{Cause, Exit, FiberId};
use id_effect_cli::{RunMainConfig, exit_code_for_exit, run_main};

fn greet(name: &str) -> Effect<(), String> {
  if name.is_empty() {
    fail("name must not be empty".to_string())
  } else {
    let line = format!("hello, {name}");
    succeed(()).map(move |()| println!("{line}"))
  }
}

fn main() -> ExitCode {
  // Success -> 0, Fail(e) -> prints `error: {e:?}` to stderr and exits 1 (a defect exits 101).
  assert_eq!(run_main(greet("ada"), HNil, RunMainConfig::minimal()), ExitCode::SUCCESS);
  assert_eq!(run_main(greet(""), HNil, RunMainConfig::minimal()), ExitCode::from(1));

  // The same mapping for a full `Exit`.
  assert_eq!(exit_code_for_exit(Exit::<(), String>::Failure(Cause::die("bug"))), ExitCode::from(101));
  assert_eq!(
    exit_code_for_exit(Exit::<(), String>::Failure(Cause::interrupt(FiberId::new(1)))),
    ExitCode::from(130),
  );
  ExitCode::SUCCESS
}
```

| Outcome | Exit code |
|---------|-----------|
| success | `0` |
| typed failure (`Err`, `Cause::Fail`) | `1` |
| defect (`Cause::Die`) | `101` |
| interrupt (`Cause::Interrupt`) | `130` |
| `Cause::Both` / `Cause::Then` | strongest of the two |

## Template

[`examples/cli-minimal`](../../examples/cli-minimal/) is **the** starter template for a new id_effect CLI
(clap + `id_effect_config` secrets + `run_main`). CI (`scripts/check-version-drift.sh`) keeps its
`id_effect*` dependency versions in lockstep with the workspace release.

## Examples

```bash
cargo run -p id_effect_cli --example 010_exit_codes -- fail; echo "exit=$?"
```

See also the mdBook chapter **CLI entrypoints (`id_effect_cli`)** and crate docs on [docs.rs](https://docs.rs/id_effect_cli).
