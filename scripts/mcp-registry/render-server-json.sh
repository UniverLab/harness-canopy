#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -lt 3 ] || [ -z "${1:-}" ] || [ -z "${2:-}" ]; then
  echo "usage: $0 <tag> <out> <target>:<sha256>..." >&2
  exit 1
fi

tag="$1"
out="$2"
shift 2
version="${tag#v}"

if [ -z "$version" ]; then
  echo "error: version is empty for tag: $tag" >&2
  exit 1
fi

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmpl="$script_dir/server.json.tmpl"

if [ ! -f "$tmpl" ]; then
  echo "error: template not found: $tmpl" >&2
  exit 1
fi

packages=""
first=1
for entry in "$@"; do
  if [[ "$entry" != *:* ]]; then
    echo "error: invalid target:sha256 argument: $entry" >&2
    exit 1
  fi
  target="${entry%%:*}"
  sha256="$(printf '%s' "${entry#*:}" | tr 'A-F' 'a-f')"
  if [ -z "$target" ] || [[ ! "$sha256" =~ ^[0-9a-f]{64}$ ]]; then
    echo "error: invalid target or sha256 in argument: $entry" >&2
    exit 1
  fi

  pkg=$(cat <<EOF
    {
      "registryType": "mcpb",
      "identifier": "https://github.com/UniverLab/harness-canopy/releases/download/${tag}/canopy-mcp-${tag}-${target}.mcpb",
      "fileSha256": "${sha256}",
      "transport": {
        "type": "stdio"
      }
    }
EOF
)
  if [ "$first" -eq 1 ]; then
    packages="$pkg"
    first=0
  else
    packages="${packages},"$'\n'"${pkg}"
  fi
done

content="$(<"$tmpl")"
content="${content//\{\{VERSION\}\}/$version}"
content="${content//\{\{PACKAGES\}\}/$packages}"

mkdir -p "$(dirname "$out")"
printf '%s\n' "$content" > "$out"
