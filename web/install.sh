#!/usr/bin/env bash
set -euo pipefail

REPO="${PRAN_REPO:-CH-Abhinav/Pran}"
PRAN_HOME="${PRAN_HOME:-$HOME/.pran}"
BIN_DIR="$PRAN_HOME/bin"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

OS_RAW="$(uname -s)"
ARCH_RAW="$(uname -m)"

case "$OS_RAW" in
  Linux)  OS="linux" ;;
  Darwin) OS="macos" ;;
  *)
    echo "error: unsupported OS '$OS_RAW'. Supported: Linux, macOS."
    exit 1
    ;;
esac

case "$ARCH_RAW" in
  x86_64|amd64)  ARCH="x86_64" ;;
  arm64|aarch64) ARCH="arm64" ;;
  *)
    echo "error: unsupported architecture '$ARCH_RAW'."
    exit 1
    ;;
esac

if [ "$OS" = "linux" ] && [ "$ARCH" != "x86_64" ]; then
  echo "error: prebuilt Linux binaries currently target x86_64 (found $ARCH)."
  exit 1
fi
if [ "$OS" = "macos" ] && [ "$ARCH" != "arm64" ]; then
  echo "error: prebuilt macOS binaries currently target arm64 (found $ARCH)."
  exit 1
fi

# Resolve version tag (defaults to latest GitHub Release)
if [ -n "${PRAN_VERSION:-}" ]; then
  TAG="$PRAN_VERSION"
  BASE_URL="https://github.com/$REPO/releases/download/$TAG"
else
  TAG="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest" | sed 's|.*/||')"
  BASE_URL="https://github.com/$REPO/releases/download/$TAG"
fi

ARCHIVE="pran-${TAG}-${ARCH}-${OS}.tar.gz"
echo "Installing Pran $TAG ($ARCH-$OS) into $PRAN_HOME..."
echo "Downloading $ARCHIVE..."
curl -fsSL "$BASE_URL/$ARCHIVE" -o "$TMP_DIR/$ARCHIVE"
curl -fsSL "$BASE_URL/SHA256SUMS.txt" -o "$TMP_DIR/SHA256SUMS.txt"

echo "Verifying SHA-256 checksum..."
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && grep " ${ARCHIVE}\$" SHA256SUMS.txt | sha256sum -c -)
elif command -v shasum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && grep " ${ARCHIVE}\$" SHA256SUMS.txt | shasum -a 256 -c -)
else
  echo "warning: sha256sum/shasum not found; skipping checksum verification."
fi

mkdir -p "$PRAN_HOME"
tar -xzf "$TMP_DIR/$ARCHIVE" -C "$PRAN_HOME"
chmod +x "$BIN_DIR/pran" "$BIN_DIR/pranc"

EXPORT_LINE='export PATH="$HOME/.pran/bin:$PATH"'
if [ "$PRAN_HOME" != "$HOME/.pran" ]; then
  EXPORT_LINE="export PATH=\"$BIN_DIR:\$PATH\""
fi

UPDATED_RC=0
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *)
    for rc in "$HOME/.bashrc" "$HOME/.zshrc" "$HOME/.profile"; do
      if [ -f "$rc" ]; then
        if ! grep -Fq "$BIN_DIR" "$rc" && ! grep -Fq '$HOME/.pran/bin' "$rc"; then
          printf '\n# Pran compiler\n%s\n' "$EXPORT_LINE" >> "$rc"
          UPDATED_RC=1
        fi
      fi
    done
    ;;
esac

echo "Installed pran and pranc (+ prebuilt runtime libraries) to $PRAN_HOME"
if [ "$UPDATED_RC" -eq 1 ]; then
  echo "Added $BIN_DIR to PATH. Restart your shell or run:"
  echo "  $EXPORT_LINE"
fi
echo "Verify with: pran --version"
