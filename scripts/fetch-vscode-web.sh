#!/usr/bin/env bash
set -euo pipefail

ASSETS_ROOT="android/app/src/main/assets"
OUT_DIR="${ASSETS_ROOT}/vscode-web"
AGY_OUT_DIR="${ASSETS_ROOT}/agy"
JNILIBS_DIR="android/app/src/main/jniLibs/arm64-v8a"
AGY_NATIVE_DEST="${JNILIBS_DIR}/libagy.so"

echo "[1/3] Bundling standalone 1:1 Antigravity 2.0 Mobile Web App..."
rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR"

for required in web-app/index.html web-app/antigravity.css web-app/antigravity.js web-app/termux-terminal.js web-patches/mobile-bridge.js; do
  if [[ ! -f "$required" ]]; then
    echo "[ERROR] Missing required frontend asset: $required" >&2
    exit 1
  fi
done

cp web-app/index.html "$OUT_DIR/index.html"
cp web-app/antigravity.css "$OUT_DIR/antigravity.css"
cp web-app/antigravity.js "$OUT_DIR/antigravity.js"
cp web-app/termux-terminal.js "$OUT_DIR/termux-terminal.js"
cp web-patches/mobile-bridge.js "$OUT_DIR/mobile-bridge.js"

echo "[2/3] Verifying native Antigravity CLI (agy) runtime..."
AGY_XZ_DEST="android/app/src/arm64/assets/agy-bin/agy.bin.xz"
if [[ -f "$AGY_XZ_DEST" ]]; then
  echo "[OK] Compressed ARM64 agy binary ready at $AGY_XZ_DEST ($(du -h "$AGY_XZ_DEST" | cut -f1))"
elif [[ -f "$AGY_NATIVE_DEST" ]]; then
  chmod 0755 "$AGY_NATIVE_DEST"
  echo "[OK] Native ARM64 agy binary ready at $AGY_NATIVE_DEST"
elif [[ "${ALLOW_MISSING_AGY:-0}" != "1" ]]; then
  echo "[WARN] Native agy binary not present at $AGY_XZ_DEST or $AGY_NATIVE_DEST (run node scripts/fetch-native-deps.mjs first)." >&2
fi

echo "[3/3] Brotli-compressing Antigravity Mobile assets..."
if command -v brotli >/dev/null 2>&1; then
  for f in "$OUT_DIR/antigravity.css" "$OUT_DIR/antigravity.js" "$OUT_DIR/termux-terminal.js" "$OUT_DIR/mobile-bridge.js"; do
    brotli -q 11 -f -o "${f}.br" "$f"
  done
  echo "[OK] Brotli pre-compression complete."
else
  echo "[WARN] brotli not found in PATH; serving uncompressed assets."
fi

ls -lh "$OUT_DIR"
echo "[DONE] Antigravity 2.0 Mobile bundle ready at $OUT_DIR"
