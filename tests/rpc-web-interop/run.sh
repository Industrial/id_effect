#!/usr/bin/env bash
# The browser interop test of id_effect_rpc_client's `transport-web` (0.13.1 leaf e8).
#
# 1. builds and starts the native RPC server (`rpc-web-interop-server`) on an ephemeral loopback
#    port, and waits for it to write its URL;
# 2. runs tests/browser.rs (wasm32, wasm-bindgen-test-runner via .cargo/config.toml) with that URL
#    compiled in as ID_EFFECT_RPC_INTEROP_URL, in headless Chromium and then headless Firefox;
# 3. stops the server whatever happened (and the server stops itself after --ttl-secs anyway).
#
# Run inside `devenv shell` (chromium, chromedriver, firefox, geckodriver, wasm-bindgen-cli):
#   tests/rpc-web-interop/run.sh               # Chromium and Firefox
#   BROWSERS=chrome tests/rpc-web-interop/run.sh
#
# Fails when a browser's driver is missing (it never skips), or when the runner reports no test.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
BROWSERS="${BROWSERS:-chrome firefox}"
WORK="$ROOT/.tmp/rpc-web-interop"
mkdir -p "$WORK"
url_file="$WORK/url.$$"
rm -f "$url_file"

target_dir="$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)"
cargo build -p rpc_web_interop --bin rpc-web-interop-server
"$target_dir/debug/rpc-web-interop-server" --url-file "$url_file" --ttl-secs 900 &
server=$!
cleanup() {
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    rm -f "$url_file"
}
trap cleanup EXIT

for _ in $(seq 1 100); do
    [ -s "$url_file" ] && break
    kill -0 "$server" 2>/dev/null || { echo "rpc-web-interop: the server exited" >&2; exit 1; }
    sleep 0.1
done
[ -s "$url_file" ] || { echo "rpc-web-interop: the server did not start" >&2; exit 1; }
export ID_EFFECT_RPC_INTEROP_URL="$(cat "$url_file")"
echo "rpc-web-interop: server at $ID_EFFECT_RPC_INTEROP_URL"

for browser in $BROWSERS; do
    case "$browser" in
        chrome) driver=chromedriver; var=CHROMEDRIVER ;;
        firefox) driver=geckodriver; var=GECKODRIVER ;;
        *) echo "rpc-web-interop: unknown browser $browser" >&2; exit 2 ;;
    esac
    command -v "$driver" >/dev/null || { echo "rpc-web-interop: $driver not on PATH" >&2; exit 1; }
    log="$WORK/$browser.log"
    echo "rpc-web-interop: $browser"
    env "$var=$driver" cargo test -p rpc_web_interop --target wasm32-unknown-unknown --test browser --test faults \
        2>&1 | tee "$log"
    # The runner prints `test result: ok. N passed`; a build without the URL would pass vacuously.
    grep -Eq 'test result: ok\. [1-9][0-9]* passed' "$log" \
        || { echo "rpc-web-interop: no passing tests in $browser" >&2; exit 1; }
    if grep -q 'ID_EFFECT_RPC_INTEROP_URL is not set' "$log"; then
        echo "rpc-web-interop: the tests ran without the server URL" >&2
        exit 1
    fi
done
echo "rpc-web-interop: passed in $BROWSERS"
