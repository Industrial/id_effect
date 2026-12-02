---
title: "PgNotifications LISTEN stream as wake-up for EventLog and jobs: e11-pg-notify-source"
slug: e11-pg-notify-source
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "`PgNotifications` produces a `Stream<Notification>` over LISTEN, with reconnect and resubscribe."
  - "`id_effect_rpc` `EventLog` subscriptions and `id_effect_jobs` workers use it as a wake-up signal; polling stays as fallback and correctness backstop."
  - "Latency test: notify to subscriber in under 50 ms locally."
  - "Gate: `moon run :test`; latency integration test."
  - "Owns: crates/id_effect_sql/src/pg/notify.rs, crates/id_effect_rpc*/src/subscription/events.rs, crates/id_effect_jobs/src/worker.rs."
---

# e11-pg-notify-source

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 3. Blocked by: e10-sql-pg-extensions.
