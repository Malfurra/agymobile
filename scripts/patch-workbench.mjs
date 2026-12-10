#!/usr/bin/env node
import fs from 'node:fs';
import zlib from 'node:zlib';

const targetPath = process.argv[2];
if (!targetPath) {
  console.error('Usage: node scripts/patch-workbench.mjs <path-to-workbench.js-or-workbench.js.br>');
  process.exit(1);
}

const isBrotli = targetPath.endsWith('.br');
const rawBuf = fs.readFileSync(targetPath);
let js = (isBrotli ? zlib.brotliDecompressSync(rawBuf) : rawBuf).toString('utf8');

const patches = [
  {
    name: 'optional-remote-authority',
    already: 'r={...t,remoteAuthority:t.remoteAuthority}',
    from: 'r={...t,remoteAuthority:window.location.host}',
    to: 'r={...t,remoteAuthority:t.remoteAuthority}'
  },
  {
    name: 'has-remote-flag',
    already: 'hasRemote(){if(this.workspace){if(LE(this.workspace))return this.workspace.folderUri.scheme===G.vscodeRemote;if(_S(this.workspace))return this.workspace.workspaceUri.scheme===G.vscodeRemote}return!!this.f.remoteAuthority}',
    from: 'hasRemote(){if(this.workspace){if(LE(this.workspace))return this.workspace.folderUri.scheme===G.vscodeRemote;if(_S(this.workspace))return this.workspace.workspaceUri.scheme===G.vscodeRemote}return!0}',
    to: 'hasRemote(){if(this.workspace){if(LE(this.workspace))return this.workspace.folderUri.scheme===G.vscodeRemote;if(_S(this.workspace))return this.workspace.workspaceUri.scheme===G.vscodeRemote}return!!this.f.remoteAuthority}'
  },
  {
    name: 'local-folder-uri-scheme',
    already: 'scheme:"codedroid",path:o',
    from: 'case CE.b:e.remoteAuthority&&o.startsWith(Pi.sep)?s={folderUri:A.from({scheme:G.vscodeRemote,path:o,authority:e.remoteAuthority})}:s={folderUri:A.parse(o)},t=!0;break;',
    to: 'case CE.b:e.remoteAuthority&&o.startsWith(Pi.sep)?s={folderUri:A.from({scheme:G.vscodeRemote,path:o,authority:e.remoteAuthority})}:o.startsWith(Pi.sep)?s={folderUri:A.from({scheme:"codedroid",path:o})}:s={folderUri:A.parse(o)},t=!0;break;'
  },
  {
    name: 'register-rust-fs-provider',
    already: '__CODEDROID_REGISTER_FS__',
    from: 'e.registerProvider(G.tmp,new Z6)',
    to: 'e.registerProvider(G.tmp,new Z6),window.__CODEDROID_REGISTER_FS__&&window.__CODEDROID_REGISTER_FS__(e,A,G,eo,mi)'
  },
  {
    name: 'expose-workbench-handle',
    already: '__CODEDROID_ON_WORKBENCH_READY__',
    from: 't=s,dC.complete(s)',
    to: 't=s,dC.complete(s),window.__CODEDROID_ON_WORKBENCH_READY__&&window.__CODEDROID_ON_WORKBENCH_READY__(s)'
  }
];

for (const patch of patches) {
  if (js.includes(patch.already)) {
    console.log('[SKIP] already applied:', patch.name);
    continue;
  }
  if (!js.includes(patch.from)) {
    console.error('[ERROR] Could not match workbench.js anchor for patch:', patch.name);
    process.exit(1);
  }
  const occurrences = js.split(patch.from).length - 1;
  if (occurrences !== 1) {
    console.error(`[ERROR] Expected unique anchor for ${patch.name}, found ${occurrences}`);
    process.exit(1);
  }
  js = js.replace(patch.from, patch.to);
  console.log('[OK] applied:', patch.name);
}

const outBuf = Buffer.from(js, 'utf8');
if (isBrotli) {
  const compressed = zlib.brotliCompressSync(outBuf, {
    params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 6 }
  });
  fs.writeFileSync(targetPath, compressed);
  console.log(`[DONE] wrote Brotli-compressed ${targetPath} (${(compressed.length / 1024 / 1024).toFixed(2)} MB)`);
} else {
  fs.writeFileSync(targetPath, outBuf);
  console.log(`[DONE] wrote ${targetPath} (${(outBuf.length / 1024 / 1024).toFixed(2)} MB)`);
}
