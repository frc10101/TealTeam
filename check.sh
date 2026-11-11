#!/usr/bin/env bash
# Run everything CI runs, locally. Same order, same failures.
#
#   ./check.sh             formatting, lint, every Rust test, the build
#   ./check.sh --browser   all of that, then the app in a real browser
#
# If this passes, the change is safe to keep. If it fails, the last lines say
# which step and why. Run --browser before an event and after changing a
# page, a script in static/js/, or the service worker: it needs chromium,
# node and sqlite3, and takes a few minutes. (--fast is accepted and ignored.)
set -euo pipefail

browser=false
[[ "${1:-}" == "--browser" ]] && browser=true

step() { printf '\n\033[1;36m==> %s\033[0m\n' "$1"; }

step "Formatting"
cargo fmt --all --check

step "Clippy"
cargo clippy --workspace --all-targets -- -D warnings

step "Tests"
cargo test --workspace

# Build the actual binary too. `cargo test` builds a *test* binary; without this
# a stale target/debug/tt-web can pass every check and still be the old code.
step "Binary"
cargo build --workspace

if [[ "$browser" == true ]]; then
  step "Browser tests"
  crates/tt-web/tests/browser/run-all.sh
fi

printf '\n\033[1;32mAll checks passed.\033[0m\n'
