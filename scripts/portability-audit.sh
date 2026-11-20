#!/usr/bin/env bash
# Portability audit (0.13.1 "Portable", leaf e0): does each workspace crate build for the browser?
#
# For every workspace member, runs
#   cargo check -p <c> --target wasm32-unknown-unknown --no-default-features
#   cargo tree  -p <c> -e normal --target wasm32-unknown-unknown --no-default-features
# and records the outcome, the first error, the first dependency that failed to compile, and the
# native-only crates (sockets, threads, OS) found in the crate's wasm32 dependency tree.
#
# Usage:
#   scripts/portability-audit.sh                 # every workspace member
#   scripts/portability-audit.sh id_effect ...   # only the named packages
#
# Env:
#   AUDIT_OUT          output dir (default: .tmp/portability-audit)
#   AUDIT_TARGET_DIR   cargo target dir (default: target/portability-audit), kept apart from the
#                      native build so the audit neither invalidates nor waits on it
#
# Writes $AUDIT_OUT/results.tsv, $AUDIT_OUT/table.md and $AUDIT_OUT/logs/<crate>.{check,tree}.log.
# Exits 0 when the audit ran, whatever the crates' results; non-zero only if the audit itself
# could not run (no cargo, no jq, no wasm32 target). Run inside `devenv shell`, which installs
# the wasm32-unknown-unknown target for both toolchains.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

TARGET=wasm32-unknown-unknown
OUT="${AUDIT_OUT:-$ROOT/.tmp/portability-audit}"
export CARGO_TARGET_DIR="${AUDIT_TARGET_DIR:-$ROOT/target/portability-audit}"
export CARGO_TERM_COLOR=never   # the logs are parsed below

# Crates that cannot run in a browser sandbox. Their presence in a crate's wasm32 normal-dependency
# tree is the reason that crate is not portable today, even when the check happens to compile.
NATIVE_RE='^(tokio|mio|socket2|rayon|rayon-core|sysinfo|reqwest|hyper|hyper-util|quinn|quinn-proto|quinn-udp|h3|h3-quinn|tokio-tungstenite|tokio-rustls|rustls-platform-verifier|ring|aws-lc-rs|aws-lc-sys|libc|nix|signal-hook|signal-hook-registry|axum|tower-http|sqlx|sqlx-core|redis|lettre|notify|inotify|crossterm|dirs|dirs-sys|home|tempfile|num_cpus|core_affinity|libsqlite3-sys|openssl|openssl-sys|bollard|testcontainers)$'

command -v cargo >/dev/null || { echo "portability-audit: cargo not found" >&2; exit 2; }
command -v jq >/dev/null || { echo "portability-audit: jq not found" >&2; exit 2; }
sysroot="$(rustc --print sysroot)"
[ -d "$sysroot/lib/rustlib/$TARGET" ] || {
    echo "portability-audit: $TARGET is not installed for $(rustc --version); run inside devenv shell" >&2
    exit 2
}

mkdir -p "$OUT/logs"
meta="$(cargo metadata --no-deps --format-version 1)"
ws_root="$(jq -r '.workspace_root' <<<"$meta")"

# name <TAB> kind (proc-macro | lib | bin) <TAB> path relative to the workspace root
members="$(jq -r --arg root "$ws_root/" '
  .packages[] as $p
  | [$p.name,
     (if any($p.targets[]; .kind | index("proc-macro")) then "proc-macro"
      elif any($p.targets[]; .kind | index("lib")) then "lib"
      else "bin" end),
     ($p.manifest_path | ltrimstr($root) | sub("/Cargo.toml$"; ""))]
  | @tsv' <<<"$meta" | sort)"

if [ "$#" -gt 0 ]; then
    want="$(printf '%s\n' "$@")"
    members="$(awk -F'\t' 'NR==FNR { w[$1]=1; next } ($1 in w)' <(echo "$want") <(echo "$members"))"
fi

tsv="$OUT/results.tsv"
printf 'crate\tkind\tpath\tcheck\tblocked_by\tnative_deps\tfirst_error\n' >"$tsv"

total=0 pass=0
while IFS=$'\t' read -r name kind path; do
    [ -n "$name" ] || continue
    total=$((total + 1))
    clog="$OUT/logs/$name.check.log" tlog="$OUT/logs/$name.tree.log"
    printf '%-32s ' "$name" >&2

    if cargo check -p "$name" --target "$TARGET" --no-default-features --lib --message-format short \
        >"$clog" 2>&1 \
        || { [ "$kind" = bin ] && cargo check -p "$name" --target "$TARGET" --no-default-features \
            --message-format short >"$clog" 2>&1; }; then
        check=pass pass=$((pass + 1))
    else
        check=fail
    fi

    # Every crate cargo could not compile blocks this one ("self" when it is the crate itself).
    # cargo builds in parallel, so all of them are listed, not just the first to fail.
    blocked_by="$(sed -n 's/^error: could not compile `\([^`]*\)`.*/\1/p' "$clog" \
        | sed "s/^$name\$/self/" | sort -u | paste -sd, - || true)"
    if [ "$check" = fail ] && [ -z "$blocked_by" ]; then
        blocked_by="(resolve)"
    fi
    first_error="$(grep -m1 -E '^(error|[^ ]+:[0-9]+:[0-9]+: error)' "$clog" | grep -v 'could not compile' \
        | sed -E 's#^[^ ]*/registry/src/[^/]+/##; s#^'"$ROOT"'/##' | cut -c1-200 | tr '\t' ' ' || true)"
    [ "$check" = pass ] && first_error=""

    native=""
    if cargo tree -p "$name" -e normal --target "$TARGET" --no-default-features --prefix none \
        --format '{p}' >"$tlog" 2>&1; then
        native="$(awk '{print $1}' "$tlog" | sort -u | grep -E "$NATIVE_RE" | paste -sd, - || true)"
    else
        native="(tree failed)"
    fi
    [ "$kind" = proc-macro ] && native="(host)"

    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$name" "$kind" "$path" "$check" "${blocked_by:-}" \
        "${native:-}" "${first_error:-}" >>"$tsv"
    echo "$check${blocked_by:+  blocked by $blocked_by}" >&2
done <<<"$members"

{
    echo "# Portability audit — \`$TARGET\`, \`--no-default-features\`"
    echo
    echo "Generated by \`scripts/portability-audit.sh\` on $(git rev-parse --short HEAD)"
    echo "with $(rustc --version). $pass of $total crates pass \`cargo check\`."
    echo
    echo "| Crate | Kind | Check | Blocked by | Native deps in wasm32 tree | First error |"
    echo "|-------|------|-------|-----------|-----------------------------|-------------|"
    tail -n +2 "$tsv" | while IFS=$'\t' read -r name kind path check blocked native err; do
        err="${err//|/\\|}"
        echo "| \`$name\` | $kind | $check | ${blocked:-—} | ${native:-—} | ${err:+\`$err\`} |"
    done
} >"$OUT/table.md"

echo "portability-audit: $pass/$total pass; table: ${OUT#"$ROOT"/}/table.md" >&2
