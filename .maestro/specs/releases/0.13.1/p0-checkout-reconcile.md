---
title: "Checkout reconcile (id_effect half): WIP ownership, release line, committer: p0-checkout-reconcile"
slug: p0-checkout-reconcile
mode: heavy
work_type: spec-slice
risk_class: high
version: 1
acceptance_criteria:
  - "The owner of the uncommitted 0.14 WIP is identified, and the WIP is committed by its owner or explicitly parked."
  - "A written agreement records which session commits to id_effect during the heimdall-platform mission."
  - "Gate: `git status --porcelain` is clean, or the parked WIP is listed."
  - "Owns: none (coordination); outcome recorded as Maestro evidence."
---

# p0-checkout-reconcile

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 0. Blocked by: nothing.
