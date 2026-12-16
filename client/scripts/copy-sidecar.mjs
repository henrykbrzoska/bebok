#!/usr/bin/env node
import { execSync } from 'node:child_process';
import { cpSync, mkdirSync, existsSync, chmodSync, rmSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const clientDir = dirname(dirname(fileURLToPath(import.meta.url)));
const engineDir = join(clientDir, '..', 'engine');
const tauriDir = join(clientDir, 'src-tauri');

const isWindows = process.platform === 'win32';
const exe = isWindows ? '.exe' : '';

function parseTargetArg() {
  const argv = process.argv.slice(2);
  const i = argv.indexOf('--target');
  if (i !== -1 && argv[i + 1]) return argv[i + 1];
  const eq = argv.find((a) => a.startsWith('--target='));
  if (eq) return eq.slice('--target='.length);
  return process.env.BEBOK_TARGET || process.env.CARGO_BUILD_TARGET || '';
}

function rustcTriple() {
  try {
    const m = execSync('rustc -vV', { encoding: 'utf8' }).match(/host: (\S+)/);
    if (m) return m[1];
  } catch { }
  const arch = process.arch === 'x64' ? 'x86_64' : process.arch === 'arm64' ? 'aarch64' : process.arch;
  if (isWindows) return `${arch}-pc-windows-msvc`;
  if (process.platform === 'darwin') return `${arch}-apple-darwin`;
  return `${arch}-unknown-linux-gnu`;
}

const explicitTarget = parseTargetArg();
const host = explicitTarget || rustcTriple();
const candidates = explicitTarget
  ? [
      join(engineDir, 'target', explicitTarget, 'release', `bebok-server${exe}`),
      join(engineDir, 'target', 'release', `bebok-server${exe}`),
    ]
  : [join(engineDir, 'target', 'release', `bebok-server${exe}`)];
const source = candidates.find((p) => existsSync(p));
if (!source) {
  console.error(`engine binary not found at ${candidates.join(' or ')}`);
  console.error(
    explicitTarget
      ? `build it first:  cd engine && cargo build --release --target ${explicitTarget}`
      : 'build it first:  cd engine && cargo build --release',
  );
  process.exit(1);
}

function unlock(path) {
  if (!existsSync(path)) return true;
  try {
    chmodSync(path, 0o666);
  } catch { }
  try {
    rmSync(path, { force: true });
    return true;
  } catch (e) {
    console.error(`cannot remove locked file ${path}: ${e.message}`);
    console.error('-> zamknij bebok-desktop.exe / bebok-server.exe (Menedzer zadan)');
    console.error('   i sprobuj ponownie. To jest przyczyna Os 5 PermissionDenied');
    console.error('   w tauri-build (copy_binaries: remove_file().unwrap()).');
    return false;
  }
}

const outDir = join(tauriDir, 'binaries');
mkdirSync(outDir, { recursive: true });
const out = join(outDir, `bebok-server-${host}${exe}`);

if (!unlock(out)) process.exit(1);

try {
  cpSync(source, out);
} catch (e) {
  console.error(`copy failed: ${e.message}`);
  process.exit(1);
}

if (isWindows) {
  const destDir = explicitTarget
    ? join(tauriDir, 'target', explicitTarget, 'release')
    : join(tauriDir, 'target', 'release');
  const dest = join(destDir, `bebok-server${exe}`);
  const pdb = join(destDir, 'bebok-server.pdb');
  if (!unlock(dest)) process.exit(1);
  unlock(pdb);
}

const bytes = statSync(out).size;
console.log(`sidecar copied ${source} -> ${out} (${bytes} bytes, target ${host})`);
