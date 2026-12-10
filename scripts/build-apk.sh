#!/usr/bin/env bash
set -euo pipefail

echo "[1/3] Compiling rust-core (libvscore.so) for arm64-v8a..."
cargo ndk -t arm64-v8a -p 26 -o android/app/src/main/jniLibs build --release -p vscore

echo "[2/3] Verifying VS Code Web assets..."
if [[ ! -d "android/app/src/main/assets/vscode-web" ]]; then
  echo "VS Code Web assets not found. Running scripts/fetch-vscode-web.sh..."
  bash scripts/fetch-vscode-web.sh
fi

echo "[3/3] Building Android APK via Gradle..."
cd android
chmod +x gradlew || true
./gradlew assembleRelease

echo "Build complete! APK located at: android/app/build/outputs/apk/release/"
