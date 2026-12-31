#!/usr/bin/env bash
# Cross-compile Xade for Windows x86_64 on Linux (the GNU target with mingw-w64) and pack
# Xade-windows-x86_64.zip into $1 (default: ./dist). CI builds the release with this on a
# Linux runner; scripts/bundle-windows.ps1 is the native build on a Windows machine.
# Needs: rustup target x86_64-pc-windows-gnu, mingw-w64 (gcc-mingw-w64-x86-64-posix and
# binutils-mingw-w64-x86-64 on Debian/Ubuntu), Go (pinned in CI by shell-win/go.mod) and zip.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST_DIR="${1:-$ROOT/dist}"
TARGET=x86_64-pc-windows-gnu
GCC=x86_64-w64-mingw32-gcc-posix
ARCHIVE="$DEST_DIR/Xade-windows-x86_64.zip"

for tool in "$GCC" go zip; do
  command -v "$tool" >/dev/null || { echo "Missing $tool (see the header of this script)." >&2; exit 1; }
done
rustup target list --installed | grep -qx "$TARGET" || rustup target add "$TARGET"

echo "Building xade for $TARGET (release)..."
export CC_x86_64_pc_windows_gnu="$GCC"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$GCC"
cargo build --release --locked --target "$TARGET" -p xade --manifest-path "$ROOT/Cargo.toml"

echo "Building shell-win for Windows (Go)..."
SHELL_DIR="$ROOT/target/$TARGET/release/shell"
mkdir -p "$SHELL_DIR"
(cd "$ROOT/shell-win" && CGO_ENABLED=0 GOOS=windows GOARCH=amd64 go build -trimpath -ldflags "-s -w" -o "$SHELL_DIR/bash.exe" .)

mkdir -p "$DEST_DIR"
DEST_DIR="$(cd "$DEST_DIR" && pwd)"
ARCHIVE="$DEST_DIR/Xade-windows-x86_64.zip"
rm -f "$ARCHIVE"
cp "$ROOT/LICENSE" "$ROOT/target/$TARGET/release/LICENSE"
cp "$ROOT/THIRD_PARTY_NOTICES.md" "$ROOT/target/$TARGET/release/THIRD_PARTY_NOTICES.md"
(cd "$ROOT/target/$TARGET/release" && zip -q "$ARCHIVE" xade.exe shell/bash.exe LICENSE THIRD_PARTY_NOTICES.md)
echo "Wrote $ARCHIVE"
