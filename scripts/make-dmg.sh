#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/src-tauri/target/release/bundle/macos/Goya.app"
OUT_DIR="$ROOT/src-tauri/target/release/bundle/dmg"
DMG="$OUT_DIR/Goya_0.1.0_aarch64.dmg"
STAGE="$(mktemp -d /tmp/goya-dmg.XXXXXX)"

trap 'rm -rf "$STAGE"' EXIT

mkdir -p "$OUT_DIR"
cp -R "$APP" "$STAGE/Goya.app"
ln -s /Applications "$STAGE/Applications"

rm -f "$DMG"
hdiutil create \
  -volname "Goya" \
  -srcfolder "$STAGE" \
  -ov \
  -format UDZO \
  "$DMG"

echo "Built clean DMG: $DMG"
