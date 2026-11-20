---
title: "Portability audit: wasm32 check per crate and four-class classification: e0-portability-audit"
slug: e0-portability-audit-r2
mode: heavy
work_type: spec-slice
risk_class: low
version: 1
acceptance_criteria:
  - "`scripts/portability-audit.sh` runs `cargo check -p <c> --target wasm32-unknown-unknown --no-default-features` per crate, plus `cargo tree -e normal --target wasm32-unknown-unknown`."
  - "It records the first blocking dependency or error for each crate."
  - "`docs/PORTABILITY.md` classifies every crate as portable, portable-core + native feature, native-only, or build-time."
  - "Each crate gets a module-level split proposal; the classification covers every workspace crate at v0.13.0 (35 under crates/)."
  - "Gate: the script exits 0 and writes its table; doc review."
  - "Owns: scripts/portability-audit.sh, docs/PORTABILITY.md, .tmp/r131/** (scratch)."
---

# e0-portability-audit-r2

Re-created task (r2): the first e0 task (tsk-mwpgm5al-sni5j8) was abandoned because its spec had an invalid mode.

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 0. Blocked by: p0-checkout-reconcile.
