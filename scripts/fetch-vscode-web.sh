#!/usr/bin/env bash
set -euo pipefail

OPENVSCODE_VERSION="${OPENVSCODE_VERSION:-1.95.3}"
WORK_DIR="$(mktemp -d)"
ASSETS_ROOT="android/app/src/main/assets"
OUT_DIR="${ASSETS_ROOT}/vscode-web"
AGY_OUT_DIR="${ASSETS_ROOT}/agy"
JNILIBS_DIR="android/app/src/main/jniLibs/arm64-v8a"
AGY_NATIVE_DEST="${JNILIBS_DIR}/libagy.so"

cleanup() { rm -rf "$WORK_DIR"; }
trap cleanup EXIT

inject_workbench_html() {
  local html_file="$1"
  [[ -f "$html_file" ]] || return 0
  if command -v node >/dev/null 2>&1; then
    node -e '
      const fs = require("fs");
      const file = process.argv[1];
      let html = fs.readFileSync(file, "utf8");
      if (!html.includes("agent-board.css")) {
        const tag = "<link rel=\"stylesheet\" href=\"/out/vs/code/browser/workbench/agent-board.css\">";
        html = html.includes("</head>") ? html.replace("</head>", tag + "\n</head>") : tag + "\n" + html;
      }
      if (!html.includes("mobile-bridge.js")) {
        const tag = "<script defer src=\"/out/vs/code/browser/workbench/mobile-bridge.js\"></script>";
        html = html.includes("</body>") ? html.replace("</body>", tag + "\n</body>") : html + "\n" + tag;
      }
      if (!html.includes("agent-board.js")) {
        const tag = "<script defer src=\"/out/vs/code/browser/workbench/agent-board.js\"></script>";
        html = html.includes("</body>") ? html.replace("</body>", tag + "\n</body>") : html + "\n" + tag;
      }
      fs.writeFileSync(file, html, "utf8");
    ' "$html_file"
  fi
}

strip_bloat() {
  local target_dir="$1"
  find "$target_dir" -type f \( -name "*.map" -o -name "*.d.ts" -o -name "LICENSE*" \) -delete
}

write_agy_manifest() {
  local source_kind="$1"
  local entrypoint="$2"
  local version="bundled"
  if [[ -f "${AGY_OUT_DIR}/package.json" ]] && command -v node >/dev/null 2>&1; then
    version="$(node -e 'const p=require(process.argv[1]); console.log(p.version || "bundled");' "${AGY_OUT_DIR}/package.json")"
  fi
  cat > "${AGY_OUT_DIR}/manifest.json" <<EOF
{
  "runtime": "node",
  "source": "${source_kind}",
  "version": "${version}",
  "entrypoint": "${entrypoint}"
}
EOF
}

resolve_agy_entrypoint() {
  local dir="$1"
  if [[ -f "${dir}/package.json" ]] && command -v node >/dev/null 2>&1; then
    local from_pkg
    from_pkg="$(node -e '
      const p = require(process.argv[1]);
      if (typeof p.bin === "string") console.log(p.bin);
      else if (p.bin && typeof p.bin === "object") console.log(p.bin.agy || Object.values(p.bin)[0] || "");
    ' "${dir}/package.json")"
    if [[ -n "$from_pkg" && -f "${dir}/${from_pkg}" ]]; then
      echo "$from_pkg"
      return 0
    fi
  fi
  for rel in bin/agy.js bin/agy.mjs bin/agy.cjs dist/cli.js dist/index.js cli.js index.js; do
    if [[ -f "${dir}/${rel}" ]]; then
      echo "$rel"
      return 0
    fi
  done
  return 1
}

bundle_agy_runtime() {
  mkdir -p "$JNILIBS_DIR" "$ASSETS_ROOT"

  if [[ -n "${AGY_CLI_NATIVE_BIN:-}" ]]; then
    if [[ ! -f "$AGY_CLI_NATIVE_BIN" ]]; then
      echo "[ERROR] AGY_CLI_NATIVE_BIN does not exist: $AGY_CLI_NATIVE_BIN" >&2
      exit 1
    fi
    if command -v readelf >/dev/null 2>&1 && ! readelf -h "$AGY_CLI_NATIVE_BIN" | grep -q "AArch64"; then
      echo "[ERROR] AGY_CLI_NATIVE_BIN is not an AArch64 ELF executable: $AGY_CLI_NATIVE_BIN" >&2
      exit 1
    fi
    cp "$AGY_CLI_NATIVE_BIN" "$AGY_NATIVE_DEST"
    chmod 0755 "$AGY_NATIVE_DEST"
    rm -rf "$AGY_OUT_DIR"
    echo "[OK] Bundled native AArch64 agy runtime at $AGY_NATIVE_DEST"
    return 0
  fi

  if [[ -f "$AGY_NATIVE_DEST" ]]; then
    chmod 0755 "$AGY_NATIVE_DEST"
    echo "[OK] Using existing native agy binary at $AGY_NATIVE_DEST"
    return 0
  fi

  if [[ -n "${AGY_CLI_DIR:-}" ]]; then
    if [[ ! -d "$AGY_CLI_DIR" ]]; then
      echo "[ERROR] AGY_CLI_DIR does not exist: $AGY_CLI_DIR" >&2
      exit 1
    fi
    rm -rf "$AGY_OUT_DIR"
    mkdir -p "$AGY_OUT_DIR"
    cp -a "${AGY_CLI_DIR}/." "$AGY_OUT_DIR/"
    strip_bloat "$AGY_OUT_DIR"
    local entry
    entry="$(resolve_agy_entrypoint "$AGY_OUT_DIR")" || {
      echo "[ERROR] Could not locate agy JS entrypoint inside $AGY_CLI_DIR" >&2
      exit 1
    }
    write_agy_manifest "local_dir" "$entry"
    echo "[OK] Bundled agy Node.js runtime from $AGY_CLI_DIR (entry: $entry)"
    return 0
  fi

  if [[ -n "${AGY_CLI_TARBALL:-}" ]]; then
    if [[ ! -f "$AGY_CLI_TARBALL" ]]; then
      echo "[ERROR] AGY_CLI_TARBALL does not exist: $AGY_CLI_TARBALL" >&2
      exit 1
    fi
    local agy_stage="${WORK_DIR}/agy-stage"
    mkdir -p "$agy_stage"
    tar -xzf "$AGY_CLI_TARBALL" -C "$agy_stage"
    local unpacked="$agy_stage"
    if [[ -d "${agy_stage}/package" ]]; then
      unpacked="${agy_stage}/package"
    fi
    rm -rf "$AGY_OUT_DIR"
    mkdir -p "$AGY_OUT_DIR"
    cp -a "${unpacked}/." "$AGY_OUT_DIR/"
    if [[ -f "${AGY_OUT_DIR}/package.json" && ! -d "${AGY_OUT_DIR}/node_modules" ]] && command -v npm >/dev/null 2>&1; then
      (cd "$AGY_OUT_DIR" && npm install --omit=dev --ignore-scripts --no-audit --no-fund)
    fi
    strip_bloat "$AGY_OUT_DIR"
    local entry
    entry="$(resolve_agy_entrypoint "$AGY_OUT_DIR")" || {
      echo "[ERROR] Could not locate agy JS entrypoint inside $AGY_CLI_TARBALL" >&2
      exit 1
    }
    write_agy_manifest "tarball" "$entry"
    echo "[OK] Bundled agy Node.js runtime from tarball (entry: $entry)"
    return 0
  fi

  if [[ -n "${AGY_NPM_PACKAGE:-}" ]]; then
    if ! command -v npm >/dev/null 2>&1; then
      echo "[ERROR] npm is required when AGY_NPM_PACKAGE is set" >&2
      exit 1
    fi
    local pack_dir="${WORK_DIR}/agy-npm"
    mkdir -p "$pack_dir"
    local tgz
    tgz="$(cd "$pack_dir" && npm pack "$AGY_NPM_PACKAGE" --silent | tail -n 1)"
    AGY_CLI_TARBALL="${pack_dir}/${tgz}"
    AGY_NPM_PACKAGE=""
    bundle_agy_runtime
    return 0
  fi

  if [[ -d "$AGY_OUT_DIR" ]] && resolve_agy_entrypoint "$AGY_OUT_DIR" >/dev/null 2>&1; then
    echo "[OK] Preserving existing agy Node.js bundle at $AGY_OUT_DIR"
    return 0
  fi

  if [[ "${ALLOW_MISSING_AGY:-0}" == "1" ]]; then
    echo "[WARN] agy runtime not supplied (ALLOW_MISSING_AGY=1). Provide one before release APK packaging."
    return 0
  fi

  echo "[ERROR] Missing Antigravity CLI (agy) runtime bundle." >&2
  echo "Supply one of the following and re-run:" >&2
  echo "  AGY_CLI_NATIVE_BIN=/path/to/agy-android-arm64  -> installs to $AGY_NATIVE_DEST" >&2
  echo "  AGY_CLI_DIR=/path/to/agy-node-package          -> installs to $AGY_OUT_DIR" >&2
  echo "  AGY_CLI_TARBALL=/path/to/agy.tgz               -> extracts to $AGY_OUT_DIR" >&2
  echo "  AGY_NPM_PACKAGE=<npm-package-spec>             -> packs via npm to $AGY_OUT_DIR" >&2
  echo "Or pass ALLOW_MISSING_AGY=1 to prepare only the VS Code Web bundle." >&2
  exit 1
}

echo "[1/6] Downloading OpenVSCode Server v${OPENVSCODE_VERSION} (linux-arm64)..."
ARCHIVE_URL="https://github.com/gitpod-io/openvscode-server/releases/download/openvscode-server-v${OPENVSCODE_VERSION}/openvscode-server-v${OPENVSCODE_VERSION}-linux-arm64.tar.gz"
curl -fL "$ARCHIVE_URL" -o "$WORK_DIR/vscode.tar.gz"

echo "[2/6] Extracting archive..."
tar -xzf "$WORK_DIR/vscode.tar.gz" -C "$WORK_DIR"
EXTRACTED_DIR="$(find "$WORK_DIR" -maxdepth 1 -type d -name "openvscode-server-*" | head -n 1)"

echo "[3/6] Stripping desktop binaries, source maps, and unused files..."
rm -rf "$EXTRACTED_DIR/node"
strip_bloat "$EXTRACTED_DIR"
find "$EXTRACTED_DIR" -type f -path "*/node_modules/*/build/*" -delete

echo "[4/6] Applying Open VSX product.json, mobile-bridge.js, and Agent Prompt Board assets..."
cp web-patches/product.json "$EXTRACTED_DIR/product.json"
WB_DIR="$EXTRACTED_DIR/out/vs/code/browser/workbench"
mkdir -p "$WB_DIR"
cp web-patches/mobile-bridge.js "$WB_DIR/mobile-bridge.js"
cp web-patches/agent-board.js "$WB_DIR/agent-board.js"
cp web-patches/agent-board.css "$WB_DIR/agent-board.css"
if [[ -f "$WB_DIR/workbench.js" ]] && command -v node >/dev/null 2>&1; then
  node scripts/patch-workbench.mjs "$WB_DIR/workbench.js"
fi
inject_workbench_html "$EXTRACTED_DIR/index.html"
inject_workbench_html "$WB_DIR/workbench.html"
inject_workbench_html "$WB_DIR/workbench-dev.html"

echo "[5/6] Pre-compressing browser assets with Brotli into ${OUT_DIR}..."
rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR"
cp -a "$EXTRACTED_DIR/." "$OUT_DIR/"

if command -v brotli >/dev/null 2>&1; then
  # Keep uncompressed Node.js runtime/exthost scripts and package manifests intact so libnode.so can execute them directly.
  find "$OUT_DIR" -type f \
    \( -name "*.js" -o -name "*.css" -o -name "*.json" -o -name "*.svg" -o -name "*.wasm" \) \
    ! -path "$OUT_DIR/node_modules/*" \
    ! -path "$OUT_DIR/extensions/*" \
    ! -path "$OUT_DIR/out/vs/workbench/api/node/*" \
    ! -name "bootstrap*.js" \
    ! -name "server-main.js" \
    ! -name "package.json" \
    ! -name "product.json" \
    -exec brotli -q 6 --rm {} +

  # Keep plain product.json alongside its Brotli variant for both server/exthost reads and browser fetches.
  brotli -q 6 --keep -f "$OUT_DIR/product.json"
fi

echo "[6/6] Bundling Antigravity CLI (agy) runtime..."
bundle_agy_runtime

echo "Done! VS Code Web bundle prepared at $OUT_DIR"
