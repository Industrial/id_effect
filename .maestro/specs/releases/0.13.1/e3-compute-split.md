---
title: "Compute split: rayon and sysinfo leave the default build; id_effect_compute is the Fabric's native crate: e3-compute-split"
slug: e3-compute-split
mode: heavy
work_type: spec-slice
risk_class: medium
version: 2
acceptance_criteria:
  - "Per ADR 0017 §6/§7 and Q5: `compute` (rayon, sysinfo) is no longer a default feature of `id_effect`. `cargo tree -p id_effect -e normal | grep -c 'rayon\\|sysinfo'` = 0 with default features. With `features = [\"compute\"]` every 0.13.0 `id_effect::compute::*` path keeps working."
  - "A new native crate `id_effect_compute` depends on `id_effect` with `compute` on and re-exports the Fabric API. Depending on it turns the Fabric on for the build. The Fabric's code stays in the kernel behind the feature: it is built on kernel internals (`run`, `fork_all`, the always-built fiber-admission `Fabric`), and the kernel's bulk operations call into it, so a physical move would be a dependency cycle (see version 2 note)."
  - "Without `compute`, the kernel's bulk operations (`Stream` chunk map and filter, `Order::sort_with`) and `par`/`parallelism` fall back to serial; this is the Parallelism port's serial side."
  - "`id_effect_fp`'s rayon use goes behind a `parallel` feature (default on, enables `id_effect/compute`). `cargo tree -p id_effect_fp -e normal --no-default-features` has no rayon or sysinfo, and `id_effect_fp` checks on wasm32 with `--no-default-features`."
  - "Crates that use the Fabric directly (`id_effect_node` placement, `id_effect_rpc` batching) enable `compute` explicitly. id_effect's own moon `test` task runs with `--features compute`, so the Fabric's tests still run."
  - "Gate: tests for id_effect (with and without `compute`), id_effect_fp (with and without `parallel`), id_effect_compute and id_effect_node are green; the workspace checks with `--all-targets`. Bulk benchmarks: with `compute` on, the code paths are byte-for-byte the 0.13.0 ones (only the default changed), so no regression can arise; benches not re-run."
  - "Owns: crates/id_effect_compute/**, crates/id_effect/Cargo.toml (features), crates/id_effect/moon.yml (test features), crates/id_effect/tests/fabric.rs (cfg gate), crates/id_effect_fp/**, crates/id_effect_node/Cargo.toml, crates/id_effect_rpc/Cargo.toml, Cargo.toml (members), Cargo.lock, CHANGELOG.md (append-only)."
---

# e3-compute-split

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 2. Blocked by: e1-adr-portable.

Version 2 (2026-12-01, at implementation): version 1 said `compute` *moves* to `id_effect_compute`,
with core's `par.rs` and `parallelism.rs` behind a `Parallelism` port that compute implements. Two
facts rule a physical move out:

- `compute/` is built on kernel internals (`run`, `run_with`, `fork_all`, observability), so
  `id_effect_compute` must depend on `id_effect`.
- ADR 0017 §6 keeps 0.13.0's paths through "`id_effect` feature `compute`", and §7 break 1 says the
  Fabric "needs `features = [\"compute\"]`". Both of these put the code in `id_effect`, and
  `id_effect` cannot re-export a crate that depends on it, because that is a Cargo cycle.

The kernel's bulk paths call generic rayon adaptors (`par_sort_by`, `into_par_iter().map(f)`),
which cannot go behind an object-safe runtime port. The port is therefore the feature boundary:
the serial side is always built, and the parallel side is compiled in by `compute`. This is the
same shape e2 took for tokio, where ADR 0017 Q1 was revised the same way.
