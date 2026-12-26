#!/usr/bin/env bash
# PIL protocol gate: the protocol lives only in each harness global
# instruction file, never in repos. Fails when PIL protocol markers show
# up as live instructions in repo user-facing text.
#
# Scanned: docs/, skills/, .agents/, README.md and src user-facing text
# (*.md, including the embedded skill). Historical notes that say the
# protocol is retired stay allowed; only live copies fail.
#
# Override the tree root for fixture tests: PIL_GATE_ROOT=/tmp/fixture.
set -euo pipefail

root="${PIL_GATE_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
fail=0
report() { printf 'PIL gate: %s\n' "$*" >&2; fail=1; }

# 1. Retired sync tool names must never appear as live instructions.
# A hit counts as live unless its window says retired, so historical
# notes that name a retired tool stay allowed.
markers='sync_broadcast|sync_report_status|sync_get_context|sync_declare_intent'
while IFS= read -r hit; do
  [ -z "$hit" ] && continue
  file=${hit%%:*}
  rest=${hit#*:}
  lineno=${rest%%:*}
  if ! sed -n "$((lineno > 2 ? lineno - 2 : 1)),$((lineno + 2))p" "$file" \
    | grep -qi 'retir'; then
    report "retired sync marker: $hit"
  fi
done < <(grep -rnE --include='*.md' "$markers" \
  "$root/docs" "$root/skills" "$root/.agents" "$root/src" "$root/README.md" 2>/dev/null || true)

# 2. A "sync protocol" mention is live unless its window says retired.
while IFS= read -r hit; do
  [ -z "$hit" ] && continue
  file=${hit%%:*}
  rest=${hit#*:}
  lineno=${rest%%:*}
  if ! sed -n "$((lineno > 2 ? lineno - 2 : 1)),$((lineno + 2))p" "$file" \
    | grep -qi 'retir'; then
    report "live sync-protocol copy (no retired note nearby): $hit"
  fi
done < <(grep -rni --include='*.md' 'sync protocol' \
  "$root/docs" "$root/skills" "$root/.agents" "$root/src" "$root/README.md" 2>/dev/null || true)

if [ "$fail" -ne 0 ]; then
  exit 1
fi
printf 'PIL protocol gate ok\n'
