#!/usr/bin/env node
import fs from 'node:fs';

const RENAME_MAP = new Map([
  ['libcrypto.so.3', 'libcrypto3.so'],
  ['libssl.so.3', 'libssl3.so'],
  ['libz.so.1', 'libz1.so'],
  ['libicui18n.so.79', 'libicui18n79.so'],
  ['libicuuc.so.79', 'libicuuc79.so'],
  ['libicudata.so.79', 'libicudata79.so'],
  ['libreadline.so.8', 'libreadline8.so'],
  ['libncursesw.so.6', 'libncursesw6.so']
]);

export function mapVersionedSoname(soname) {
  if (RENAME_MAP.has(soname)) return RENAME_MAP.get(soname);
  const m = soname.match(/^(lib[A-Za-z0-9_+.-]+)\.so\.(\d+(?:\.\d+)*)$/);
  if (!m) return null;
  const ver = m[2].replace(/\./g, '');
  const candidate = `${m[1]}${ver}.so`;
  return candidate.length <= soname.length ? candidate : null;
}

function parseElf64Sections(buf, filePath) {
  if (
    buf.length < 64 ||
    buf[0] !== 0x7f || buf[1] !== 0x45 || buf[2] !== 0x4c || buf[3] !== 0x46 ||
    buf[4] !== 2 || buf[5] !== 1
  ) {
    throw new Error(`Not a 64-bit little-endian ELF: ${filePath}`);
  }
  const machine = buf.readUInt16LE(18);
  if (machine !== 183 && machine !== 62) {
    throw new Error(`Expected EM_AARCH64 (183) or EM_X86_64 (62), got ${machine} in ${filePath}`);
  }

  const shoff = Number(buf.readBigUInt64LE(40));
  const shentsize = buf.readUInt16LE(58);
  const shnum = buf.readUInt16LE(60);

  const sections = [];
  for (let i = 0; i < shnum; i++) {
    const off = shoff + i * shentsize;
    sections.push({
      type: buf.readUInt32LE(off + 4),
      offset: Number(buf.readBigUInt64LE(off + 24)),
      size: Number(buf.readBigUInt64LE(off + 32)),
      link: buf.readUInt32LE(off + 40),
      entsize: Number(buf.readBigUInt64LE(off + 56))
    });
  }
  return sections;
}

export function readElfNeeded(filePath) {
  const buf = fs.readFileSync(filePath);
  const sections = parseElf64Sections(buf, filePath);
  const dynSec = sections.find((s) => s.type === 6); // SHT_DYNAMIC
  if (!dynSec) return [];
  const strSec = sections[dynSec.link];
  if (!strSec || strSec.type !== 3) return [];

  const needed = [];
  const strEnd = strSec.offset + strSec.size;
  const entrySize = dynSec.entsize || 16;
  for (let pos = dynSec.offset; pos + 16 <= dynSec.offset + dynSec.size; pos += entrySize) {
    const tag = buf.readBigInt64LE(pos);
    const val = Number(buf.readBigUInt64LE(pos + 8));
    if (tag === 0n) break;
    if (tag === 1n) { // DT_NEEDED
      const absOff = strSec.offset + val;
      if (absOff >= strSec.offset && absOff < strEnd) {
        const name = readCString(buf, absOff, strEnd);
        if (name) needed.push(name);
      }
    }
  }
  return needed;
}

function readCString(buf, start, end) {
  let i = start;
  while (i < end && buf[i] !== 0) i++;
  return buf.subarray(start, i).toString('utf8');
}

export function patchElfFile(inPath, outPath) {
  const buf = Buffer.from(fs.readFileSync(inPath));
  const sections = parseElf64Sections(buf, inPath);

  const dynSec = sections.find((s) => s.type === 6); // SHT_DYNAMIC
  if (!dynSec) {
    fs.writeFileSync(outPath, buf);
    return 0;
  }
  const strSec = sections[dynSec.link];
  if (!strSec || strSec.type !== 3) {
    throw new Error(`Missing linked .dynstr in ${inPath}`);
  }

  const offsets = new Set();
  const entrySize = dynSec.entsize || 16;
  for (let pos = dynSec.offset; pos + 16 <= dynSec.offset + dynSec.size; pos += entrySize) {
    const tag = buf.readBigInt64LE(pos);
    const val = Number(buf.readBigUInt64LE(pos + 8));
    if (tag === 0n) break;
    if (tag === 1n || tag === 14n) { // DT_NEEDED, DT_SONAME
      offsets.add(val);
    }
  }

  const verneedSec = sections.find((s) => s.type === 0x6ffffffe); // SHT_GNU_verneed
  if (verneedSec) {
    let cur = verneedSec.offset;
    const limit = verneedSec.offset + verneedSec.size;
    while (cur + 16 <= limit) {
      const vnFile = buf.readUInt32LE(cur + 4);
      const vnNext = buf.readUInt32LE(cur + 12);
      offsets.add(vnFile);
      if (vnNext === 0) break;
      cur += vnNext;
    }
  }

  let patchedCount = 0;
  const strEnd = strSec.offset + strSec.size;
  for (const relOff of offsets) {
    const absOff = strSec.offset + relOff;
    if (absOff < strSec.offset || absOff >= strEnd) continue;
    const oldStr = readCString(buf, absOff, strEnd);
    const replacement = mapVersionedSoname(oldStr);
    if (!replacement) continue;
    if (replacement.length > oldStr.length) {
      throw new Error(`Replacement ${replacement} is longer than ${oldStr}`);
    }
    buf.write(replacement, absOff, replacement.length, 'ascii');
    buf.fill(0, absOff + replacement.length, absOff + oldStr.length);
    patchedCount++;
  }

  fs.writeFileSync(outPath, buf);
  return patchedCount;
}

if (process.argv[1] && process.argv[1].endsWith('patch-elf-sonames.mjs')) {
  const [inPath, outPath] = process.argv.slice(2);
  if (!inPath || !outPath) {
    console.error('Usage: node scripts/patch-elf-sonames.mjs <in.elf> <out.so>');
    process.exit(1);
  }
  const n = patchElfFile(inPath, outPath);
  console.log(`[OK] ${outPath} (patched ${n} .dynstr entries)`);
}
