#!/usr/bin/env bash
# Per-crate quality-bar conformance (docs/QUALITY_BAR.md, ADR 0010).
#
# Usage: bash scripts/tier-conformance.sh [package ...]
# Prints one row per package and exits 1 if any package FAILs its tier.
# TIER_CONFORMANCE_MANIFEST=<Cargo.toml> checks that manifest's workspace instead of
# the repo (labs not merged); used for fixtures.
# Requires: cargo, jq, rg.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

for tool in cargo jq rg; do
    command -v "$tool" >/dev/null || { echo "tier-conformance: missing $tool" >&2; exit 2; }
done

if [[ -n "${TIER_CONFORMANCE_MANIFEST:-}" ]]; then
    meta="$(cargo metadata --no-deps --format-version 1 --manifest-path "$TIER_CONFORMANCE_MANIFEST")"
else
    meta="$(cargo metadata --no-deps --format-version 1)"
fi
if [[ -z "${TIER_CONFORMANCE_MANIFEST:-}" && -f labs/Cargo.toml ]]; then
    # Labs is a separate workspace (ADR 0010 Amendment 1); merge its packages in.
    labs_meta="$(cargo metadata --no-deps --format-version 1 --manifest-path labs/Cargo.toml)"
    meta="$(jq -s '{packages: (.[0].packages + .[1].packages)}' <<<"$meta"$'\n'"$labs_meta")"
fi
filter=("$@")

# Check P's consumers: every package a reference app under examples/reference/ depends on,
# directly or through another crate (the apps reach the batteries through id_effect_kit's
# features), dev-dependencies included. `cargo tree -p` resolves the app's own features, not the
# workspace's union.
reference_deps=""
if [[ -z "${TIER_CONFORMANCE_MANIFEST:-}" ]]; then
    while IFS= read -r app; do
        reference_deps+="$(cargo tree -p "$app" -e normal,dev --prefix none --format '{p}' | awk '{print $1}')"$'\n'
        done < <(jq -r --arg root "$ROOT/examples/reference/" \
        '.packages[] | select(.manifest_path | startswith($root)) | .name' <<<"$meta")
fi

# Sum `rg -c` counts; rg exits 1 on no match, which must not trip pipefail.
count() { { rg -c --no-messages "$@" || true; } | awk -F: '{s+=$NF} END {print s+0}'; }

# Thresholds: minimum tests per non-blank src line, expressed as "1 per N".
density_for() {
    case "$1" in
        core|runtime) echo 40 ;;
        integration|platform) echo 80 ;;
        *) echo 0 ;;
    esac
}

# platform (ADR 0012) carries the integration gates plus a reference-app consumer.
strict_tier() { [[ "$1" == core || "$1" == runtime || "$1" == integration || "$1" == platform ]]; }

known_tier() {
    case "$1" in
        core|runtime|integration|platform|maintenance|labs|merge|example) return 0 ;;
        *) return 1 ;;
    esac
}

fail_total=0
printf '%-26s %-12s %-6s %s\n' CRATE TIER RESULT DETAILS

while IFS=$'\t' read -r name manifest tier publish tests_in; do
    if ((${#filter[@]})) && [[ ! " ${filter[*]} " == *" $name "* ]]; then
        continue
    fi
    dir="$(dirname "$manifest")"
    rel="${dir#"$ROOT"/}"
    fails=()
    notes=()

    if [[ -z "$tier" || "$tier" == null ]]; then
        fails+=("T:no-tier")
        tier="-"
    elif ! known_tier "$tier"; then
        fails+=("T:unknown-tier")
    fi

    root_rs="$dir/src/lib.rs"
    [[ -f "$root_rs" ]] || root_rs="$dir/src/main.rs"

    if strict_tier "$tier"; then
        # R: README with a rust example
        if [[ ! -f "$dir/README.md" ]]; then
            fails+=("R:no-readme")
        elif ! rg -q '^```rust' "$dir/README.md"; then
            fails+=("R:no-rust-example")
        fi
        # E: at least one example
        if ! compgen -G "$dir/examples/*.rs" >/dev/null && ! compgen -G "$dir/examples/*/main.rs" >/dev/null; then
            fails+=("E:no-examples")
        fi
        # D: deny(missing_docs)
        if [[ ! -f "$root_rs" ]] || ! rg -q '^#!\[(deny|forbid)\([^]]*missing_docs' "$root_rs"; then
            fails+=("D:missing_docs-not-denied")
        fi
        # S: stub markers outside tests
        stubs="$(count -i -e 'todo!\(' -e 'unimplemented!\(' -e '\bstub\b' -e '\bspike\b' \
      --glob '!**/tests/**' --glob '!**/*test*.rs' "$dir/src")"
        ((stubs > 0)) && fails+=("S:stub-markers=$stubs")
        # N: test density
        src_lines="$(count -v '^\s*$' "$dir/src")"
        test_patterns=(-e '#\[(tokio::)?test\b' -e '#\[rstest\b' -e '#\[wasm_bindgen_test\b' -e 'proptest!')
        tests="$(count "${test_patterns[@]}" --glob '!**/target/**' "$dir")"
        # `[package.metadata.id_effect] tests-in = ["crates/x"]`: the tests of a facade that
        # re-exports this crate exercise it too (the id_effect_rpc facade keeps the RPC suite
        # that rpc_client and rpc_server split out of it, owner decision 2026-12-02). Only its
        # tests/ directory counts, and the credit is shown in the output.
        credited=""
        for extra in $tests_in; do
            [[ -d "$ROOT/$extra/tests" ]] || { fails+=("N:tests-in-missing=$extra"); continue; }
            more="$(count "${test_patterns[@]}" "$ROOT/$extra/tests")"
            tests=$((tests + more))
            credited+=" +$more:$extra"
        done
        per="$(density_for "$tier")"
        need=$(( (src_lines + per - 1) / per ))
        if (( tests < need )); then
            fails+=("N:tests=$tests${credited:+(incl$credited)}<need=$need(src=$src_lines)")
        else
            notes+=("tests=$tests${credited:+(incl$credited)}/src=$src_lines")
        fi
    fi

    if strict_tier "$tier" || [[ "$tier" == maintenance ]]; then
        # A: crate-wide allow(dead_code|unused*) — rustc lints only; `clippy::unused_unit`
        # and friends are not dead-code suppression.
        if [[ -f "$root_rs" ]] && rg -q '^#!\[allow\(([^]]*[,[:space:]])?(dead_code|unused[a-z_]*)\b' "$root_rs"; then
            fails+=("A:crate-wide-allow")
        fi
    fi

    case "$tier" in
        labs)
            [[ "$rel" == labs/* ]] || fails+=("L:not-under-labs")
            [[ "$publish" == "[]" ]] || fails+=("L:publish-not-false")
            ;;
        platform)
            # P: a reference app under examples/reference/ depends on it, named in its manifest
            # or reached through another dependency (`reference_deps`).
            if [[ ! -d examples/reference ]] || { ! rg -q --glob 'Cargo.toml' \
                    -e "^\s*${name}\s*(=|\.)" -e "^\[(\S+\.)?(dev-|build-)?dependencies\.${name}\]" examples/reference \
                    && ! grep -qxF "$name" <<<"$reference_deps"; }; then
                fails+=("P:no-reference-app-consumer")
            fi
            ;;
        merge) notes+=("pending-merge") ;;
        example) notes+=("example") ;;
    esac

    if ((${#fails[@]})); then
        result=FAIL
        fail_total=$((fail_total + 1))
        details="${fails[*]}"
    else
        result=PASS
        details="${notes[*]:-}"
    fi
    printf '%-26s %-12s %-6s %s\n' "$name" "$tier" "$result" "$details"
done < <(jq -r '.packages[] | [.name, .manifest_path, (.metadata.id_effect.tier // ""), (.publish | tojson), ((.metadata.id_effect["tests-in"] // []) | join(" "))] | @tsv' <<<"$meta" | sort)

echo
if ((fail_total > 0)); then
    echo "tier-conformance: $fail_total package(s) FAIL"
    exit 1
fi
echo "tier-conformance: all packages PASS"
