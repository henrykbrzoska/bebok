#!/usr/bin/env node
import { rmSync, existsSync, chmodSync, readdirSync, statSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const clientDir = dirname(dirname(fileURLToPath(import.meta.url)));
const tauriDir = join(clientDir, 'src-tauri');
const bundleOnly = process.argv.includes('--bundle-only');

const targets = bundleOnly
  ? [join(tauriDir, 'target', 'release', 'bundle')]
  : [
      join(tauriDir, 'target', 'release', 'bundle'),
      join(tauriDir, 'target', 'release', 'nsis'),
      join(tauriDir, 'target', 'release', 'wix'),
      join(tauriDir, 'target', 'release', 'resources'),
    ];

function writablePass(p) {
  let st;
  try {
    st = statSync(p);
  } catch {
    return;
  }
  try {
    chmodSync(p, st.isDirectory() ? 0o777 : 0o666);
  } catch { }
  if (st.isDirectory()) {
    let kids = [];
    try {
      kids = readdirSync(p);
    } catch {
      return;
    }
    for (const k of kids) writablePass(join(p, k));
  }
}

let failed = false;
for (const p of targets) {
  try {
    if (existsSync(p)) {
      writablePass(p);
      rmSync(p, { recursive: true, force: true });
      console.log(`removed ${p}`);
    } else {
      console.log(`skip (missing) ${p}`);
    }
  } catch (e) {
    failed = true;
    console.error(`FAIL ${p}: ${e.message}`);
    console.error('-> zamknij bebok-desktop.exe/bebok-server.exe i sprobuj ponownie.');
  }
}
if (failed) process.exitCode = 1;
else console.log('done.');
