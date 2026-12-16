#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 4 ] || [ -z "${1:-}" ] || [ -z "${2:-}" ] || [ -z "${3:-}" ] || [ -z "${4:-}" ]; then
  echo "usage: $0 <tag> <target> <archive> <out-dir>" >&2
  exit 1
fi

tag="$1"
target="$2"
archive="$3"
out_dir="$4"
version="${tag#v}"

if [ -z "$version" ]; then
  echo "error: version is empty for tag: $tag" >&2
  exit 1
fi

if [ ! -f "$archive" ]; then
  echo "error: archive not found: $archive" >&2
  exit 1
fi

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT

mkdir -p "$tmp_dir/extract" "$tmp_dir/bundle/server"
tar -xzf "$archive" -C "$tmp_dir/extract"

if [ -f "$tmp_dir/extract/canopy" ]; then
  bin_path="$tmp_dir/extract/canopy"
else
  bin_path="$(find "$tmp_dir/extract" -maxdepth 2 -type f -name canopy | head -n 1 || true)"
fi

if [ -z "$bin_path" ] || [ ! -f "$bin_path" ]; then
  echo "error: canopy binary not found in archive: $archive" >&2
  exit 1
fi

cp "$bin_path" "$tmp_dir/bundle/server/canopy"
chmod 0755 "$tmp_dir/bundle/server/canopy"

cat <<EOF > "$tmp_dir/bundle/manifest.json"
{
  "manifest_version": "0.3",
  "name": "canopy",
  "display_name": "Canopy",
  "version": "$version",
  "description": "Agent operations center over MCP: graphs, specs, queues, sessions and schedules for Claude Code, Codex and OpenCode.",
  "author": {
    "name": "UniverLab"
  },
  "repository": {
    "type": "git",
    "url": "https://github.com/UniverLab/harness-canopy"
  },
  "license": "MIT OR Apache-2.0",
  "server": {
    "type": "binary",
    "entry_point": "server/canopy",
    "mcp_config": {
      "command": "\${__dirname}/server/canopy",
      "args": ["bridge"]
    }
  }
}
EOF

mkdir -p "$out_dir"
bundle_name="canopy-mcp-${tag}-${target}.mcpb"
(cd "$tmp_dir/bundle" && zip -q -r "$tmp_dir/$bundle_name" manifest.json server/canopy)
mv -f "$tmp_dir/$bundle_name" "$out_dir/$bundle_name"

if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "$out_dir/$bundle_name" | awk '{print $1}'
else
  shasum -a 256 "$out_dir/$bundle_name" | awk '{print $1}'
fi
