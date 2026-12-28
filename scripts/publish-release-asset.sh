#!/usr/bin/env bash
set -euo pipefail

# Publishes a single build artifact to the GitHub release v<version>, creating the release
# if no other platform job has created it yet. Safe to run concurrently across platforms
# because each job uploads a distinct asset filename.

ASSET="${1:?usage: publish-release-asset.sh <asset-path> <commit-sha>}"
SHA="${2:?usage: publish-release-asset.sh <asset-path> <commit-sha>}"

VERSION="$(grep -m1 '^version' apps/desktop/Cargo.toml | cut -d'"' -f2)"
TAG="v${VERSION}"

if ! gh release view "$TAG" >/dev/null 2>&1; then
  NOTES="$(mktemp)"
  trap 'rm -f "$NOTES"' EXIT
  ./scripts/release-notes.sh "$VERSION" \
    "Automated build of ${SHA}. Unsigned: on macOS, open Xade.app once then System Settings > Privacy & Security > Open Anyway (or use install.sh); on Windows, SmartScreen > More info > Run anyway." \
    >"$NOTES"
  if ! gh release create "$TAG" "$ASSET" \
    --target "$SHA" \
    --title "Xade $VERSION" \
    --notes-file "$NOTES"; then
    # Another platform job may have created the release at the same moment.
    gh release view "$TAG" >/dev/null 2>&1
    gh release upload "$TAG" "$ASSET" --clobber
  fi
else
  gh release upload "$TAG" "$ASSET" --clobber
fi
