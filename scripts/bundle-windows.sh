#!/usr/bin/env bash
# Cross-compile Xade for Windows x86_64 on Linux (the GNU target with mingw-w64) and pack
# Xade-windows-x86_64.zip into $1 (default: ./dist). CI builds the release with this on a
# Linux runner; scripts/bundle-windows.ps1 is the native build on a Windows machine.
# Needs: rustup target x86_64-pc-windows-gnu, mingw-w64 (gcc-mingw-w64-x86-64-posix and
# binutils-mingw-w64-x86-64 on Debian/Ubuntu) and zip.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST_DIR="${1:-$ROOT/dist}"
TARGET=x86_64-pc-windows-gnu
GCC=x86_64-w64-mingw32-gcc-posix
ARCHIVE="$DEST_DIR/Xade-windows-x86_64.zip"

for tool in "$GCC" zip; do
  command -v "$tool" >/dev/null || { echo "Missing $tool (see the header of this script)." >&2; exit 1; }
done
rustup target list --installed | grep -qx "$TARGET" || rustup target add "$TARGET"

echo "Building xade for $TARGET (release)..."
export CC_x86_64_pc_windows_gnu="$GCC"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$GCC"
cargo build --release --locked --target "$TARGET" -p xade --manifest-path "$ROOT/Cargo.toml"

mkdir -p "$DEST_DIR"
rm -f "$ARCHIVE"
zip -j -q "$ARCHIVE" "$ROOT/target/$TARGET/release/xade.exe"
echo "Wrote $ARCHIVE"
