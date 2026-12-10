#!/usr/bin/env bash
set -euo pipefail

JNILIBS_DIR="android/app/src/main/jniLibs/arm64-v8a"
mkdir -p "$JNILIBS_DIR"

echo "Checking jniLibs directory: $JNILIBS_DIR"
echo "Required ARM64 Android binaries:"
echo "  - $JNILIBS_DIR/libnode.so  (Node.js 20/22 LTS aarch64-linux-android)"
echo "  - $JNILIBS_DIR/librg.so    (Ripgrep aarch64-linux-android)"
echo "  - $JNILIBS_DIR/libgit.so   (Git aarch64-linux-android)"
echo "  - $JNILIBS_DIR/libbash.so  (Bash aarch64-linux-android)"

verify_elf_arm64() {
  local bin_path="$1"
  if [[ ! -f "$bin_path" ]]; then
    echo "[MISSING] $bin_path"
    return 1
  fi
  if command -v readelf >/dev/null 2>&1; then
    if ! readelf -h "$bin_path" | grep -q "AArch64"; then
      echo "[ERROR] $bin_path is NOT an AArch64 ELF binary!"
      return 1
    fi
  fi
  chmod 0755 "$bin_path"
  echo "[OK] Verified AArch64 binary: $bin_path ($(du -h "$bin_path" | cut -f1))"
}

for lib in libnode.so librg.so libgit.so libbash.so; do
  verify_elf_arm64 "$JNILIBS_DIR/$lib" || true
done
