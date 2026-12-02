#!/usr/bin/env bash
# Cargo runner for wasm32-unknown-unknown (.cargo/config.toml): wasm-bindgen-test-runner, without
# the devenv shell's LD_LIBRARY_PATH. That path is for linking native code, and it makes the
# nix-wrapped Chromium and Firefox load the wrong libraries (Firefox: XPCOMGlueLoad error for
# libxul.so; Chrome: "Chrome instance exited").
unset LD_LIBRARY_PATH
exec wasm-bindgen-test-runner "$@"
