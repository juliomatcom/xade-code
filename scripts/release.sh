#!/usr/bin/env bash
# Builds this machine's Xade asset and attaches it to the GitHub release v<version>, without CI.
# Run it once per machine: a Mac builds Xade-macos-arm64.zip, Linux builds Xade-linux-<arch>.tar.gz.
# The first run creates the release, later runs add or replace their own asset.
# Needs gh (logged in), cargo, and a pushed HEAD. Usage: scripts/release.sh [--skip-checks]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

SKIP_CHECKS=0
[ "${1:-}" = "--skip-checks" ] && SKIP_CHECKS=1

VERSION="$(grep -m1 '^version' apps/desktop/Cargo.toml | cut -d'"' -f2)"
TAG="v$VERSION"
SHA="$(git rev-parse HEAD)"

[ -z "$(git status --porcelain)" ] || { echo "Working tree is not clean; commit or stash first." >&2; exit 1; }
git fetch -q origin main
git merge-base --is-ancestor "$SHA" origin/main ||
  { echo "HEAD $SHA is not on origin/main; push it first." >&2; exit 1; }

if [ "$SKIP_CHECKS" = 0 ]; then
  cargo fmt --all --check
  cargo clippy --locked --workspace --all-targets -- -D warnings
  cargo test --locked --workspace
  cargo test --locked -p xade --test e2e
fi

DIST="$ROOT/dist"
rm -rf "$DIST"
mkdir -p "$DIST"
case "$(uname -s)" in
  Darwin)
    ./scripts/bundle-macos.sh "$DIST"
    ditto -c -k --keepParent "$DIST/Xade.app" "$DIST/Xade-macos-arm64.zip"
    ASSET="$DIST/Xade-macos-arm64.zip"
    ;;
  Linux)
    ./scripts/bundle-linux.sh "$DIST"
    ASSET="$DIST/Xade-linux-$(uname -m).tar.gz"
    ;;
  *) echo "Unsupported OS: $(uname -s)" >&2; exit 1 ;;
esac
[ -f "$ASSET" ] || { echo "Missing $ASSET" >&2; exit 1; }

# gh calls retry: a flaky network should not throw away a finished build.
retry() {
  for attempt in 1 2 3 4 5; do
    "$@" && return 0
    echo "Attempt $attempt failed; retrying..." >&2
    sleep $((attempt * 5))
  done
  return 1
}

if gh release view "$TAG" >/dev/null 2>&1; then
  retry gh release upload "$TAG" "$ASSET" --clobber
else
  ./scripts/release-notes.sh "$VERSION" \
    "Local build of $SHA. Unsigned: on macOS, open Xade.app once then System Settings > Privacy & Security > Open Anyway (or use install.sh)." \
    >"$DIST/release-notes.md"
  retry gh release create "$TAG" "$ASSET" \
    --target "$SHA" \
    --title "Xade $VERSION" \
    --notes-file "$DIST/release-notes.md"
fi
echo "Released $(basename "$ASSET") to $TAG"
