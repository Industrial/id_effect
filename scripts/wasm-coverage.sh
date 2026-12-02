#!/usr/bin/env bash
# Line coverage of the browser (wasm32) suites, as lcov for Codecov (flag `wasm`).
#
# Browser-only code (id_effect_wasm, id_effect_platform_web, id_effect_rpc_client's transport-web,
# examples/wasm-counter, tests/rpc-web-interop) is compiled natively but only executed by the
# wasm-bindgen-test suites, so the native lcov (scripts/llvm-cov-nextest.sh) counts it as missed.
# This script measures it where it runs: in headless Chrome and Firefox (`WASM_COV_BROWSERS`,
# default `chrome firefox`; the profiles of both are merged, so a branch only one browser takes,
# such as Firefox opening a WebSocket whose server picked no subprotocol, is counted).
#
# Mechanism: wasm-bindgen-test's experimental coverage (wasm-bindgen guide, "wasm-bindgen-test >
# Coverage", https://wasm-bindgen.github.io/wasm-bindgen/wasm-bindgen-test/coverage.html; needs
# Rust nightly and wasm-bindgen-test >= 0.3.57). The test crates are built with
# `-Cinstrument-coverage -Zno-profiler-runtime --cfg=wasm_bindgen_unstable_test_coverage`;
# that cfg makes wasm-bindgen-test link minicov (LLVM's profiler runtime, compiled to wasm32 by
# its build script with `clang` and `llvm-ar`), and wasm-bindgen-test-runner writes one .profraw
# per test binary to LLVM_PROFILE_FILE, which cargo-llvm-cov sets and later merges and reports.
#
# Needs: a nightly rustc with the llvm-tools component, the wasm32-unknown-unknown target,
# cargo-llvm-cov, wasm-bindgen-cli at the Cargo.lock pin, chromedriver + Chrome/Chromium and
# geckodriver + Firefox (for the browsers asked for), and a clang/llvm-ar that can target wasm32
# (devenv: WASM_COV_LLVM_BIN, LLVM 22 like the nightly; CI: the runner's clang/llvm-ar). Run
# inside `devenv shell`:
#   bash scripts/wasm-coverage.sh               # writes lcov-wasm.info
#   WASM_COV_OUT=path.info bash scripts/wasm-coverage.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
OUT="${WASM_COV_OUT:-$ROOT/lcov-wasm.info}"
WORK="$ROOT/.tmp/wasm-coverage"
mkdir -p "$WORK"

# devenv's clang-unwrapped/llvm-ar (not on its PATH, so native builds keep the stdenv compiler).
if [ -n "${WASM_COV_LLVM_BIN:-}" ]; then
    export PATH="$WASM_COV_LLVM_BIN:$PATH"
fi
command -v clang >/dev/null || { echo "wasm-coverage: clang not on PATH (minicov needs it)" >&2; exit 1; }
BROWSERS="${WASM_COV_BROWSERS:-chrome firefox}"
for browser in $BROWSERS; do
    case "$browser" in
        chrome) driver=chromedriver ;;
        firefox) driver=geckodriver ;;
        *) echo "wasm-coverage: unknown browser $browser" >&2; exit 2 ;;
    esac
    command -v "$driver" >/dev/null || { echo "wasm-coverage: $driver not on PATH" >&2; exit 1; }
done
rustc -vV | grep -q '^release: .*nightly' \
    || { echo "wasm-coverage: needs a nightly rustc (-Zno-profiler-runtime); got $(rustc -V)" >&2; exit 1; }

# The files whose lines only a browser executes; the report keeps these and nothing else, so the
# upload adds browser hits to these files without touching what the native upload measures.
INCLUDE_REGEX='^(crates/id_effect_wasm/|crates/id_effect_platform_web/|crates/id_effect_rpc_client/src/transport/web/|examples/wasm-counter/|tests/rpc-web-interop/)'

unset CHROMEDRIVER GECKODRIVER
# The instrumented modules are larger and slower to load; under load the runner's default
# timeout reported "Failed to detect test as having been run" for wasm-counter.
export WASM_BINDGEN_TEST_TIMEOUT="${WASM_BINDGEN_TEST_TIMEOUT:-120}"
# minicov's build script picks `llvm-ar` for the archive; say so for cc-rs too.
export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-llvm-ar}"
# The guide's flags, plus `--unresolved-symbols=ignore-all`: every instrumented object references
# __llvm_profile_runtime, which only minicov defines, and minicov is linked only into binaries
# that use wasm-bindgen-test. The test binaries do, so they link the real runtime (the per-path
# check at the end fails if a suite recorded nothing); the other artifacts a test build links but
# never runs (wasm-counter's cdylib, rpc-web-interop's server bin built for wasm32) would fail to
# link without it.
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="-Cinstrument-coverage -Zno-profiler-runtime -Clink-args=--no-gc-sections --cfg=wasm_bindgen_unstable_test_coverage -Clink-arg=--unresolved-symbols=ignore-all"
target=wasm32-unknown-unknown

cargo llvm-cov clean --workspace

# rpc-web-interop: the native server (plain build, not instrumented) for the wasm client suites,
# their URL compiled in, as tests/rpc-web-interop/run.sh does.
native_target_dir="$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)"
cargo build --locked -p rpc_web_interop --bin rpc-web-interop-server
url_file="$WORK/url.$$"
rm -f "$url_file"
"$native_target_dir/debug/rpc-web-interop-server" --url-file "$url_file" --ttl-secs 900 &
server=$!
cleanup() {
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    rm -f "$url_file"
}
trap cleanup EXIT
for _ in $(seq 1 100); do
    [ -s "$url_file" ] && break
    kill -0 "$server" 2>/dev/null || { echo "wasm-coverage: the interop server exited" >&2; exit 1; }
    sleep 0.1
done
[ -s "$url_file" ] || { echo "wasm-coverage: the interop server did not start" >&2; exit 1; }
ID_EFFECT_RPC_INTEROP_URL="$(cat "$url_file")"
export ID_EFFECT_RPC_INTEROP_URL
# The test targets that hold wasm-bindgen tests, by name: a unit-test binary without any links no
# minicov and records no profile. The runner writes one profile per run (its pid in the name),
# so the browsers' profiles add up.
for browser in $BROWSERS; do
    case "$browser" in
        chrome) driver_env=CHROMEDRIVER=chromedriver ;;
        firefox) driver_env=GECKODRIVER=geckodriver ;;
    esac
    echo "wasm-coverage: $browser"
    suite() { env "$driver_env" cargo llvm-cov test --no-report --locked --target "$target" "$@"; }
    suite -p id_effect_wasm --test conformance
    suite -p id_effect_platform_web --lib --test browser --test worker
    suite -p wasm_counter --test counter
    log="$WORK/rpc-web-interop.$browser.log"
    suite -p rpc_web_interop --test browser --test faults 2>&1 | tee "$log"
    grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$log" \
        || { echo "wasm-coverage: no passing rpc-web-interop tests in $browser" >&2; exit 1; }
done
cleanup
trap - EXIT

profraws=$(find "$native_target_dir/llvm-cov-target" -maxdepth 1 -name '*.profraw' | wc -l)
echo "wasm-coverage: $profraws profraw files"

raw="$WORK/lcov-all.info"
cargo llvm-cov report --target "$target" --lcov --output-path "$raw"

# Keep the browser-only files; paths relative to the repository, as Codecov maps them.
awk -v root="$ROOT/" -v re="$INCLUDE_REGEX" '
    /^SF:/ { path = substr($0, 4); if (index(path, root) == 1) path = substr(path, length(root) + 1)
             keep = (path ~ re); if (keep) print "SF:" path; next }
    keep { print }
' "$raw" > "$OUT"

# Per-path summary of the `DA` lines (the ones Codecov reads; a hit count above 0 is covered),
# then the lines no browser run reached.
awk '
    /^SF:/ { f = substr($0, 4); split(f, p, "/"); key = p[1] "/" p[2]
             if (f ~ /^crates\/id_effect_rpc_client\/src\/transport\/web\//) key = "crates/id_effect_rpc_client/src/transport/web"
             missed = "" }
    /^DA:/ { split(substr($0, 4), d, ","); lf[key]++; tlf++
             if (d[2] > 0) { lh[key]++; tlh++ } else missed = missed " " d[1] }
    /^end_of_record/ { if (missed != "") printf "wasm-coverage:   missed %s:%s\n", f, missed }
    END {
        for (k in lf) printf "wasm-coverage: %-50s %5d/%-5d lines %6.2f%%\n", k, lh[k], lf[k], (lf[k] ? 100 * lh[k] / lf[k] : 0)
        printf "wasm-coverage: %-50s %5d/%-5d lines %6.2f%%\n", "TOTAL", tlh, tlf, (tlf ? 100 * tlh / tlf : 0)
        # A suite whose binary did not link the runtime (or did not run) shows up as no hits.
        for (k in lf) if (lh[k] == 0) { printf "wasm-coverage: no lines hit under %s\n", k > "/dev/stderr"; bad = 1 }
        exit bad
    }
' "$OUT"
[ -s "$OUT" ] || { echo "wasm-coverage: $OUT is empty" >&2; exit 1; }
echo "wasm-coverage: wrote $OUT"
