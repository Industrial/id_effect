---
title: "SQL pg extensions: array and vector values, no-transaction migrations, COPY: e10-sql-pg-extensions"
slug: e10-sql-pg-extensions
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "`SqlValue::{Array, Vector(Vec<f32>)}` with pg encode/decode; `vector` gives a typed error if the extension is missing."
  - "A `-- no-transaction` migration directive runs outside a transaction and is still recorded under the advisory lock."
  - "`PgClient::copy_in(table, columns, Stream<Row>)` with pull backpressure."
  - "`id_effect_test` provides `pgvector/pgvector` and `timescale/timescaledb` container presets."
  - "Gate: `moon run :test` with containers; a new integration test runs `CREATE INDEX CONCURRENTLY` through a migration."
  - "Owns: crates/id_effect_sql/src/{value/mod.rs,pg/value.rs,migrate/source.rs,pg/*}, crates/id_effect_test/src/containers/*, new tests."
---

# e10-sql-pg-extensions

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 2. Blocked by: p0-checkout-reconcile.

## Implementation notes (2026-12-02)

- `SqlValue::Array` holds an `SqlArray` (element type + items) rather than a bare `Vec<SqlValue>`:
  pg checks a binary array's element type against the column, so an empty array needs one.
- `PgClient::copy_in` is `PgSqlClient::copy_in` (the pg client type); rows are
  `Vec<SqlValue>` in column order.
- `-- no-transaction` cannot hold the advisory lock while the script runs (a pinned session
  lock needs a pinned connection, which `SqlClient` does not expose, and an open transaction
  would block `CREATE INDEX CONCURRENTLY`). The check and the record are each under the lock;
  scripts must be idempotent. Documented in `migrate`'s module docs.
- sea-query is built without `postgres-array`/`postgres-vector`: query-builder values of these
  variants go in as their text form (cast the placeholder).
