#!/usr/bin/env bash
# Type-check the browser's scripts: crates/tt-web/static/js/*.js and the
# service worker, crates/tt-web/src/sw.js. `./check.sh` and CI call this.
#
# The scripts stay plain JavaScript that the server sends as written: nothing
# here builds or changes them. TypeScript only reads them, with the types
# their JSDoc comments give, and crates/tt-web/typecheck/ says what they share
# (pages.d.ts) and what the worker is handed (sw.d.ts). What it catches is a
# call to a function another script does not have, a form field or element
# used as the wrong kind, and a misspelt name.
#
# Needs Node 20 or newer with npm. Installs the pinned TypeScript the first
# time, into ~/.cache, beside nothing else.
set -euo pipefail

PIN=5.9.3

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOOLS="${XDG_CACHE_HOME:-$HOME/.cache}/tealteam/typescript-$PIN"
TSC="$TOOLS/node_modules/.bin/tsc"

if ! command -v npm > /dev/null; then
    echo "the script type check needs Node (with npm), which is not installed" >&2
    exit 2
fi
if [[ ! -x "$TSC" ]]; then
    echo "installing typescript $PIN into $TOOLS (once)..."
    mkdir -p "$TOOLS"
    npm install --prefix "$TOOLS" --no-save --no-audit --no-fund "typescript@$PIN" > /dev/null
fi

"$TSC" -p "$ROOT/crates/tt-web/typecheck/pages.json"
"$TSC" -p "$ROOT/crates/tt-web/typecheck/sw.json"
echo "scripts type-check"
