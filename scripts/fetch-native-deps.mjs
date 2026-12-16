#!/usr/bin/env node
/**
 * Fetches Android-compatible native binaries (Termux ARM64/x86_64 developer
 * runtimes: Git+HTTPS, Bash, Node.js, Python 3, Go, Ripgrep + official Google
 * Antigravity CLI `agy`), patches versioned ELF SONAMEs for Android W^X jniLibs
 * compliance, verifies full DT_NEEDED closure, and packages stdlib archives into:
 *   - android/app/src/main/jniLibs/arm64-v8a/
 *   - android/app/src/bluestacks/jniLibs/x86_64/
 *   - android/app/src/main/assets/runtimes/ (python-stdlib.zip, py-dynload.json, go-stdlib.zip, npm.zip)
 *
 * Usage:
 *   node scripts/fetch-native-deps.mjs [--abi arm64-v8a|x86_64|all] [--profile lite|full]
 */
import cp from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { mapVersionedSoname, patchElfFile, readElfNeeded } from './patch-elf-sonames.mjs';

const TERMUX_BASE = 'https://packages-cf.termux.dev/apt/termux-main/';
const RUNTIMES_ASSET_DIR = 'android/app/src/main/assets/runtimes';

const LITE_TERMUX_PACKAGES = [
  'bash',
  'git',
  'ripgrep',
  'proot',
  'libtalloc',
  'libandroid-shmem',
  'tar',
  'gzip',
  'xz-utils',
  'liblzma',
  'busybox',
  'libacl',
  'attr',
  'libandroid-glob',
  'libandroid-selinux',
  'libc++',
  'openssl',
  'zlib',
  'libandroid-support',
  'libandroid-posix-semaphore',
  'libiconv',
  'readline',
  'ncurses',
  'ncurses-ui-libs',
  'pcre2',
  'libcurl',
  'libnghttp2',
  'libnghttp3',
  'libngtcp2',
  'libssh2',
  'libexpat',
  'zstd',
];

const FULL_TERMUX_PACKAGES = [
  ...LITE_TERMUX_PACKAGES,
  'nodejs-lts',
  'python',
  'golang',
  'c-ares',
  'libicu',
  'libsqlite',
  'libffi',
  'libbz2',
  'libcrypt',
  'gdbm',
];

const ANDROID_SYSTEM_LIBS = new Set([
  'libc.so',
  'libm.so',
  'libdl.so',
  'liblog.so',
  'libandroid.so',
  'libz.so',
  'libstdc++.so',
  'libGLESv2.so',
  'libEGL.so',
  'libjnigraphics.so',
  'libOpenSLES.so',
  'libmediandk.so',
  'libvulkan.so',
  'ld-android.so',
]);

const UBUNTU_BASE_INDEX_URL = 'https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release/';

const ABI_SPECS = {
  'arm64-v8a': {
    termuxArch: 'aarch64',
    ubuntuArch: 'arm64',
    goToolArch: 'android_arm64',
    xzFilter: '--arm64',
    jniDir: 'android/app/src/main/jniLibs/arm64-v8a',
    ubuntuAssetDir: 'android/app/src/arm64/assets/ubuntu',
    agyAssetDir: 'android/app/src/arm64/assets/agy-bin',
    agyManifest:
      'https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/android_arm64.json',
  },
  x86_64: {
    termuxArch: 'x86_64',
    ubuntuArch: 'amd64',
    goToolArch: 'android_amd64',
    xzFilter: '--x86',
    jniDir: 'android/app/src/bluestacks/jniLibs/x86_64',
    ubuntuAssetDir: 'android/app/src/bluestacks/assets/ubuntu',
    agyAssetDir: 'android/app/src/bluestacks/assets/agy-bin',
    agyManifest:
      'https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64_musl.json',
  },
};

function parseArgs(argv) {
  let abi = 'all';
  let profile = 'lite';
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--abi' && argv[i + 1]) {
      abi = argv[++i];
    } else if (argv[i] === '--profile' && argv[i + 1]) {
      profile = argv[++i];
    }
  }
  if (profile !== 'lite' && profile !== 'full') {
    throw new Error(`Unsupported --profile "${profile}". Expected lite or full.`);
  }
  let abis;
  if (abi === 'all') {
    abis = ['arm64-v8a', 'x86_64'];
  } else if (ABI_SPECS[abi]) {
    abis = [abi];
  } else {
    throw new Error(`Unsupported --abi "${abi}". Expected arm64-v8a, x86_64, or all.`);
  }
  return { abis, profile };
}

function run(cmd, args, opts = {}) {
  cp.execFileSync(cmd, args, { stdio: 'inherit', ...opts });
}

function downloadFile(url, destPath) {
  const curl = process.platform === 'win32' ? 'curl.exe' : 'curl';
  run(curl, ['-fsSL', '--retry', '3', '--retry-delay', '2', url, '-o', destPath]);
}

function fetchJson(url) {
  const curl = process.platform === 'win32' ? 'curl.exe' : 'curl';
  const out = cp.execFileSync(curl, ['-fsSL', '--retry', '3', url], { encoding: 'utf8' });
  return JSON.parse(out);
}

function extractDeb(debFile, rootDir, workDir) {
  if (process.platform === 'linux') {
    run('dpkg-deb', ['-x', debFile, rootDir]);
    return;
  }
  const arTool = process.env.LLVM_AR || 'ar';
  const tarTool = process.platform === 'win32' ? 'tar.exe' : 'tar';
  fs.mkdirSync(workDir, { recursive: true });
  run(arTool, ['x', debFile], { cwd: workDir });
  const dataTar = fs.readdirSync(workDir).find((f) => f.startsWith('data.tar.'));
  if (!dataTar) throw new Error(`No data.tar.* found in ${debFile}`);
  run(tarTool, ['-xf', path.join(workDir, dataTar), '-C', rootDir]);
}

function createZipFromDir(sourceDir, outZipPath) {
  fs.mkdirSync(path.dirname(outZipPath), { recursive: true });
  if (fs.existsSync(outZipPath)) fs.unlinkSync(outZipPath);
  if (process.platform === 'win32') {
    run('powershell.exe', [
      '-NoProfile',
      '-Command',
      `Compress-Archive -Path '${sourceDir.replace(/'/g, "''")}\\*' -DestinationPath '${outZipPath.replace(/'/g, "''")}' -Force`,
    ]);
  } else {
    run('zip', ['-rq', '-9', path.resolve(outZipPath), '.'], { cwd: sourceDir });
  }
}

function copyFilteredTree(srcDir, dstDir, filterFn) {
  fs.mkdirSync(dstDir, { recursive: true });
  for (const entry of fs.readdirSync(srcDir, { withFileTypes: true })) {
    const srcPath = path.join(srcDir, entry.name);
    const dstPath = path.join(dstDir, entry.name);
    if (!filterFn(entry.name, srcPath, entry.isDirectory())) continue;
    if (entry.isDirectory()) {
      copyFilteredTree(srcPath, dstPath, filterFn);
    } else if (entry.isFile()) {
      fs.copyFileSync(srcPath, dstPath);
    } else if (entry.isSymbolicLink()) {
      try {
        const real = fs.realpathSync(srcPath);
        const st = fs.statSync(real);
        if (st.isFile()) fs.copyFileSync(real, dstPath);
      } catch (_) {}
    }
  }
}

function sha512File(filePath) {
  const hash = crypto.createHash('sha512');
  const fd = fs.openSync(filePath, 'r');
  try {
    const buf = Buffer.allocUnsafe(1024 * 1024);
    let read = 0;
    while ((read = fs.readSync(fd, buf, 0, buf.length, null)) > 0) {
      hash.update(buf.subarray(0, read));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest('hex');
}

function findBinaryRecursive(dir, predicate) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      const found = findBinaryRecursive(full, predicate);
      if (found) return found;
    } else if (entry.isFile() && predicate(entry.name, full)) {
      return full;
    }
  }
  return null;
}

function isElf64File(filePath) {
  try {
    const fd = fs.openSync(filePath, 'r');
    try {
      const hdr = Buffer.alloc(6);
      if (fs.readSync(fd, hdr, 0, 6, 0) < 6) return false;
      return (
        hdr[0] === 0x7f &&
        hdr[1] === 0x45 &&
        hdr[2] === 0x4c &&
        hdr[3] === 0x46 &&
        hdr[4] === 2 &&
        hdr[5] === 1
      );
    } finally {
      fs.closeSync(fd);
    }
  } catch (_) {
    return false;
  }
}

function sha256File(filePath) {
  const hash = crypto.createHash('sha256');
  const fd = fs.openSync(filePath, 'r');
  try {
    const buf = Buffer.allocUnsafe(1024 * 1024);
    let read = 0;
    while ((read = fs.readSync(fd, buf, 0, buf.length, null)) > 0) {
      hash.update(buf.subarray(0, read));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest('hex');
}

function resolveLlvmStrip() {
  const androidHome = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT || '';
  if (androidHome) {
    const ndkRoot = path.join(androidHome, 'ndk');
    if (fs.existsSync(ndkRoot)) {
      const vers = fs.readdirSync(ndkRoot).sort().reverse();
      for (const v of vers) {
        for (const host of ['linux-x86_64', 'darwin-x86_64', 'darwin-arm64', 'windows-x86_64']) {
          const cand = path.join(ndkRoot, v, 'toolchains/llvm/prebuilt', host, 'bin', process.platform === 'win32' ? 'llvm-strip.exe' : 'llvm-strip');
          if (fs.existsSync(cand)) return cand;
        }
      }
    }
  }
  return null;
}

function stripElfUnneeded(stripTool, filePath) {
  if (!stripTool) return 0;
  try {
    const before = fs.statSync(filePath).size;
    cp.execFileSync(stripTool, ['--strip-unneeded', filePath], { stdio: 'pipe' });
    const after = fs.statSync(filePath).size;
    return Math.max(0, before - after);
  } catch (_) {
    return 0;
  }
}

function compressFileXz(srcPath, dstPath, xzFilter) {
  const partPath = `${dstPath}.part`;
  const runXz = (filterFlag) => {
    if (fs.existsSync(partPath)) fs.unlinkSync(partPath);
    const args = ['-T0'];
    if (filterFlag) args.push(filterFlag);
    // 32 MiB dictionary gives near-optimal LZMA2 ratio on ARM64/x86_64 binaries
    // while keeping decompression RAM capped at ~32 MiB on mobile devices.
    args.push('--lzma2=preset=9e,dict=32MiB', '-c', srcPath);
    const outFd = fs.openSync(partPath, 'w');
    let res;
    try {
      res = cp.spawnSync('xz', args, { stdio: ['ignore', outFd, 'pipe'] });
    } finally {
      fs.closeSync(outFd);
    }
    return res;
  };

  let res = runXz(xzFilter);
  if ((res.error || res.status !== 0) && xzFilter) {
    console.warn(`[warn] xz rejected ${xzFilter}, retrying without BCJ filter...`);
    res = runXz(null);
  }
  if (res.error) {
    if (fs.existsSync(partPath)) fs.unlinkSync(partPath);
    throw res.error;
  }
  if (res.status !== 0) {
    const errText = res.stderr ? res.stderr.toString('utf8').trim() : '';
    if (fs.existsSync(partPath)) fs.unlinkSync(partPath);
    throw new Error(`xz exited with status ${res.status}: ${errText}`);
  }
  if (fs.existsSync(dstPath)) fs.unlinkSync(dstPath);
  fs.renameSync(partPath, dstPath);
}

function fetchUbuntuRootfs(abi, spec, tmpRoot) {
  const curl = process.platform === 'win32' ? 'curl.exe' : 'curl';
  console.log(`\n[${abi}] Resolving latest Ubuntu 24.04 LTS (${spec.ubuntuArch}) base rootfs...`);
  const sumsText = cp.execFileSync(curl, ['-fsSL', '--retry', '3', `${UBUNTU_BASE_INDEX_URL}SHA256SUMS`], {
    encoding: 'utf8',
  });
  const suffix = `-base-${spec.ubuntuArch}.tar.gz`;
  const candidates = [];
  for (const line of sumsText.split(/\r?\n/)) {
    const m = line.trim().match(/^([0-9a-fA-F]{64})\s+\*?(\S+)$/);
    if (!m) continue;
    const [, sha256, filename] = m;
    if (filename.startsWith('ubuntu-base-24.04') && filename.endsWith(suffix)) {
      candidates.push({ sha256: sha256.toLowerCase(), filename });
    }
  }
  if (candidates.length === 0) {
    throw new Error(`[${abi}] Could not locate Ubuntu 24.04 ${spec.ubuntuArch} tarball in SHA256SUMS`);
  }
  candidates.sort((a, b) => a.filename.localeCompare(b.filename, undefined, { numeric: true }));
  const chosen = candidates[candidates.length - 1];
  const outDir = spec.ubuntuAssetDir;
  fs.mkdirSync(outDir, { recursive: true });
  const legacyGz = path.join(outDir, 'ubuntu-24.04-rootfs.tar.gz');
  if (fs.existsSync(legacyGz)) fs.unlinkSync(legacyGz);

  const outFile = path.join(outDir, 'ubuntu-24.04-rootfs.tar.xz');
  const dlGz = path.join(tmpRoot, chosen.filename);
  const rawTar = path.join(tmpRoot, `ubuntu-${abi}.tar`);

  const url = `${UBUNTU_BASE_INDEX_URL}${chosen.filename}`;
  console.log(`[${abi}] Downloading ${chosen.filename}...`);
  downloadFile(url, dlGz);
  const actual = sha256File(dlGz);
  if (actual !== chosen.sha256) {
    fs.unlinkSync(dlGz);
    throw new Error(
      `[${abi}] SHA-256 mismatch for ${chosen.filename}:\n  expected: ${chosen.sha256}\n  actual:   ${actual}`
    );
  }
  const gzSizeMb = (fs.statSync(dlGz).size / 1048576).toFixed(2);
  console.log(`[${abi}] SHA-256 verified (${gzSizeMb} MB .tar.gz). Recompressing with xz ${spec.xzFilter}...`);

  // Decompress .tar.gz to raw .tar and recompress with LZMA2 + arch BCJ filter (.tar.xz).
  // Avoids AAPT2's legacy `.gz` asset stripping and saves ~10 MB per APK.
  fs.writeFileSync(rawTar, zlib.gunzipSync(fs.readFileSync(dlGz)));
  compressFileXz(rawTar, outFile, spec.xzFilter);
  fs.unlinkSync(rawTar);
  fs.unlinkSync(dlGz);

  console.log(
    `[${abi}] Installed Ubuntu 24.04 rootfs -> ${outFile} (${(fs.statSync(outFile).size / 1048576).toFixed(2)} MB, down from ${gzSizeMb} MB .tar.gz).`
  );
}

function fetchAgyBinary(abi, spec, tmpRoot) {
  console.log(`\n[${abi}] Fetching official Antigravity CLI (agy) manifest...`);
  const manifest = fetchJson(spec.agyManifest);
  if (!manifest.url || !manifest.sha512) {
    throw new Error(`Invalid manifest from ${spec.agyManifest}`);
  }
  console.log(`[${abi}] Antigravity CLI v${manifest.version} -> ${manifest.url}`);
  const tgzPath = path.join(tmpRoot, `agy-${abi}.tar.gz`);
  downloadFile(manifest.url, tgzPath);

  const actualSha = sha512File(tgzPath);
  if (actualSha.toLowerCase() !== String(manifest.sha512).toLowerCase()) {
    throw new Error(
      `SHA-512 mismatch for ${manifest.url}:\n  expected: ${manifest.sha512}\n  actual:   ${actualSha}`
    );
  }
  console.log(`[${abi}] SHA-512 verified.`);

  const extractDir = path.join(tmpRoot, `agy-extract-${abi}`);
  fs.mkdirSync(extractDir, { recursive: true });
  const tarTool = process.platform === 'win32' ? 'tar.exe' : 'tar';
  run(tarTool, ['-xzf', tgzPath, '-C', extractDir]);

  const binPath = findBinaryRecursive(extractDir, (_name, full) => {
    const st = fs.statSync(full);
    return st.size >= 10 * 1024 * 1024 && isElf64File(full);
  });
  if (!binPath) {
    throw new Error(`Could not locate extracted agy executable inside ${extractDir}`);
  }

  // Remove any legacy uncompressed jniLibs/libagy.so to prevent duplication inside the APK
  const legacyJni = path.join(spec.jniDir, 'libagy.so');
  if (fs.existsSync(legacyJni)) {
    fs.unlinkSync(legacyJni);
  }

  fs.mkdirSync(spec.agyAssetDir, { recursive: true });
  const rawMb = (fs.statSync(binPath).size / 1048576).toFixed(2);
  const destXz = path.join(spec.agyAssetDir, 'agy.bin.xz');
  console.log(`[${abi}] Compressing agy (${rawMb} MB raw) with xz ${spec.xzFilter} (LZMA2 32 MiB dict)...`);
  compressFileXz(binPath, destXz, spec.xzFilter);
  const xzMb = (fs.statSync(destXz).size / 1048576).toFixed(2);
  console.log(`[${abi}] Installed compressed agy -> ${destXz} (${xzMb} MB, down from ${rawMb} MB raw)`);
}

function buildLibraryIndex(libDir) {
  const index = new Map();
  if (!fs.existsSync(libDir)) return index;
  for (const name of fs.readdirSync(libDir)) {
    const full = path.join(libDir, name);
    let real;
    try {
      real = fs.realpathSync(full);
    } catch (_) {
      continue;
    }
    let st;
    try {
      st = fs.statSync(real);
    } catch (_) {
      continue;
    }
    if (!st.isFile() || !isElf64File(real)) continue;
    index.set(name, real);
    const mapped = mapVersionedSoname(name);
    if (mapped && !index.has(mapped)) {
      index.set(mapped, real);
    }
  }
  return index;
}

function packagePythonStdlib(pythonLibDir, pyVersionName, tmpRoot) {
  const outZip = path.join(RUNTIMES_ASSET_DIR, 'python-stdlib.zip');
  if (fs.existsSync(outZip)) {
    return;
  }
  const stageDir = path.join(tmpRoot, 'py-stdlib-stage');
  const skipDirs = new Set([
    'test',
    'tests',
    'idlelib',
    'tkinter',
    'turtledemo',
    'ensurepip',
    '__pycache__',
    'lib-dynload',
    'site-packages',
    'venv',
  ]);
  copyFilteredTree(pythonLibDir, stageDir, (name, _full, isDir) => {
    if (isDir) {
      if (skipDirs.has(name) || name.startsWith('config-')) return false;
      return true;
    }
    if (name.endsWith('.pyc') || name.endsWith('.pyo') || name.endsWith('.a') || name.endsWith('.whl')) {
      return false;
    }
    return true;
  });
  createZipFromDir(stageDir, outZip);
  console.log(
    `[shared] Packaged ${pyVersionName} stdlib -> ${outZip} (${(fs.statSync(outZip).size / 1048576).toFixed(2)} MB)`
  );
}

function packageGoStdlib(goRootDir, tmpRoot) {
  const outZip = path.join(RUNTIMES_ASSET_DIR, 'go-stdlib.zip');
  if (fs.existsSync(outZip)) {
    return;
  }
  const stageDir = path.join(tmpRoot, 'go-stdlib-stage');
  fs.mkdirSync(stageDir, { recursive: true });

  const versionFile = path.join(goRootDir, 'VERSION');
  if (fs.existsSync(versionFile)) {
    fs.copyFileSync(versionFile, path.join(stageDir, 'VERSION'));
  }
  fs.writeFileSync(
    path.join(stageDir, 'go.env'),
    'CGO_ENABLED=0\nGOTOOLCHAIN=local\n',
    'utf8'
  );

  const srcDir = path.join(goRootDir, 'src');
  if (!fs.existsSync(srcDir)) {
    throw new Error(`Missing Go src directory in ${goRootDir}`);
  }
  copyFilteredTree(srcDir, path.join(stageDir, 'src'), (name, _full, isDir) => {
    if (isDir) {
      return name !== 'testdata' && name !== '.git';
    }
    if (name.endsWith('_test.go') || name === 'README.md' || name.endsWith('.syso')) {
      return false;
    }
    return true;
  });

  const pkgInclude = path.join(goRootDir, 'pkg/include');
  if (fs.existsSync(pkgInclude)) {
    copyFilteredTree(pkgInclude, path.join(stageDir, 'pkg/include'), () => true);
  }

  createZipFromDir(stageDir, outZip);
  console.log(
    `[shared] Packaged Go stdlib -> ${outZip} (${(fs.statSync(outZip).size / 1048576).toFixed(2)} MB)`
  );
}

function packageNpmCli(tmpRoot) {
  const outZip = path.join(RUNTIMES_ASSET_DIR, 'npm.zip');
  if (fs.existsSync(outZip)) {
    return;
  }
  const npmCmd = process.platform === 'win32' ? 'npm.cmd' : 'npm';
  const packDir = path.join(tmpRoot, 'npm-pack');
  fs.mkdirSync(packDir, { recursive: true });
  let tgzName;
  try {
    const stdout = cp.execFileSync(npmCmd, ['pack', 'npm@10', '--silent'], {
      cwd: packDir,
      encoding: 'utf8',
    });
    tgzName = stdout.trim().split(/\r?\n/).pop();
  } catch (err) {
    console.warn(`[warn] Could not pack npm@10 (${err.message}); skipping npm.zip`);
    return;
  }
  if (!tgzName) return;

  const extractDir = path.join(tmpRoot, 'npm-extract');
  fs.mkdirSync(extractDir, { recursive: true });
  const tarTool = process.platform === 'win32' ? 'tar.exe' : 'tar';
  run(tarTool, ['-xzf', path.join(packDir, tgzName), '-C', extractDir]);

  const pkgDir = path.join(extractDir, 'package');
  if (!fs.existsSync(path.join(pkgDir, 'bin/npm-cli.js'))) {
    throw new Error(`Extracted npm tarball missing bin/npm-cli.js in ${pkgDir}`);
  }

  const stageDir = path.join(tmpRoot, 'npm-stage');
  const skipDirs = new Set(['docs', 'man', 'tap-snapshots', '.github']);
  copyFilteredTree(pkgDir, stageDir, (name, _full, isDir) => {
    if (isDir) return !skipDirs.has(name);
    if (name.endsWith('.md') || name.endsWith('.map') || name.endsWith('.d.ts')) return false;
    return true;
  });

  createZipFromDir(stageDir, outZip);
  console.log(
    `[shared] Packaged npm CLI -> ${outZip} (${(fs.statSync(outZip).size / 1048576).toFixed(2)} MB)`
  );
}

function fetchTermuxBinaries(abi, spec, tmpRoot, pyDynloadManifest, profile) {
  const packages = profile === 'full' ? FULL_TERMUX_PACKAGES : LITE_TERMUX_PACKAGES;
  console.log(`\n[${abi}] Fetching Termux ${spec.termuxArch} Packages index (profile=${profile})...`);
  const stage = path.join(tmpRoot, `termux-${abi}`);
  const debsDir = path.join(stage, 'debs');
  const rootDir = path.join(stage, 'root');
  fs.mkdirSync(debsDir, { recursive: true });
  fs.mkdirSync(rootDir, { recursive: true });

  const indexGz = path.join(stage, 'Packages.gz');
  downloadFile(
    `${TERMUX_BASE}dists/stable/main/binary-${spec.termuxArch}/Packages.gz`,
    indexGz
  );
  const indexText = zlib.gunzipSync(fs.readFileSync(indexGz)).toString('utf8');
  const pkgs = new Map();
  for (const block of indexText.split(/\r?\n\r?\n/)) {
    const m = block.match(/^Package:\s*(.+)$/m);
    if (!m) continue;
    const get = (k) => (block.match(new RegExp(`^${k}:\\s*(.+)$`, 'm')) || [])[1] || '';
    pkgs.set(m[1].trim(), {
      name: m[1].trim(),
      file: get('Filename').trim(),
      size: Number(get('Size') || 0),
    });
  }

  for (const name of packages) {
    const pkg = pkgs.get(name);
    if (!pkg || !pkg.file) {
      throw new Error(`Package "${name}" not found in Termux ${spec.termuxArch} index`);
    }
    const debFile = path.join(debsDir, path.basename(pkg.file));
    console.log(
      `[${abi}] Downloading ${name} (${(pkg.size / 1048576).toFixed(2)} MB)...`
    );
    downloadFile(`${TERMUX_BASE}${pkg.file}`, debFile);
    extractDeb(debFile, rootDir, path.join(stage, `ar-${name}`));
  }

  const usr = path.join(rootDir, 'data/data/com.termux/files/usr');
  const binDir = path.join(usr, 'bin');
  const libDir = path.join(usr, 'lib');
  const libexecDir = path.join(usr, 'libexec');
  fs.mkdirSync(spec.jniDir, { recursive: true });

  const rootBinaries = [
    { src: path.join(binDir, 'bash'), dst: 'libbash.so' },
    { src: path.join(binDir, 'git'), dst: 'libgit.so' },
    { src: path.join(libexecDir, 'git-core/git-remote-http'), dst: 'libgitremotehttp.so' },
    { src: path.join(binDir, 'rg'), dst: 'librg.so' },
    { src: path.join(binDir, 'proot'), dst: 'libproot.so' },
    { src: path.join(libexecDir, 'proot/loader'), dst: 'libprootloader.so' },
    { src: path.join(binDir, 'tar'), dst: 'libtar.so' },
    { src: path.join(binDir, 'gzip'), dst: 'libgzip.so' },
    { src: path.join(binDir, 'xz'), dst: 'libxz.so' },
    { src: path.join(binDir, 'busybox'), dst: 'libbusybox.so' },
  ];

  if (profile === 'full') {
    const pyDirName = fs
      .readdirSync(libDir)
      .find((n) => /^python3\.\d+$/.test(n) && fs.statSync(path.join(libDir, n)).isDirectory());
    if (!pyDirName) {
      throw new Error(`[${abi}] Could not locate python3.X directory inside ${libDir}`);
    }
    const pyVerDigits = pyDirName.replace('python', '').replace('.', '');
    pyDynloadManifest.zip_name = `python${pyVerDigits}.zip`;

    const pyLibDir = path.join(libDir, pyDirName);
    const pyDynloadDir = path.join(pyLibDir, 'lib-dynload');
    packagePythonStdlib(pyLibDir, pyDirName, tmpRoot);

    const goRootDir = path.join(libDir, 'go');
    const goToolParent = path.join(goRootDir, 'pkg/tool');
    let goToolDir = path.join(goToolParent, spec.goToolArch);
    if (!fs.existsSync(goToolDir) && fs.existsSync(goToolParent)) {
      const first = fs.readdirSync(goToolParent).find((n) => n.startsWith('android_'));
      if (first) goToolDir = path.join(goToolParent, first);
    }
    packageGoStdlib(goRootDir, tmpRoot);

    rootBinaries.push(
      { src: path.join(binDir, 'node'), dst: 'libnode.so' },
      { src: path.join(binDir, pyDirName), dst: 'libpython3.so' },
      { src: path.join(goRootDir, 'bin/go'), dst: 'libgo.so' },
      { src: path.join(goRootDir, 'bin/gofmt'), dst: 'libgofmt.so' },
      { src: path.join(goToolDir, 'compile'), dst: 'libgo_compile.so' },
      { src: path.join(goToolDir, 'link'), dst: 'libgo_link.so' },
      { src: path.join(goToolDir, 'asm'), dst: 'libgo_asm.so' },
      { src: path.join(goToolDir, 'vet'), dst: 'libgo_vet.so' }
    );

    // Add Python C-extension modules (lib-dynload/*.so) as libpydyn_<stem>.so
    const abiDynMap = {};
    const usedDynNames = new Set();
    if (fs.existsSync(pyDynloadDir)) {
      const dynFiles = fs
        .readdirSync(pyDynloadDir)
        .filter((n) => n.endsWith('.so'))
        .sort();
      for (const origName of dynFiles) {
        const stem = origName
          .replace(/\.cpython-[^.]+\.so$/, '')
          .replace(/\.abi\d+\.so$/, '')
          .replace(/\.so$/, '')
          .replace(/[^A-Za-z0-9_]/g, '_');
        let dst = `libpydyn_${stem}.so`;
        let suffix = 2;
        while (usedDynNames.has(dst)) {
          dst = `libpydyn_${stem}_${suffix++}.so`;
        }
        usedDynNames.add(dst);
        abiDynMap[dst] = origName;
        rootBinaries.push({ src: path.join(pyDynloadDir, origName), dst });
      }
    }
    pyDynloadManifest.abis[abi] = abiDynMap;
    console.log(`[${abi}] Installed ${Object.keys(abiDynMap).length} Python C extensions (libpydyn_*.so)`);
  }

  const installed = new Map();
  const scanQueue = [];

  for (const { src, dst } of rootBinaries) {
    if (!src || !fs.existsSync(src)) {
      throw new Error(`[${abi}] Missing expected binary for ${dst}: ${src}`);
    }
    const realSrc = fs.realpathSync(src);
    const dstPath = path.join(spec.jniDir, dst);
    const n = patchElfFile(realSrc, dstPath);
    fs.chmodSync(dstPath, 0o755);
    installed.set(dst, dstPath);
    scanQueue.push(dstPath);
    if (!dst.startsWith('libpydyn_')) {
      console.log(`[${abi}] Installed ${dst} (patched ${n} .dynstr entries)`);
    }
  }

  // Transitive BFS resolution of every DT_NEEDED shared library
  const libIndex = buildLibraryIndex(libDir);
  let resolvedLibs = 0;
  while (scanQueue.length > 0) {
    const elfPath = scanQueue.shift();
    const neededList = readElfNeeded(elfPath);
    for (const needed of neededList) {
      if (ANDROID_SYSTEM_LIBS.has(needed)) continue;
      if (installed.has(needed)) continue;

      const srcLib = libIndex.get(needed);
      if (!srcLib) {
        throw new Error(
          `[${abi}] Unresolved shared library "${needed}" required by ${path.basename(elfPath)}`
        );
      }
      const dstPath = path.join(spec.jniDir, needed);
      const n = patchElfFile(srcLib, dstPath);
      fs.chmodSync(dstPath, 0o755);
      installed.set(needed, dstPath);
      scanQueue.push(dstPath);
      resolvedLibs++;
      console.log(`[${abi}] Resolved shared lib ${needed} (patched ${n} .dynstr entries)`);
    }
  }

  // Strip unneeded ELF symbol tables/debug sections from Termux libs & binaries
  // (skipping libprootloader.so & Go compiler binaries which rely on internal sections)
  const stripTool = resolveLlvmStrip();
  let strippedBytes = 0;
  if (stripTool) {
    for (const [name, filePath] of installed.entries()) {
      if (name === 'libprootloader.so' || name.startsWith('libgo')) continue;
      strippedBytes += stripElfUnneeded(stripTool, filePath);
    }
    console.log(
      `[${abi}] Stripped unneeded ELF symbols via llvm-strip (saved ${(strippedBytes / 1048576).toFixed(2)} MB raw).`
    );
  }

  // Final verification pass: ensure every installed ELF has 100% satisfied DT_NEEDED
  for (const [name, filePath] of installed.entries()) {
    for (const needed of readElfNeeded(filePath)) {
      if (ANDROID_SYSTEM_LIBS.has(needed)) continue;
      if (!installed.has(needed)) {
        throw new Error(`[${abi}] Verification failed: ${name} still misses ${needed}`);
      }
    }
  }
  console.log(
    `[${abi}] ELF dependency verification passed (${installed.size} binaries/libs, ${resolvedLibs} shared libs auto-resolved).`
  );
}

const { abis, profile } = parseArgs(process.argv.slice(2));
const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'codedroid-native-'));
try {
  fs.mkdirSync(RUNTIMES_ASSET_DIR, { recursive: true });
  // Clean previous runtimes archives so each build produces fresh stdlib zips
  for (const fname of ['python-stdlib.zip', 'go-stdlib.zip', 'npm.zip', 'py-dynload.json']) {
    const p = path.join(RUNTIMES_ASSET_DIR, fname);
    if (fs.existsSync(p)) fs.unlinkSync(p);
  }

  const pyDynloadManifestPath = path.join(RUNTIMES_ASSET_DIR, 'py-dynload.json');
  const pyDynloadManifest = { zip_name: 'python314.zip', abis: {} };

  for (const abi of abis) {
    const spec = ABI_SPECS[abi];
    fetchTermuxBinaries(abi, spec, tmpRoot, pyDynloadManifest, profile);
    fetchUbuntuRootfs(abi, spec, tmpRoot);
    fetchAgyBinary(abi, spec, tmpRoot);
  }

  if (profile === 'full') {
    fs.writeFileSync(
      pyDynloadManifestPath,
      JSON.stringify(pyDynloadManifest, null, 2) + '\n',
      'utf8'
    );
    console.log(`[shared] Wrote ${pyDynloadManifestPath}`);
    packageNpmCli(tmpRoot);
  } else {
    console.log('[lite] Skipped heavy Python, Go, Node.js, and npm archives.');
  }

  console.log(`\nAll native dependencies (profile=${profile}) fetched, patched, and verified!`);
} finally {
  fs.rmSync(tmpRoot, { recursive: true, force: true });
}
