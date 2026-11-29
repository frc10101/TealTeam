#!/usr/bin/env bash
# Run everything CI runs, locally. Same order, same failures.
#
#   ./check.sh            full run
#   ./check.sh --fast     skip the wasm builds (still runs fmt, clippy, tests)
#   ./check.sh --browser  full run, then the app in a real headless Chromium
#                         (needs Chromium, Node and sqlite3; a few minutes)
set -euo pipefail

fast=false
browser=false
for arg in "$@"; do
  case "$arg" in
    --fast) fast=true ;;
    --browser) browser=true ;;
    *) echo "unknown option: $arg" >&2; exit 2 ;;
  esac
done

step() { printf '\n\033[1;36m==> %s\033[0m\n' "$1"; }

step "Formatting"
cargo fmt --all --check

step "Clippy"
cargo clippy --workspace --all-targets -- -D warnings

# The browser's scripts, read by TypeScript and left as they are. CI always
# runs this; here a machine without Node skips it, and says so.
step "Scripts (type check)"
if command -v npm > /dev/null || [[ -n "${CI:-}" ]]; then
  deploy/check-js.sh
else
  printf '\033[1;33mskipped: Node is not installed, so the scripts were not checked\033[0m\n'
fi

# The offline client (C14), before the tests so they and the binary embed
# it, the way a Pi's build does. Installs wasm-bindgen's CLI the first time.
if [[ "$fast" == false ]]; then
  step "Offline client bundle (tt-client + wasm-bindgen)"
  deploy/build-client.sh
fi

step "Tests"
cargo test --workspace

# Build the actual binary too. `cargo test` builds a *test* binary; without this
# a stale target/debug/tt-web can pass every check and still be the old code.
step "Binary"
cargo build --workspace

if [[ "$fast" == false ]]; then
  step "wasm32 boundary (tt-core, tt-templates, tt-pages)"
  if ! rustup target list --installed | grep -qx wasm32-unknown-unknown; then
    echo "installing wasm32-unknown-unknown..."
    rustup target add wasm32-unknown-unknown
  fi
  cargo build -p tt-core -p tt-templates -p tt-pages --target wasm32-unknown-unknown

  # Its own run: cargo unifies features across one build, and tt-upstream's
  # chrono "clock" would hide that same leak into tt-core.
  step "wasm32 upstream clients (tt-upstream)"
  cargo build -p tt-upstream --target wasm32-unknown-unknown

  # tt-client, the browser's repo (C4) and the worker's pages (C5), was
  # built for wasm32 on its own by the client bundle step above.
fi

if [[ "$browser" == true ]]; then
  step "Browser tests"
  crates/tt-web/tests/browser/run-all.sh
fi

printf '\n\033[1;32mAll checks passed.\033[0m\n'
