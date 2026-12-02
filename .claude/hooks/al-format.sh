#!/usr/bin/env bash
# Copyright 2026 Maxwell McCormick
# SPDX-License-Identifier: Apache-2.0
#
# AssemblyLine PostToolUse formatter for Edit/Write. It formats only the file
# just edited, so the coder never fails a gate on formatting and never spends
# a review round on it. It never fails the tool call.
set -uo pipefail

f=$(jq -r '.tool_input.file_path // empty' 2>/dev/null)
[ -n "$f" ] && [ -f "$f" ] || exit 0

case "$f" in
*.rs)
    command -v rustfmt >/dev/null || exit 0
    # rustfmt alone defaults to the 2015 edition. Use the nearest Cargo.toml's
    # edition (workspace or package) so 2021/2024 syntax isn't misformatted.
    d=$(dirname "$f") edition=2021
    while [ "$d" != "/" ]; do
        if [ -f "$d/Cargo.toml" ] && e=$(grep -m1 -oE '^edition *= *"[0-9]+"' "$d/Cargo.toml"); then
            edition=$(printf '%s' "$e" | grep -oE '[0-9]+'); break
        fi
        d=$(dirname "$d")
    done
    rustfmt --edition "$edition" "$f" >/dev/null 2>&1 ;;
*.go) command -v gofmt >/dev/null && gofmt -w "$f" >/dev/null 2>&1 ;;
*.py) command -v ruff >/dev/null && ruff format -q "$f" >/dev/null 2>&1 ;;
esac
exit 0
