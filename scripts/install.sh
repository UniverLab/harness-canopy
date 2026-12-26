#!/bin/sh
# install.sh — download and install canopy from GitHub Releases
# Usage: curl -fsSL https://install.univerlab.org/canopy | sh
# The address redirects to this script on GitHub.
set -eu

REPO="UniverLab/harness-canopy"
BINARY="canopy"
INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"
# Minisign public key signing canopy releases (key id 2A96676A759C3943).
PUBLIC_KEY="RWRDOZx1ameWKtWCHDVp3YmIsBiJszM2U4SJbCMkZ8/iSkW9Pi1yWzDD"

info() { printf '  \033[1;34m%s\033[0m %s\n' "$1" "$2"; }
error() { printf '  \033[1;31merror:\033[0m %s\n' "$1" >&2; exit 1; }

# --- detect OS ---
OS="$(uname -s)"
case "$OS" in
  Linux*)  OS_TARGET="unknown-linux-gnu" ;;
  Darwin*) OS_TARGET="apple-darwin" ;;
  *)       error "Unsupported OS: $OS (only Linux and macOS are supported)" ;;
esac

# --- detect arch ---
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64)   ARCH_TARGET="x86_64" ;;
  arm64|aarch64)   ARCH_TARGET="aarch64" ;;
  *)               error "Unsupported architecture: $ARCH" ;;
esac

TARGET="${ARCH_TARGET}-${OS_TARGET}"
info "platform" "$TARGET"

TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

# ============================================================
# 1. Install canopy
# ============================================================

# --- resolve version ---
if [ -n "${VERSION:-}" ]; then
  TAG="v$VERSION"
  info "version" "$TAG (pinned)"
else
  # Prefer the releases/latest redirect (not rate-limited; GitHub resolves
  # it to the newest non-draft, non-prerelease tag). api.github.com is only
  # a fallback (60 anonymous requests/hour per IP). Every curl below is
  # silent (2>/dev/null) so no `curl: (22)` line ever reaches the user.
  TAG=$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest" 2>/dev/null | rev | cut -d'/' -f1 | rev)
  if [ -z "$TAG" ]; then
    API_JSON="$TMPDIR/releases.json"
    if HTTP_CODE=$(curl -fSL -w '%{http_code}' -o "$API_JSON" "https://api.github.com/repos/$REPO/releases" 2>/dev/null); then
      TAG=$(grep -i '"tag_name"' "$API_JSON" | grep -v 'prerelease.*true' | head -1 | cut -d'"' -f4)
    elif [ "$HTTP_CODE" = "403" ]; then
      error "GitHub rate limit reached — try again in an hour"
    else
      error "Could not reach GitHub to resolve the latest release (HTTP ${HTTP_CODE:-000})"
    fi
  fi
  [ -z "$TAG" ] && error "Could not resolve latest stable release"
  info "version" "$TAG (latest stable)"
fi

# --- download ---
ARCHIVE="${BINARY}-${TAG}-${TARGET}.tar.gz"
URL="https://github.com/$REPO/releases/download/${TAG}/${ARCHIVE}"

info "download" "$URL"
HTTP_CODE=$(curl -fSL -w '%{http_code}' -o "$TMPDIR/$ARCHIVE" "$URL" 2>/dev/null) || true
[ "$HTTP_CODE" = "200" ] || error "Download failed (HTTP $HTTP_CODE). Check that $TAG exists for $TARGET at:\n  $URL"

# --- tools for the verification ---
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{ print $1 }'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{ print $1 }'
  else
    error "No sha256 tool found (need sha256sum or shasum) — cannot verify checksum"
  fi
}

# Sets MINISIGN to the minisign on PATH. Without one, downloads the official
# build to the temporary folder for this run only: its SHA-256 is pinned here,
# so nothing that differs from it ever runs.
ensure_minisign() {
  if command -v minisign >/dev/null 2>&1; then
    MINISIGN="minisign"
    return
  fi
  HINT="Install minisign with your package manager and run this again, or set CANOPY_ALLOW_UNSIGNED=1 to skip the signature"
  case "$OS" in
    Linux*)
      MS_VERSION="0.12"
      MS_ASSET="minisign-$MS_VERSION-linux.tar.gz"
      MS_SHA="9a599b48ba6eb7b1e80f12f36b94ceca7c00b7a5173c95c3efc88d9822957e73" ;;
    *)
      # 0.11 is the last build that runs on Intel and Apple silicon.
      MS_VERSION="0.11"
      MS_ASSET="minisign-$MS_VERSION-macos.zip"
      MS_SHA="e7c410ae8b8960d7087392472b040bda9b2f307c76df0384ac37f9ad103fc893" ;;
  esac
  MS_DIR="$TMPDIR/minisign-tool"
  mkdir -p "$MS_DIR"
  info "minisign" "not installed, using a temporary copy to verify the signature"
  curl -fsSL -o "$MS_DIR/$MS_ASSET" "https://github.com/jedisct1/minisign/releases/download/$MS_VERSION/$MS_ASSET" 2>/dev/null \
    || error "Could not download minisign. $HINT"
  MS_ACTUAL="$(sha256_of "$MS_DIR/$MS_ASSET")"
  [ "$MS_ACTUAL" = "$MS_SHA" ] || error "The minisign download does not match its pinned checksum. $HINT"
  case "$OS" in
    Linux*)
      tar xzf "$MS_DIR/$MS_ASSET" -C "$MS_DIR" 2>/dev/null || error "Could not unpack minisign. $HINT"
      MINISIGN="$MS_DIR/minisign-linux/$ARCH_TARGET/minisign" ;;
    *)
      unzip -qo "$MS_DIR/$MS_ASSET" -d "$MS_DIR" 2>/dev/null || error "Could not unpack minisign. $HINT"
      MINISIGN="$MS_DIR/minisign" ;;
  esac
  chmod +x "$MINISIGN" 2>/dev/null || error "Could not prepare minisign. $HINT"
}

# --- verify signature + checksum ---
# The release signs SHA256SUMS.txt with minisign (key above, trusted comment
# `canopy <tag>`), and the archive's SHA-256 must match its checksums entry.
# Set CANOPY_ALLOW_UNSIGNED=1 to skip signature verification (the checksum is
# still verified). Anything else missing or mismatched is fatal.
SUMS_URL="https://github.com/$REPO/releases/download/${TAG}/SHA256SUMS.txt"
MINISIG_URL="https://github.com/$REPO/releases/download/${TAG}/SHA256SUMS.txt.minisig"
curl -fsSL -o "$TMPDIR/SHA256SUMS.txt" "$SUMS_URL" 2>/dev/null || error "Checksum file SHA256SUMS.txt not found for $TAG"
if [ "${CANOPY_ALLOW_UNSIGNED:-}" = "1" ]; then
  printf '  \033[1;33mWARNING:\033[0m CANOPY_ALLOW_UNSIGNED=1, skipping signature verification\n' >&2
else
  ensure_minisign
  curl -fsSL -o "$TMPDIR/SHA256SUMS.txt.minisig" "$MINISIG_URL" 2>/dev/null || error "Signature file SHA256SUMS.txt.minisig not found for $TAG (this release is unsigned)"
  "$MINISIGN" -Vm "$TMPDIR/SHA256SUMS.txt" -P "$PUBLIC_KEY" || error "Signature verification failed for $TAG"
  grep -qx "trusted comment: canopy $TAG" "$TMPDIR/SHA256SUMS.txt.minisig" || error "Trusted comment mismatch in SHA256SUMS.txt.minisig (expected 'canopy $TAG')"
fi
EXPECTED=$(awk -v f="$ARCHIVE" '$2 == f { print $1 }' "$TMPDIR/SHA256SUMS.txt" | head -1)
[ -n "$EXPECTED" ] || error "No checksum listed for $ARCHIVE in SHA256SUMS.txt"
ACTUAL="$(sha256_of "$TMPDIR/$ARCHIVE")"
[ "$ACTUAL" = "$EXPECTED" ] || error "Checksum mismatch for $ARCHIVE (expected $EXPECTED, got $ACTUAL)"
info "checksum" "verified"

# --- extract ---
tar xzf "$TMPDIR/$ARCHIVE" -C "$TMPDIR"
[ -f "$TMPDIR/$BINARY" ] || error "Binary not found in archive"

# --- install ---
mkdir -p "$INSTALL_DIR"
mv "$TMPDIR/$BINARY" "$INSTALL_DIR/$BINARY"
chmod +x "$INSTALL_DIR/$BINARY"
info "installed" "$INSTALL_DIR/$BINARY"

# ============================================================
# 2. Ensure PATH
# ============================================================

PATHS_TO_ADD=""
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) PATHS_TO_ADD="$INSTALL_DIR" ;;
esac

if [ -n "$PATHS_TO_ADD" ]; then
  for dir in $PATHS_TO_ADD; do
    export PATH="$dir:$PATH"
  done

  for profile in "$HOME/.bashrc" "$HOME/.zshrc" "$HOME/.profile"; do
    if [ -f "$profile" ]; then
      for dir in $PATHS_TO_ADD; do
        if ! grep -q "export PATH=\"$dir:\$PATH\"" "$profile" 2>/dev/null; then
          printf '\n# Added by canopy installer\nexport PATH="%s:$PATH"\n' "$dir" >> "$profile"
          info "updated" "$profile"
        fi
      done
    fi
  done
fi

# ============================================================
# 3. Verify
# ============================================================

info "done" "$($INSTALL_DIR/$BINARY --version 2>/dev/null || echo "$BINARY installed")"
echo ""
if [ "${CANOPY_NO_SETUP:-}" = "1" ]; then
  info "ready" "Run 'canopy setup' to finish setup."
elif [ -r /dev/tty ] && [ -w /dev/tty ] && (exec </dev/tty >/dev/tty) 2>/dev/null; then
  "$INSTALL_DIR/canopy" setup </dev/tty >/dev/tty 2>&1
else
  info "ready" "Run 'canopy setup' to finish setup."
fi
