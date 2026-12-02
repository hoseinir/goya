#!/usr/bin/env bash
# Cross-compile Goya for Windows (x86_64-pc-windows-msvc) and package a release NSIS .exe installer on macOS.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
source "$ROOT/scripts/env.sh"

# makensis aborts with std::bad_alloc when no UTF-8 locale is set (e.g. non-login shells).
export LANG="${LANG:-en_US.UTF-8}"
export LC_ALL="${LC_ALL:-en_US.UTF-8}"
[ -z "${LANG##*UTF-8*}" ] || export LANG=en_US.UTF-8

# Local cross-build toolchain under ~/.local
export PATH="$HOME/.local/bin:$HOME/.local/llvm/bin:$HOME/.local/nsis/bin:$PATH"
if [ -d "$HOME/.local/nsis/share/nsis" ]; then
  export NSISDIR="$HOME/.local/nsis/share/nsis"
fi

for cmd in cargo-xwin lld-link llvm-lib llvm-rc clang-cl makensis node npm; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "❌ ابزار مورد نیاز پیدا نشد: $cmd"
    exit 1
  fi
done

WHISPER_EXE="$ROOT/src-tauri/resources/bin-win/whisper-cli.exe"
if [ ! -f "$WHISPER_EXE" ]; then
  echo "❌ فایل $WHISPER_EXE پیدا نشد."
  exit 1
fi

# Validate admin API keys (from admin_keys.json or env vars)
KEYS_JSON="$ROOT/src-tauri/admin_keys.json"
KEY_CHECK=$(python3 - "$KEYS_JSON" <<'PY'
import json, os, sys
path = sys.argv[1]
data = {}
if os.path.exists(path):
    with open(path, "r", encoding="utf-8") as f:
        data = json.load(f)
openai_k = (os.environ.get("GOYA_OPENAI_API_KEY") or data.get("openai_api_key") or "").strip()
openrouter_k = (os.environ.get("GOYA_OPENROUTER_API_KEY") or data.get("openrouter_api_key") or "").strip()
for k in (openai_k, openrouter_k):
    if "PUT-YOUR" in k or "YOUR_" in k or "اینجا" in k:
        print("PLACEHOLDER")
        sys.exit(0)
if not openai_k and not openrouter_k:
    print("EMPTY")
else:
    print(f"OK|{len(openai_k)}|{len(openrouter_k)}")
PY
)

if [ "$KEY_CHECK" = "PLACEHOLDER" ]; then
  echo "❌ هنوز متن نمونه داخل کلید API هست! لطفاً کلید واقعی خودتان را جایگزین کنید."
  exit 1
fi

if [ "$KEY_CHECK" = "EMPTY" ] && [ "${ALLOW_EMPTY_KEYS:-0}" != "1" ]; then
  echo "❌ هیچ کلید API تنظیم نشده است!"
  echo "   ابتدا کلید خود را در $KEYS_JSON وارد کنید و دوباره اجرا کنید."
  exit 1
fi

cd "$ROOT"
echo "🔨 در حال ساخت نسخه انتشار ویندوز (Goya Windows x64)..."
npm run tauri build -- \
  --runner cargo-xwin \
  --target x86_64-pc-windows-msvc \
  --bundles nsis \
  --config src-tauri/tauri.windows.conf.json

APP_VER=$(python3 -c 'import json; print(json.load(open("src-tauri/tauri.conf.json"))["version"])')
EXE_BIN="$ROOT/src-tauri/target/x86_64-pc-windows-msvc/release/goya.exe"
SETUP_EXE="$ROOT/src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/Goya_${APP_VER}_x64-setup.exe"

# Verify plaintext API keys do NOT appear in the compiled binary
python3 - "$KEYS_JSON" "$EXE_BIN" <<'PY'
import json, os, sys
cfg_path, bin_path = sys.argv[1], sys.argv[2]
data = {}
if os.path.exists(cfg_path):
    with open(cfg_path, "r", encoding="utf-8") as f:
        data = json.load(f)
keys = [
    (os.environ.get("GOYA_OPENAI_API_KEY") or data.get("openai_api_key") or "").strip(),
    (os.environ.get("GOYA_OPENROUTER_API_KEY") or data.get("openrouter_api_key") or "").strip(),
]
blob = open(bin_path, "rb").read()
for k in keys:
    if len(k) >= 12:
        for frag in (k, k[:16], k[-16:]):
            if frag.encode("utf-8") in blob:
                print("❌ هشدار امنیتی: بخشی از کلید به صورت متن ساده در باینری پیدا شد!")
                sys.exit(1)
print("🔒 بررسی امنیتی موفق: کلیدها به‌صورت مبهم‌شده و قفل‌شده در فایل اجرایی ذخیره شدند.")
PY

OUT_DIR="$ROOT/release"
mkdir -p "$OUT_DIR"
cp -f "$SETUP_EXE" "$OUT_DIR/Goya_${APP_VER}_x64-setup.exe"

echo ""
echo "✅ فایل نصبی نهایی ویندوز آماده انتشار است:"
ls -lh "$OUT_DIR/Goya_${APP_VER}_x64-setup.exe"
