#!/usr/bin/env bash
# Build the tt-web the event server runs: one binary with every page, script
# and stylesheet inside it.
#
#   deploy/build-release.sh
#
# Run it as yourself, not root.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

cargo build --release --locked -p tt-web

target="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
echo
echo "built $target/release/tt-web"
