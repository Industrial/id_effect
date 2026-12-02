---
title: "Release 0.13.1 Portable: changelog, migration guide, CI matrix, tag: e14-release-0-13-1"
slug: e14-release-0-13-1
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "CHANGELOG 0.13.1 and `docs/MIGRATING-0.13.1.md` list every moved path with a sed or `id-effect migrate` rule."
  - "The full CI matrix (native and portability) is green."
  - "Tag `v0.13.1`; every published crate is published to crates.io (owner, ADR 0017 Q2); the CHANGELOG entry and the migration guide open with the warning that `cargo update` moves `^0.13` users onto this breaking release."
  - "The `test-id_effect-webapp` and Leptos recipes use browser Effects."
  - "Gate: CI release workflow (witnessed by CI)."
  - "Owns: CHANGELOG.md, docs/MIGRATING-0.13.1.md, Cargo.toml versions, recipes."
---

# e14-release-0-13-1

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 5. Blocked by: e1-adr-portable, e2-core-runtime-split, e3-compute-split, e4-wasm-executor, e5-portable-satellites, e6-rpc-split, e7-platform-split, e8-rpc-web-transport, e9-platform-marking-ci, e10-sql-pg-extensions, e11-pg-notify-source, e12-ws-stream-source, e13-ai-streaming-loop.

## Implementation notes (2026-12-02)

Prepared in the working tree for review; nothing committed, tagged or published.

- **CHANGELOG.** `## 0.13.1 — 2026-12-02 — Portable (breaking)` (the "(breaking)" suffix of
  0.6–0.10). It opens with the `cargo update` warning and how to pin `=0.13.0`, then one set of
  sections in the house order: Added (new crates first), Changed (the six breaking items first,
  each marked **Breaking**), Removed (the Leptos recipe), Security (the RPC JSON codec and the MCP
  decoder refusing `$serde_json::private::` keys; the MCP fix of 6f309ff7 was missing), Owner
  steps. Corrections against the code: `id_effect::parallelism` also needs `compute`; the
  `default-features = false` consequences of `tokio` and of `id_effect_fp`'s `parallel` (rayon was
  unconditional in 0.13.0) are marked breaking; `WakeSignal`'s old path is
  `id_effect_jobs::WakeSignal` only (`queue` is private); a struct pattern on `CompletionChunk`
  needs `..`.
- **Migration guide.** `docs/MIGRATING-0.13.1.md`, the name this spec, ADR 0017 §7 and the
  CHANGELOG use (earlier guides are `docs/MIGRATION-<minor>.md`). It opens with the warning and the
  pin, then: `compute`; no runtime without default features (`id_effect_tokio::install()` or
  `features = ["tokio"]`); `id_effect_rpc` `server`/`client`; `id_effect_ai` `native`;
  `id_effect_fp` `parallel`; `CompletionChunk`; `WakeSignal`; moved paths (none without a
  re-export: every RPC, platform and jobs path is re-exported, the Fabric keeps its path behind the
  feature); new crates; a browser quick start; changes needing no action. Each manifest or path
  change has a `sed` rule; the rules were run on sample inputs (`.tmp/e14/sed-test.sh`, 9/9).
  `id_effect_tool` has no source-migration mechanism (`id-effect migrate` runs SQL migrations), so
  there are no `id-effect migrate` rules. Linked from the CHANGELOG and the README "Upgrading" line.
- **Versions.** Workspace `0.13.1`; every intra-workspace `version = "0.13.0"` requirement (49
  manifests including labs and lints, as 0.13.0 did with full versions); `labs/` and `lints/id_effect_lints` (and its
  lockfile's own entry) in lockstep; the book's dylint tag and tutorial version line, the README,
  `docs/RELEASING.md` and `publish.yml` tag examples. Templates take `CARGO_PKG_VERSION`, so they
  need no edit. Lockfiles refreshed: `Cargo.lock` (`cargo check`), `fuzz/Cargo.lock` (versions
  only) and `examples/recipes/dioxus-ssr/Cargo.lock`; `cargo metadata --locked` passes in all
  three.
- **Recipe.** The Leptos recipe is gone (main, #237); the Dioxus recipe now uses browser Effects:
  `hydrate` installs `id_effect_wasm`, and "Refresh notes" calls a new public read-only
  `NotesFeed` service (`src/feed.rs`, compiled into both builds) through the generated client over
  `HttpTransport` on `FetchHttpClient`, with the page's CSRF token (`<meta name="csrf-token">`) in
  `x-csrf-token`, run with `Runtime::run(..).await`. Not `FetchTransport`: it has no header hook,
  and the CSRF token must travel in a header; for queries `FetchTransport` delegates to the same
  `HttpTransport`. Making the guarded `Notes.list` public, or `csrf_exempt("/rpc")`, would have
  changed the recipe's tested security posture, so neither was done. The headless-Chrome test
  passes a free debugging port to headless_chrome (its own probe binds fixed ports 8000–8999,
  which a sandbox can refuse). Recipe gates run locally: lock `--locked`, fmt, clippy native and
  wasm32 `-D warnings`, `build-site.sh`, nextest 5/5 with `DIOXUS_RECIPE_REQUIRE_SITE=1
  ID_EFFECT_REQUIRE_BROWSER=1` (Chromium from devenv needs `LD_LIBRARY_PATH` unset; CI uses the
  runner's Chrome).
- **Not done.** `cargo semver-checks` (ADR 0017 §7 evidence): devenv's 0.47.0 cannot read the
  toolchain's rustdoc JSON format v60, so there is no report; the guide's list is from the code
  and the leaf notes. `test-id_effect-webapp` (AC 4) is not in this repository (heimdall's).

**Remains for the owner:** review and commit; merge `release/0.13.1` to `main`; witness the full
CI matrix green (native, `portability`, and `browser` and `recipe-dioxus`, which join `ci-pass`
after two green runs); tag `v0.13.1` on the merge commit and push it, which publishes every crate
(seven of them for the first time) per ADR 0017 Q2; decide tier conformance's density rule N for
`id_effect_rpc_client` and `id_effect_rpc_server` (open since e6); run `cargo semver-checks`
with a version that reads rustdoc format v60, if the §7 evidence is still wanted.
