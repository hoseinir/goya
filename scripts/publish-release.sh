#!/usr/bin/env bash
# Build Goya Windows installer (with locked keys from src-tauri/admin_keys.json)
# and publish it to GitHub Releases.
#
# Usage:
#   bash scripts/publish-release.sh v0.1.0 "Initial release"
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_VER=$(python3 -c "import json; print(json.load(open('$ROOT/src-tauri/tauri.conf.json'))['version'])")
TAG="${1:-v${APP_VER}}"
NOTES="${2:-Goya ${TAG} release for Windows (x64) and macOS (Apple Silicon).}"

export PATH="$HOME/.local/gh/bin:$PATH"

if ! command -v gh >/dev/null 2>&1; then
  echo "❌ GitHub CLI (gh) پیدا نشد."
  exit 1
fi

# Build the Windows .exe installer (includes security check against plaintext keys)
bash "$ROOT/scripts/build-windows.sh"

WIN_EXE="$ROOT/release/Goya_${APP_VER}_x64-setup.exe"
if [ ! -f "$WIN_EXE" ]; then
  WIN_EXE="$(ls -t "$ROOT/release/"*-setup.exe 2>/dev/null | head -n 1 || true)"
fi
if [ ! -f "$WIN_EXE" ]; then
  echo "❌ فایل نصبی ویندوز پیدا نشد."
  exit 1
fi

ASSETS=("$WIN_EXE")
MAC_DMG="$ROOT/src-tauri/target/release/bundle/dmg/Goya_${APP_VER}_aarch64.dmg"
if [ ! -f "$MAC_DMG" ]; then
  MAC_DMG="$(ls -t "$ROOT/src-tauri/target/release/bundle/dmg/"*.dmg 2>/dev/null | head -n 1 || true)"
fi
if [ -n "$MAC_DMG" ] && [ -f "$MAC_DMG" ]; then
  ASSETS+=("$MAC_DMG")
fi

cd "$ROOT"
echo "🚀 در حال انتشار نسخه $TAG در GitHub Releases..."

if gh release view "$TAG" >/dev/null 2>&1; then
  echo "♻️  نسخه $TAG از قبل وجود دارد؛ فایل‌های نصبی جایگزین می‌شوند..."
  gh release upload "$TAG" "${ASSETS[@]}" --clobber
else
  gh release create "$TAG" "${ASSETS[@]}" \
    --title "Goya ${TAG}" \
    --notes "$NOTES"
fi

echo ""
echo "✅ انتشار در GitHub Releases انجام شد:"
gh release view "$TAG" --json url -q .url
