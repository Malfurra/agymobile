#!/usr/bin/env bash
set -euo pipefail

PROFILE="${1:-lite}"

echo "[1/4] Compiling rust-core (libvscore.so) for arm64-v8a..."
cargo ndk -t arm64-v8a -p 26 -o android/app/src/main/jniLibs build --release -p vscore

echo "[2/4] Preparing native dependencies (profile=${PROFILE})..."
node scripts/fetch-native-deps.mjs --abi arm64-v8a --profile "${PROFILE}"

echo "[3/4] Verifying Web UI assets..."
if [[ ! -d "android/app/src/main/assets/vscode-web" ]]; then
  echo "Web assets not found. Running scripts/fetch-vscode-web.sh..."
  bash scripts/fetch-vscode-web.sh
fi

echo "[4/4] Building signed ARM64 Release APK via Gradle..."
cd android
chmod +x gradlew || true
./gradlew assembleArm64Release

APK_SRC="app/build/outputs/apk/arm64/release/app-arm64-release.apk"
if [[ -f "${APK_SRC}" ]]; then
  mkdir -p ../dist
  cp "${APK_SRC}" ../dist/Singularity-arm64.apk
  echo "Build complete! Signed APK located at: dist/Singularity-arm64.apk"
else
  echo "Build complete! Check: android/app/build/outputs/apk/arm64/release/"
fi
