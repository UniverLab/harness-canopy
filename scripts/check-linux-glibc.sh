#!/usr/bin/env bash
# Gate the published Linux binary on the glibc 2.35 floor (Debian 12,
# Ubuntu 22.04): the highest GLIBC symbol the binary needs must be at
# most GLIBC_2.35, and --version/--help must run under bookworm (2.36).
# Usage: check-linux-glibc.sh <binary>; any failure exits nonzero.
set -euo pipefail

bin="${1:?usage: check-linux-glibc.sh <binary>}"
[ -x "$bin" ] || { echo "error: not executable: $bin" >&2; exit 1; }
command -v objdump >/dev/null || { echo "error: objdump not found" >&2; exit 1; }

dyn=$(objdump -T "$bin" 2>/dev/null || true)
max=$(echo "$dyn" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -Vu | tail -n 1 || true)
[ -n "$max" ] || { echo "error: no GLIBC requirement readable in $bin" >&2; exit 1; }
echo "max required glibc: $max"
[ "$(printf '%s\n' "$max" GLIBC_2.35 | sort -Vu | tail -n 1)" = GLIBC_2.35 ] \
  || { echo "error: $bin needs $max, floor is GLIBC_2.35" >&2; exit 1; }

command -v docker >/dev/null || { echo "error: docker not found" >&2; exit 1; }
dir=$(cd "$(dirname "$bin")" && pwd)
for flag in --version --help; do
  docker run --rm -v "$dir:/pkg" debian:bookworm-slim "/pkg/$(basename "$bin")" "$flag" \
    || { echo "error: $bin $flag failed under debian:bookworm-slim" >&2; exit 1; }
done
