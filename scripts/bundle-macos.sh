#!/usr/bin/env bash
# Build Xade in release mode and install it as /Applications/Xade.app (or $1).
# Uses only macOS built-ins (sips, iconutil) plus cargo.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST_DIR="${1:-/Applications}"
APP="$DEST_DIR/Xade.app"
VERSION="$(grep -m1 '^version' "$ROOT/apps/desktop/Cargo.toml" | cut -d'"' -f2)"

echo "Building xade $VERSION (release)..."
cargo build --release -p xade --manifest-path "$ROOT/Cargo.toml"

echo "Building xade-shell (release)..."
cargo build --release -p xade-shell-bin --manifest-path "$ROOT/Cargo.toml"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

echo "Making icon..."
ICONSET="$WORK/Xade.iconset"
mkdir -p "$ICONSET"
SRC="$ROOT/assets/xade-icon-app.png"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" "$SRC" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  [ "$d" -le 512 ] && sips -z "$d" "$d" "$SRC" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
cp "$SRC" "$ICONSET/icon_256x256@2x.png"
cp "$SRC" "$ICONSET/icon_512x512.png"
iconutil -c icns "$ICONSET" -o "$WORK/Xade.icns"

echo "Assembling $APP..."
STAGE="$WORK/Xade.app"
mkdir -p "$STAGE/Contents/MacOS" "$STAGE/Contents/Resources"
cp "$ROOT/target/release/xade" "$STAGE/Contents/MacOS/xade"
chmod 755 "$STAGE/Contents/MacOS/xade"
mkdir -p "$STAGE/Contents/MacOS/shell"
cp "$ROOT/target/release/xade-shell" "$STAGE/Contents/MacOS/shell/bash"
chmod 755 "$STAGE/Contents/MacOS/shell/bash"
cp "$WORK/Xade.icns" "$STAGE/Contents/Resources/Xade.icns"
cp "$ROOT/LICENSE" "$STAGE/Contents/Resources/LICENSE"
cp "$ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/Contents/Resources/THIRD_PARTY_NOTICES.md"
cat > "$STAGE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Xade</string>
  <key>CFBundleDisplayName</key><string>Xade</string>
  <key>CFBundleIdentifier</key><string>com.github.juliomatcom.xade</string>
  <key>CFBundleExecutable</key><string>xade</string>
  <key>CFBundleIconFile</key><string>Xade</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.3</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key><string>Xade uses your local network to connect your phone to Remote Relay sessions without any cloud server.</string>
  <key>NSMicrophoneUsageDescription</key><string>Xade uses your microphone to turn your speech into text on this Mac. Audio is transcribed locally and never leaves your device.</string>
</dict>
</plist>
EOF

# A hardened-runtime app gets only silence from the microphone without this entitlement.
cat > "$WORK/entitlements.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.device.audio-input</key><true/>
</dict>
</plist>
EOF

# Voice input runs whisper.cpp's `whisper-cli`: build the pinned release as one static,
# Metal-accelerated program beside Xade, so dictation works with nothing to install. Without
# cmake (or if the build fails) the app is still made and falls back to a `whisper-cli` on PATH.
WHISPER_TAG="b5907"
WHISPER_SHA256="6896da37782405144d9c26160d51bac9eca265dfe6b15c744b25342aa46fd56b"
build_whisper() {
  local src="$WORK/whisper-src" build="$WORK/whisper-build"
  mkdir -p "$src" &&
    curl -fsSL --retry 5 --retry-all-errors --retry-delay 2 \
      "https://github.com/ggml-org/whisper.cpp/archive/refs/tags/$WHISPER_TAG.tar.gz" -o "$WORK/whisper.tar.gz" &&
    [ "$(shasum -a 256 "$WORK/whisper.tar.gz" | cut -d' ' -f1)" = "$WHISPER_SHA256" ] &&
    tar -xzf "$WORK/whisper.tar.gz" -C "$src" --strip-components=1 &&
    cmake -S "$src" -B "$build" -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF \
      -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DCMAKE_OSX_DEPLOYMENT_TARGET=13.3 \
      -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_EXAMPLES=ON >/dev/null &&
    cmake --build "$build" --config Release --target whisper-cli -j "$(sysctl -n hw.ncpu)" >/dev/null &&
    cp "$build/bin/whisper-cli" "$STAGE/Contents/MacOS/whisper-cli" &&
    cp "$src/LICENSE" "$STAGE/Contents/Resources/whisper.cpp-LICENSE"
}
if command -v cmake >/dev/null 2>&1; then
  echo "Building whisper-cli $WHISPER_TAG (voice input)..."
  if ! build_whisper; then
    rm -f "$STAGE/Contents/MacOS/whisper-cli" "$STAGE/Contents/Resources/whisper.cpp-LICENSE"
    echo "warning: could not build whisper-cli; voice input will need whisper-cpp installed (brew install whisper-cpp)." >&2
    if [ -n "${CI:-}" ]; then exit 1; fi
  fi
else
  echo "warning: cmake not found, so whisper-cli is not bundled; voice input will need whisper-cpp installed (brew install whisper-cpp)." >&2
  if [ -n "${CI:-}" ]; then exit 1; fi
fi

# Seal Info.plist and resources; the linker-only signature alone breaks Gatekeeper.
xattr -cr "$STAGE"
IDENTITY="${CODESIGN_IDENTITY:--}"
SHELL_BIN="$STAGE/Contents/MacOS/shell/bash"
if [ "$IDENTITY" = "-" ]; then
  if [ -f "$STAGE/Contents/MacOS/whisper-cli" ]; then
    codesign --force --sign - "$STAGE/Contents/MacOS/whisper-cli"
  fi
  codesign --force --sign - "$SHELL_BIN"
  codesign --force --deep --sign - "$STAGE"
else
  if [ -f "$STAGE/Contents/MacOS/whisper-cli" ]; then
    codesign --force --options runtime --timestamp --sign "$IDENTITY" "$STAGE/Contents/MacOS/whisper-cli"
  fi
  codesign --force --options runtime --timestamp --sign "$IDENTITY" "$SHELL_BIN"
  codesign --force --deep --options runtime --timestamp --entitlements "$WORK/entitlements.plist" --sign "$IDENTITY" "$STAGE"
fi
codesign --verify --deep --strict "$STAGE"

rm -rf "$APP"
mv "$STAGE" "$APP"
echo "Installed $APP"
echo "Open it once from Launchpad or Spotlight, then right-click its Dock icon > Options > Keep in Dock."
