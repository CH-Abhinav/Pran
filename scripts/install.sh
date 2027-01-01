#!/usr/bin/env bash
set -euo pipefail

REPO="${PRAN_REPO:-CH-Abhinav/Pran}"
INSTALL_DIR="${PRAN_INSTALL_DIR:-$HOME/.pran/bin}"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

OS="$(uname -s)"
ARCH="$(uname -m)"
if [ "$OS" != "Linux" ] || [ "$ARCH" != "x86_64" ]; then
  echo "error: prebuilt binary currently targets Linux x86_64 (found $OS $ARCH)."
  echo "Build from source with: cargo install --git https://github.com/$REPO"
  exit 1
fi

ARCHIVE="pran-linux-x86_64.tar.gz"
BASE_URL="https://github.com/$REPO/releases/latest/download"

echo "Downloading $ARCHIVE from $BASE_URL..."
curl -fsSL "$BASE_URL/$ARCHIVE" -o "$TMP_DIR/$ARCHIVE"
curl -fsSL "$BASE_URL/SHA256SUMS.txt" -o "$TMP_DIR/SHA256SUMS.txt"

echo "Verifying SHA-256 checksum..."
(cd "$TMP_DIR" && grep " $ARCHIVE\$" SHA256SUMS.txt | sha256sum -c -)

mkdir -p "$INSTALL_DIR"
tar -xzf "$TMP_DIR/$ARCHIVE" -C "$INSTALL_DIR"
chmod +x "$INSTALL_DIR/pran" "$INSTALL_DIR/pranc"

echo "Installed pran and pranc to $INSTALL_DIR"
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    for rc in "$HOME/.bashrc" "$HOME/.zshrc"; do
      if [ -f "$rc" ] && ! grep -q "$INSTALL_DIR" "$rc"; then
        printf '\nexport PATH="%s:$PATH"\n' "$INSTALL_DIR" >> "$rc"
      fi
    done
    echo "Added $INSTALL_DIR to PATH (restart your shell or run: export PATH=\"$INSTALL_DIR:\$PATH\")"
    ;;
esac
echo "Verify with: pran --help || pran test"
