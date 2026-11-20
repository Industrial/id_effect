---
title: "Compute split: rayon and sysinfo move to id_effect_compute: e3-compute-split"
slug: e3-compute-split
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "`compute` (rayon, sysinfo) moves to a new native `id_effect_compute` crate; core `par.rs` and `parallelism.rs` fall back to serial behind a `Parallelism` port that compute implements."
  - "`id_effect_fp` rayon usage goes behind a `parallel` feature; core default features no longer pull rayon."
  - "Gate: `moon run :test`; bulk benchmarks show no regression above 5 % with compute installed."
  - "Owns: crates/id_effect_compute/**, crates/id_effect/src/{compute,par.rs,parallelism.rs}, crates/id_effect/Cargo.toml (features only), crates/id_effect_fp/Cargo.toml."
---

# e3-compute-split

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 2. Blocked by: e1-adr-portable.
