# ADR 0021 — Dioxus is the UI recipe

## Status

Accepted (owner decision, 2026-11-28; ADR written on the owner's instruction 2026-11-29). Issue
[#237](https://github.com/Industrial/id_effect/issues/237), proposed slug `ui-dioxus-recipe`.
It amends locked decision **L7** of [ADR 0012](0012-platform-vision.md) and decision **D4**
(§4) of [ADR 0015](0015-breadth-batteries.md). Locked decisions change only by ADR
(PLAN-OF-PLANS §3.1), and this is that ADR. Everything else in L7 and D4 stays in force.

## Context

- **L7** ("UI: integrate, do not build", ADR 0012, 2026-10-15) says id_effect ships HTMX+maud
  and **Leptos** recipes and an admin generator, and builds no in-house frontend framework.
- **D4** (ADR 0015 §4, release 0.13.0) made the Leptos recipe concrete:
  - `examples/recipes/leptos-ssr` sits outside the workspace with its own lockfile;
  - SSR with hydration, served by the id_effect axum host, calling an id_effect RPC service;
  - a pinned Leptos and no npm;
  - CI job `recipe-leptos` and book chapter `part6/ch29-11-leptos-recipe.md`.
  The recipe shipped in 0.13.0 (#121, leaf `r13-e9-5-leptos`).
- **Leptos was a default, not a preference.** L7 named it without an owner preference on
  record, and D4 already listed "a first-party Leptos or Dioxus crate" as an open 1.x lever
  (PLAN-OF-PLANS §9).
- **On 2026-11-28 the owner chose Dioxus:** "Dioxus replaces Leptos as id_effect's UI recipe.
  Dioxus fits id_effect better." Dioxus builds web, desktop and mobile targets from one
  component model. That fits the direction of 0.13.1 "Portable" (id_effect on
  `wasm32-unknown-unknown`) better than a web-only framework does.

## Decision

1. **L7 is amended to read:** "UI: integrate, do not build. Ship **HTMX+maud and Dioxus**
   recipes and an admin generator. No in-house frontend framework (`web.ui` target 40)." The
   rationale is unchanged.

2. **D4 is amended: Dioxus is the recipe.** `examples/recipes/dioxus-ssr` replaces
   `examples/recipes/leptos-ssr` with the same constraints:
   - it sits outside the workspace with its own lockfile and an exact Dioxus pin;
   - SSR with hydration, served by the id_effect axum host through typed routes;
   - the 0.11 security headers are on (CSP with nonces), with no `dangerous_*` opt-out;
   - no npm and no `node_modules` (L12);
   - CI job `recipe-dioxus`, which joins `ci-pass` after two green runs;
   - book chapter `part6/ch29-11-dioxus-recipe.md`.

3. **Data goes through id_effect RPC, not Dioxus server functions.** Page data comes from a
   `#[rpc::service]`-generated client, as in the Leptos recipe. Dioxus server functions are not
   used for data. Typed RPC stays the first-party call surface (L15, T12).

4. **Leptos is retired, with one rollback point.** The Leptos recipe, its CI job and its book
   chapter are deleted in the PR that lands the Dioxus recipe. The `CHANGELOG.md` entry names
   the last commit that contains them, and that commit is the rollback point. New id_effect UI
   work does not propose Leptos.

5. **Still no first-party UI crate.** `web.ui#7` (a first-class component framework) is still
   not claimed. A first-party Dioxus integration crate stays a 1.x ecosystem lever
   (PLAN-OF-PLANS §9), now named for Dioxus alone.

6. **Historical records stay as written.** These remain true of the release they describe:
   - the 0.13.0 release spec and leaf `r13-e9-5-leptos`;
   - `docs/scorecard/REPORT-0.13.0.md`;
   - Maestro contracts and tasks;
   - past `CHANGELOG.md` entries and change-log rows;
   - ADR 0015's own text.
   Forward-looking text changes: PLAN-OF-PLANS L7, E9.5 and §9, and `docs/scorecard/METHOD.md`
   where it describes future scoring. #237 settles the exact list. Its `git grep -i leptos`
   acceptance check uses that list.

## Consequences

- **Scorecard:** `web.ui` stays at target 40. The recipe was evidence for `web.ui` checks at
  0.13, and the Dioxus recipe must reach parity before the Leptos one is deleted. No scored
  capability may go down (PLAN-OF-PLANS §7.2).
- **CI:** the job swap is one-for-one, and `recipe-dioxus` is cached like `recipe-leptos`.
- **Open mechanics, settled in #237's RESEARCH before implementation:**
  - that Dioxus fullstack mounts on the existing axum 0.8 `Router` from `id_effect_axum` with
    the security headers intact;
  - the build path without npm (`dx` or plain `wasm-bindgen`);
  - whether the generated RPC client compiles to `wasm32-unknown-unknown` for calls at
    hydration time.
  If any of these fails, the fallback is SSR-only data loading (no client-side RPC calls). That
  stays within this ADR.
- **Breaking changes:** none. The recipe is not a published crate, and no public API changes.

## Alternatives considered

- **Keep Leptos.** Rejected by the owner (2026-11-28).
- **Ship both recipes.** Rejected: two UI recipes double the CI and documentation cost and
  dilute L7's "integrate" message.
- **A first-party Dioxus crate now.** Rejected for the same reason ADR 0015 rejected a
  first-party Leptos crate: a recipe proves the integration without a published API. It stays
  a 1.x lever.
