#!/usr/bin/env node
/**
 * Fetches Android-compatible native binaries (Termux ARM64/x86_64 runtime tools
 * + official Google Antigravity CLI `agy`), patches versioned ELF SONAMEs for
 * Android W^X jniLibs compliance, and installs them into:
 *   - android/app/src/main/jniLibs/arm64-v8a/
 *   - android/app/src/bluestacks/jniLibs/x86_64/
 *
 * Usage:
 *   node scripts/fetch-native-deps.mjs [--abi arm64-v8a|x86_64|all]
 */
import cp from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { mapVersionedSoname, patchElfFile } from './patch-elf-sonames.mjs';

const TERMUX_BASE = 'https://packages-cf.termux.dev/apt/termux-main/';
const TERMUX_PACKAGES = [
  'nodejs-lts',
  'bash',
  'git',
  'ripgrep',
  'libc++',
  'openssl',
  'c-ares',
  'libicu',
  'libsqlite',
  'zlib',
  'libandroid-support',
  'libiconv',
  'readline',
  'ncurses',
  'pcre2',
];

const ABI_SPECS = {
  'arm64-v8a': {
    termuxArch: 'aarch64',
    jniDir: 'android/app/src/main/jniLibs/arm64-v8a',
    agyManifest:
      'https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/android_arm64.json',
  },
  x86_64: {
    termuxArch: 'x86_64',
    jniDir: 'android/app/src/bluestacks/jniLibs/x86_64',
    agyManifest:
      'https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64_musl.json',
  },
};

function parseArgs(argv) {
  let abi = 'all';
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--abi' && argv[i + 1]) {
      abi = argv[++i];
    }
  }
  if (abi === 'all') return ['arm64-v8a', 'x86_64'];
  if (!ABI_SPECS[abi]) {
    throw new Error(`Unsupported --abi "${abi}". Expected arm64-v8a, x86_64, or all.`);
  }
  return [abi];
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

function findLib(libDir, exactOrRegex) {
  if (typeof exactOrRegex === 'string') {
    const p = path.join(libDir, exactOrRegex);
    return fs.existsSync(p) ? p : null;
  }
  const entries = fs.readdirSync(libDir).filter((name) => exactOrRegex.test(name));
  entries.sort();
  return entries.length > 0 ? path.join(libDir, entries[0]) : null;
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
    if (st.size < 10 * 1024 * 1024) return false;
    const fd = fs.openSync(full, 'r');
    try {
      const hdr = Buffer.alloc(4);
      fs.readSync(fd, hdr, 0, 4, 0);
      return hdr[0] === 0x7f && hdr[1] === 0x45 && hdr[2] === 0x4c && hdr[3] === 0x46;
    } finally {
      fs.closeSync(fd);
    }
  });
  if (!binPath) {
    throw new Error(`Could not locate extracted agy executable inside ${extractDir}`);
  }

  const dest = path.join(spec.jniDir, 'libagy.so');
  fs.mkdirSync(spec.jniDir, { recursive: true });
  fs.copyFileSync(binPath, dest);
  fs.chmodSync(dest, 0o755);
  console.log(
    `[${abi}] Installed ${dest} (${(fs.statSync(dest).size / 1048576).toFixed(2)} MB)`
  );
}

function fetchTermuxBinaries(abi, spec, tmpRoot) {
  console.log(`\n[${abi}] Fetching Termux ${spec.termuxArch} Packages index...`);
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

  for (const name of TERMUX_PACKAGES) {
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
  fs.mkdirSync(spec.jniDir, { recursive: true });

  const entries = [
    { src: path.join(binDir, 'node'), dst: 'libnode.so' },
    { src: path.join(binDir, 'bash'), dst: 'libbash.so' },
    { src: path.join(binDir, 'git'), dst: 'libgit.so' },
    { src: path.join(binDir, 'rg'), dst: 'librg.so' },
    { src: findLib(libDir, 'libc++_shared.so'), dst: 'libc++_shared.so' },
    { src: findLib(libDir, 'libcares.so'), dst: 'libcares.so' },
    { src: findLib(libDir, 'libsqlite3.so'), dst: 'libsqlite3.so' },
    { src: findLib(libDir, 'libandroid-support.so'), dst: 'libandroid-support.so' },
    { src: findLib(libDir, 'libiconv.so'), dst: 'libiconv.so' },
    { src: findLib(libDir, 'libpcre2-8.so'), dst: 'libpcre2-8.so' },
  ];

  const versionedPatterns = [
    /^libcrypto\.so\.\d+$/,
    /^libssl\.so\.\d+$/,
    /^libz\.so\.\d+$/,
    /^libicui18n\.so\.\d+$/,
    /^libicuuc\.so\.\d+$/,
    /^libicudata\.so\.\d+$/,
    /^libreadline\.so\.\d+$/,
    /^libncursesw\.so\.\d+$/,
  ];

  for (const pat of versionedPatterns) {
    const found = findLib(libDir, pat);
    if (!found) {
      throw new Error(`[${abi}] Missing required shared library matching ${pat} in ${libDir}`);
    }
    const baseName = path.basename(found);
    const mapped = mapVersionedSoname(baseName);
    if (!mapped) {
      throw new Error(`[${abi}] Could not map versioned SONAME: ${baseName}`);
    }
    entries.push({ src: found, dst: mapped });
  }

  for (const { src, dst } of entries) {
    if (!src || !fs.existsSync(src)) {
      throw new Error(`[${abi}] Missing expected binary for ${dst}: ${src}`);
    }
    const realSrc = fs.realpathSync(src);
    const dstPath = path.join(spec.jniDir, dst);
    const n = patchElfFile(realSrc, dstPath);
    fs.chmodSync(dstPath, 0o755);
    console.log(`[${abi}] Installed ${dstPath} (patched ${n} .dynstr entries)`);
  }
}

const abis = parseArgs(process.argv.slice(2));
const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'codedroid-native-'));
try {
  for (const abi of abis) {
    const spec = ABI_SPECS[abi];
    fetchTermuxBinaries(abi, spec, tmpRoot);
    fetchAgyBinary(abi, spec, tmpRoot);
  }
  console.log('\nAll native dependencies fetched and patched successfully!');
} finally {
  fs.rmSync(tmpRoot, { recursive: true, force: true });
}
