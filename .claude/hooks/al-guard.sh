#!/usr/bin/env bash
# Copyright 2026 Maxwell McCormick
# SPDX-License-Identifier: Apache-2.0
#
# AssemblyLine PreToolUse guard for Bash. Subagents run unattended, so the
# commands that would damage the host or publish work are blocked here, not
# left to prompt wording.
#
# Rules come from $CLAUDE_PROJECT_DIR/.claude/assembly-line.guard, one per line:
#   <deny ERE><TAB><unless ERE or -><TAB><reason>
# A command is blocked when it matches a deny pattern and does not match that
# rule's unless pattern. Exit 2 blocks the call and shows the reason to Claude.
set -uo pipefail

input=$(cat)
cmd=$(printf '%s' "$input" | jq -r '.tool_input.command // empty' 2>/dev/null)
[ -z "$cmd" ] && exit 0

rules="${CLAUDE_PROJECT_DIR:-.}/.claude/assembly-line.guard"
[ -f "$rules" ] || exit 0

while IFS=$'\t' read -r deny unless reason || [ -n "${deny:-}" ]; do
    case "$deny" in ''|'#'*) continue ;; esac
    if printf '%s' "$cmd" | grep -Eq -- "$deny"; then
        if [ -n "${unless:-}" ] && [ "$unless" != "-" ] &&
            printf '%s' "$cmd" | grep -Eq -- "$unless"; then
            continue
        fi
        echo "AssemblyLine guard blocked this command: ${reason:-matched $deny}" >&2
        exit 2
    fi
done < "$rules"
exit 0
