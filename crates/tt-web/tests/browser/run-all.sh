#!/usr/bin/env bash
# Run the browser tests: the app in a real headless Chromium, with the server
# started and stopped under it. ./check.sh --browser calls this.
#
#   crates/tt-web/tests/browser/run-all.sh
#
# Needs chromium, node 20 or newer, and the sqlite3 shell. Builds tt-web
# first. Each test uses its own scratch folder and ports, prints PASS or FAIL
# per check, and this script fails if any test does.
#
# These tests hold for any season: they answer whatever the season file asks.
# graph.mjs and update-banner.mjs are not run here: they are written against
# the 2026 form and a two-build setup, and are run by hand (see each file).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../../.." && pwd)"
cd "$ROOT"

for tool in chromium node sqlite3; do
  command -v "$tool" > /dev/null || { echo "browser tests need $tool, which is not installed" >&2; exit 2; }
done

cargo build -p tt-web
BIN="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/debug/tt-web"
SCRATCH="$(mktemp -d)"
trap 'rm -rf "$SCRATCH"' EXIT

failed=0
for test in outbox saved-pages compare-saved agenda; do
  printf '\n\033[1;36m==> browser: %s\033[0m\n' "$test"
  mkdir -p "$SCRATCH/$test"
  if ! out="$(TLS_PORT=off timeout 300 node --experimental-websocket "$HERE/$test.mjs" "$SCRATCH/$test" "$BIN" 2>&1)"; then
    failed=1
    echo "$out"
    echo "FAILED: $test"
  else
    echo "$(grep -c '^PASS' <<< "$out") checks passed"
    grep '^FAIL' <<< "$out" && failed=1 || true
  fi
done
exit "$failed"
