#!/usr/bin/env bash
# Run the browser tests: the app in a real headless Chromium, with the server
# started and stopped under it. `./check.sh --browser` and CI call this.
#
#   crates/tt-web/tests/browser/run-all.sh            every test below
#   crates/tt-web/tests/browser/run-all.sh outbox     only the ones named
#
# Needs Chromium (or Chrome), Node 20 or newer, and the sqlite3 shell. Builds
# the offline client bundle, tt-web, and tt-load first. Each test gets its own
# scratch folder, prints PASS or FAIL per check, and this script fails if any
# test fails, prints a FAIL, or prints no PASS at all.
#
# Two tests are not run here, because each needs several builds of the server
# side by side: service-worker.mjs and update-banner.mjs. Their headers say
# how to run them by hand.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../../.." && pwd)"
cd "$ROOT"

# Given a folder and the server's path.
WITH_BINARY=(agenda handoff offline-scouting outbox)
# Given a folder that already holds `tt-web` (and `tt-load`).
IN_FOLDER=(compare courier device-pages graph role-split snapshot storage-full)

SCRATCH="$(mktemp -d)"
trap 'rm -rf "$SCRATCH"' EXIT

# The tests start `chromium`. Where the browser has another name, or needs a
# flag (a CI runner has no user namespaces for its sandbox), give them a
# `chromium` of their own that passes it on.
browser=""
for name in chromium chromium-browser google-chrome google-chrome-stable; do
  if command -v "$name" > /dev/null; then browser="$(command -v "$name")"; break; fi
done
[[ -n "$browser" ]] || { echo "browser tests need Chromium or Chrome, and neither is installed" >&2; exit 2; }
for tool in node sqlite3; do
  command -v "$tool" > /dev/null || { echo "browser tests need $tool, which is not installed" >&2; exit 2; }
done
mkdir -p "$SCRATCH/bin"
printf '#!/bin/sh\nexec "%s" %s "$@"\n' "$browser" "${TT_CHROMIUM_FLAGS:-}" > "$SCRATCH/bin/chromium"
chmod +x "$SCRATCH/bin/chromium"
export PATH="$SCRATCH/bin:$PATH"

# The release bundle, as a Pi serves it: storage-full.mjs measures the shell
# against a quota, and the debug one is nearly three times the size.
deploy/build-client.sh
cargo build -p tt-web -p tt-load
TARGET="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/debug"

wanted=("$@")
[[ ${#wanted[@]} -gt 0 ]] || wanted=("${WITH_BINARY[@]}" "${IN_FOLDER[@]}")

failed=()
for test in "${wanted[@]}"; do
  printf '\n\033[1;36m==> browser: %s\033[0m\n' "$test"
  folder="$SCRATCH/$test"
  mkdir -p "$folder"
  if [[ " ${WITH_BINARY[*]} " == *" $test "* ]]; then
    args=("$folder" "$TARGET/tt-web")
  elif [[ " ${IN_FOLDER[*]} " == *" $test "* ]]; then
    cp "$TARGET/tt-web" "$TARGET/tt-load" "$folder/"
    args=("$folder")
  else
    echo "no such browser test: $test" >&2
    exit 2
  fi
  # No HTTPS listener, so no test takes port 8443. role-split follows /help's
  # link to the CA certificate, which only exists with one, on a port of its own.
  tls=off
  [[ "$test" == role-split ]] && tls=18443
  status=0
  out="$(TLS_PORT=$tls timeout 600 node --experimental-websocket "$HERE/$test.mjs" "${args[@]}" 2>&1)" || status=$?
  passes="$(grep -c '^PASS' <<< "$out" || true)"
  fails="$(grep -c '^FAIL' <<< "$out" || true)"
  if [[ $status -ne 0 || $fails -gt 0 || $passes -eq 0 ]]; then
    failed+=("$test")
    echo "$out"
    echo "FAILED: $test (exit $status, $passes passed, $fails failed)"
  else
    echo "$passes checks passed"
  fi
  # A test that died may have left its server or its browser running, on the
  # port the next one wants.
  pkill -f "$folder" 2> /dev/null || true
done

if [[ ${#failed[@]} -gt 0 ]]; then
  printf '\n\033[1;31mBrowser tests failed: %s\033[0m\n' "${failed[*]}"
  exit 1
fi
printf '\n\033[1;32mAll browser tests passed.\033[0m\n'
