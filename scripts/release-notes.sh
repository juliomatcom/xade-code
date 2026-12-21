#!/usr/bin/env bash
# Prints the body of the GitHub release of a version: its CHANGELOG.md section, then a rule and
# the build note. The app's Update dialog shows what is above the rule.
# Usage: scripts/release-notes.sh <version> <build note>
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="$1"
NOTE="$2"

NOTES="$(awk -v version="$VERSION" '
  /^## / { on = ($2 == version); next }
  on && (NF || seen) { seen = 1; print }
' "$ROOT/CHANGELOG.md")"
[ -n "$NOTES" ] || { echo "CHANGELOG.md has no notes for $VERSION" >&2; exit 1; }

printf '%s\n\n---\n\n%s\n' "$NOTES" "$NOTE"
