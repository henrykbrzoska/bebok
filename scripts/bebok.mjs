#!/usr/bin/env node
// bebok.mjs - cross-platform build/run orchestration for the Bebok repo (F9-17).
//
//   npm run doctor                       toolchain + platform dependency check
//   npm run full-build-dev [-- flags]    engine (dev) + `ng serve`, token wired automatically
//   npm run full-build-app [-- flags]    engine (release) + sidecar + Tauri bundles for this OS
//   npm run engine         [-- flags]    build + run the engine only
//   npm run client         [-- flags]    `ng serve` only
//   npm run engine:sweep   [-- --dry-run] trim engine/target to the size cap (cargo-sweep)
//   npm run engine:clean                 cargo clean - wipe engine/target
//
// Plain Node >= 20 (22 recommended), no dependencies: child processes are
// spawned with `shell: false` and platform-aware entry points (`node.exe`
// + the JS entry of npm / ng / tauri instead of the `.cmd` shims, `cargo`
// / `rustc` as real executables). Works on Windows, Linux and macOS.
//
// Run `node scripts/bebok.mjs --help` for the flag reference.

import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream, existsSync, readdirSync, statSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

// ---------------------------------------------------------------------------
// Paths / platform
// ---------------------------------------------------------------------------

const ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const ENGINE_DIR = path.join(ROOT, 'engine');
const CLIENT_DIR = path.join(ROOT, 'client');
const TAURI_DIR = path.join(CLIENT_DIR, 'src-tauri');

const isWin = process.platform === 'win32';
const isMac = process.platform === 'darwin';
const isLinux = process.platform === 'linux';
const EXE = isWin ? '.exe' : '';

const DEFAULT_ENGINE_PORT = 8787;
const DEFAULT_CLIENT_PORT = 4200;
const READY_TIMEOUT_MS = 90_000;
const CLIENT_TIMEOUT_MS = 240_000;

// engine/target size cap for the automatic post-build trim (cargo-sweep
// --maxsize). A fresh build lands well under this; garbage (old dependency
// generations, superseded binaries) pushes the dir over it and then the
// oldest units are dropped first - cargo just rebuilds what is missing.
const SWEEP_MAXSIZE = process.env.BEBOK_SWEEP_MAXSIZE || '12GB';

// ---------------------------------------------------------------------------
// Output helpers (colour only on a TTY, honours NO_COLOR)
// ---------------------------------------------------------------------------

const useColor = process.stdout.isTTY && !process.env.NO_COLOR && process.env.TERM !== 'dumb';
const paint = (code) => (s) => (useColor ? `\u001b[${code}m${s}\u001b[0m` : s);
const c = {
  cyan: paint('36'),
  magenta: paint('35'),
  green: paint('32'),
  yellow: paint('33'),
  red: paint('31'),
  dim: paint('2'),
  bold: paint('1'),
};

const TAGS = {
  engine: c.cyan('[engine]'),
  client: c.magenta('[client]'),
  tauri: c.magenta('[tauri] '),
  bebok: c.green('[bebok] '),
  cargo: c.cyan('[cargo] '),
  npm: c.magenta('[npm]   '),
};

function log(msg) {
  process.stdout.write(`${TAGS.bebok} ${msg}\n`);
}
function warn(msg) {
  process.stderr.write(`${TAGS.bebok} ${c.yellow('warning:')} ${msg}\n`);
}
function fail(msg, code = 1) {
  process.stderr.write(`${TAGS.bebok} ${c.red('error:')} ${msg}\n`);
  process.exit(code);
}

// ---------------------------------------------------------------------------
// Executable resolution (no shell, no .cmd shims)
// ---------------------------------------------------------------------------

/** JS entry of the npm that runs us (or the one next to node). */
function npmCli() {
  const nodeDir = path.dirname(process.execPath);
  const candidates = [
    process.env.npm_execpath,
    path.join(nodeDir, 'node_modules', 'npm', 'bin', 'npm-cli.js'),
    path.join(nodeDir, '..', 'lib', 'node_modules', 'npm', 'bin', 'npm-cli.js'),
  ].filter(Boolean);
  return candidates.find((p) => existsSync(p)) ?? null;
}

const NG_JS = path.join(CLIENT_DIR, 'node_modules', '@angular', 'cli', 'bin', 'ng.js');
const TAURI_JS = path.join(CLIENT_DIR, 'node_modules', '@tauri-apps', 'cli', 'tauri.js');
const COPY_SIDECAR_JS = path.join(CLIENT_DIR, 'scripts', 'copy-sidecar.mjs');

/** `cargo` / `rustc` are real executables; `where`/`which` them via PATH. */
function findOnPath(name) {
  const exts = isWin ? (process.env.PATHEXT || '.EXE;.CMD;.BAT').split(';') : [''];
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    if (!dir) continue;
    for (const ext of exts) {
      const p = path.join(dir, name + ext.toLowerCase());
      if (existsSync(p)) return p;
      const P = path.join(dir, name + ext);
      if (existsSync(P)) return P;
    }
  }
  return null;
}

function cargoBin(name) {
  const home = path.join(os.homedir(), '.cargo', 'bin', name + EXE);
  if (existsSync(home)) return home;
  return findOnPath(name) ?? name;
}

// sccache (compiler cache) is opt-in and env-driven: nothing is hardcoded in
// engine/.cargo/config.toml, so machines without sccache build normally.
// Auto-detect: an explicit RUSTC_WRAPPER wins; otherwise use sccache from
// PATH unless BEBOK_SCCACHE=0. Install: `cargo binstall sccache`
// (or a mozilla/sccache release binary).
function sccacheBin() {
  return cargoBin('sccache');
}

function sccacheEnv() {
  if (process.env.RUSTC_WRAPPER) return { RUSTC_WRAPPER: process.env.RUSTC_WRAPPER };
  if (process.env.BEBOK_SCCACHE === '0') return {};
  const bin = sccacheBin();
  const found = path.isAbsolute(bin) ? existsSync(bin) : !!findOnPath(bin);
  return found ? { RUSTC_WRAPPER: bin } : {};
}

async function sccacheStats() {
  const bin = sccacheBin();
  const found = path.isAbsolute(bin) ? existsSync(bin) : !!findOnPath(bin);
  if (!found) return;
  await runOptional(TAGS.cargo, bin, ['--show-stats']);
}

// ---------------------------------------------------------------------------
// Process helpers
// ---------------------------------------------------------------------------

const children = new Set();
let shuttingDown = false;

/**
 * Spawn `cmd args` with merged, prefixed output. POSIX children get their own
 * process group (`detached`) so the whole tree can be signalled at once;
 * Windows trees are killed with `taskkill /T`.
 */
function spawnTagged(tag, cmd, args, { cwd = ROOT, env = {}, onStdoutLine } = {}) {
  const child = spawn(cmd, args, {
    cwd,
    env: { ...process.env, ...env },
    stdio: ['ignore', 'pipe', 'pipe'],
    shell: false,
    detached: !isWin,
    windowsHide: true,
  });
  children.add(child);
  child.on('exit', () => children.delete(child));

  const pipe = (stream, isErr) => {
    const rl = createInterface({ input: stream, crlfDelay: Infinity });
    rl.on('line', (line) => {
      if (onStdoutLine && !isErr) onStdoutLine(line);
      (isErr ? process.stderr : process.stdout).write(`${tag} ${line}\n`);
    });
  };
  pipe(child.stdout, false);
  pipe(child.stderr, true);
  return child;
}

/** Run to completion, fail the script on a non-zero exit. */
function runStep(tag, cmd, args, opts = {}) {
  const shown = [path.basename(cmd), ...args].join(' ');
  log(`${c.dim('$')} ${shown}${opts.cwd ? c.dim(`  (in ${path.relative(ROOT, opts.cwd) || '.'})`) : ''}`);
  return new Promise((resolve) => {
    const child = spawnTagged(tag, cmd, args, opts);
    child.on('error', (err) => fail(`${shown}: ${err.message}`));
    child.on('exit', (code, signal) => {
      if (shuttingDown) return resolve();
      if (code !== 0) fail(`${shown} exited with ${signal ?? code}`, code || 1);
      resolve();
    });
  });
}

/**
 * Like runStep, but never fails the script: resolves with the exit code
 * (-1 on spawn error) so callers can treat a failure as optional.
 */
function runOptional(tag, cmd, args, opts = {}) {
  const shown = [path.basename(cmd), ...args].join(' ');
  log(`${c.dim('$')} ${shown}${opts.cwd ? c.dim(`  (in ${path.relative(ROOT, opts.cwd) || '.'})`) : ''}`);
  return new Promise((resolve) => {
    const child = spawnTagged(tag, cmd, args, opts);
    child.on('error', (err) => {
      warn(`${shown}: ${err.message}`);
      resolve(-1);
    });
    child.on('exit', (code) => {
      if (shuttingDown) return resolve(0);
      resolve(code === 0 ? 0 : (code ?? -1));
    });
  });
}

function killTree(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  if (isWin) {
    spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    return;
  }
  try {
    process.kill(-child.pid, 'SIGTERM');
  } catch {
    try {
      child.kill('SIGTERM');
    } catch {
      /* already gone */
    }
  }
  setTimeout(() => {
    try {
      process.kill(-child.pid, 'SIGKILL');
    } catch {
      /* already gone */
    }
  }, 3000).unref();
}

function shutdown(code = 0, why = '') {
  if (shuttingDown) return;
  shuttingDown = true;
  if (why) log(why);
  process.exitCode = code;
  for (const child of [...children]) killTree(child);
  // Give taskkill / SIGTERM a moment to propagate before we exit (ref'd on
  // purpose: once the children are gone the loop would otherwise drain and
  // exit before this fires - exitCode above covers that path too).
  setTimeout(() => process.exit(code), isWin ? 800 : 400);
}

for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK']) {
  try {
    process.on(sig, () => shutdown(130, `${sig} received - stopping children`));
  } catch {
    /* signal unsupported on this platform */
  }
}
process.on('exit', () => {
  for (const child of [...children]) killTree(child);
});

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

/** Resolve once `url` answers any HTTP status (the dev server is up). */
async function waitForHttp(url, timeoutMs, label) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    if (shuttingDown) return false;
    const ok = await new Promise((resolve) => {
      const req = http.get(url, (res) => {
        res.resume();
        resolve(true);
      });
      req.on('error', () => resolve(false));
      req.setTimeout(2000, () => {
        req.destroy();
        resolve(false);
      });
    });
    if (ok) return true;
    await sleep(500);
  }
  fail(`${label} did not answer at ${url} within ${Math.round(timeoutMs / 1000)}s`);
}

function openBrowser(url) {
  let cmd;
  let args;
  if (isWin) {
    // No shell: `start` would need cmd.exe quoting; rundll32 takes the URL verbatim.
    cmd = 'rundll32';
    args = ['url.dll,FileProtocolHandler', url];
  } else if (isMac) {
    cmd = 'open';
    args = [url];
  } else {
    cmd = 'xdg-open';
    args = [url];
  }
  try {
    const child = spawn(cmd, args, { stdio: 'ignore', detached: true, shell: false, windowsHide: true });
    child.on('error', (err) => warn(`could not open a browser (${err.message}); open ${url} yourself`));
    child.unref();
  } catch (err) {
    warn(`could not open a browser (${err.message}); open ${url} yourself`);
  }
}

// ---------------------------------------------------------------------------
// Toolchain probes
// ---------------------------------------------------------------------------

function probe(cmd, args, { cwd } = {}) {
  try {
    const r = spawnSync(cmd, args, { encoding: 'utf8', cwd, windowsHide: true, shell: false });
    if (r.error || r.status !== 0) return null;
    return `${r.stdout || ''}${r.stderr || ''}`.trim();
  } catch {
    return null;
  }
}

function hostTriple() {
  const out = probe(cargoBin('rustc'), ['-vV']);
  const m = out && out.match(/host: (\S+)/);
  if (m) return m[1];
  const arch = process.arch === 'x64' ? 'x86_64' : process.arch === 'arm64' ? 'aarch64' : process.arch;
  if (isWin) return `${arch}-pc-windows-msvc`;
  if (isMac) return `${arch}-apple-darwin`;
  return `${arch}-unknown-linux-gnu`;
}

function nodeVersion() {
  return process.versions.node;
}

function hasClientDeps() {
  return existsSync(NG_JS);
}

async function ensureClientDeps() {
  if (hasClientDeps()) return;
  log('client/node_modules missing - installing client dependencies');
  await runNpm(['ci', '--no-audit', '--no-fund'], { cwd: CLIENT_DIR, tag: TAGS.npm });
  if (!hasClientDeps()) fail('client dependencies are still missing after npm ci');
}

async function runNpm(args, { cwd = CLIENT_DIR, tag = TAGS.npm } = {}) {
  const cli = npmCli();
  if (cli) return runStep(tag, process.execPath, [cli, ...args], { cwd });
  // Last resort: npm's own shim. On Windows that is npm.cmd, which Node refuses
  // to spawn without a shell (CVE-2024-27980), so this one call uses one.
  if (isWin) {
    return runStep(tag, 'cmd.exe', ['/d', '/s', '/c', `npm ${args.join(' ')}`], { cwd });
  }
  return runStep(tag, 'npm', args, { cwd });
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

function engineBinary(profile, triple) {
  const dir = triple
    ? path.join(ENGINE_DIR, 'target', triple, profile)
    : path.join(ENGINE_DIR, 'target', profile);
  return path.join(dir, `bebok-server${EXE}`);
}

/**
 * Trim engine/target and src-tauri/target down to SWEEP_MAXSIZE with
 * cargo-sweep (cap applies per directory). The sweep is unit-granular
 * (a removed unit takes its .fingerprint entry with it), so cargo simply
 * rebuilds whatever was dropped - never a broken build.
 * Best-effort: returns false (instead of failing) when cargo-sweep is
 * missing or the sweep itself fails, unless `required` is set.
 */
async function sweepEngine({ dryRun = false, required = false } = {}) {
  const bin = cargoBin('cargo-sweep');
  const found = path.isAbsolute(bin) ? existsSync(bin) : !!findOnPath(bin);
  if (!found) {
    if (required) fail('cargo-sweep not found - install it with: cargo install cargo-sweep');
    warn('cargo-sweep not found - target auto-trim disabled (one-off: cargo install cargo-sweep)');
    return false;
  }
  let ok = true;
  for (const dir of [ENGINE_DIR, TAURI_DIR]) {
    const args = ['sweep', ...(dryRun ? ['--dry-run'] : []), '--maxsize', SWEEP_MAXSIZE, dir];
    const code = await runOptional(TAGS.cargo, bin, args, { cwd: dir });
    if (code !== 0) {
      if (required) fail(`cargo-sweep exited with ${code} (${dir})`);
      ok = false;
    }
  }
  return ok;
}

async function buildEngine({ release = false, triple = null } = {}) {
  const args = ['build', '-p', 'bebok-server'];
  if (release) args.push('--release');
  if (triple) args.push('--target', triple);
  const env = sccacheEnv();
  if (env.RUSTC_WRAPPER) log(`sccache: enabled via RUSTC_WRAPPER=${env.RUSTC_WRAPPER}`);
  await runStep(TAGS.cargo, cargoBin('cargo'), args, { cwd: ENGINE_DIR, env });
  const bin = engineBinary(release ? 'release' : 'debug', triple);
  if (!existsSync(bin)) fail(`engine binary not found after build: ${bin}`);
  // Best-effort cleanup: drop artifact generations older than the size cap
  // so engine/target stops growing across builds (never fails the build).
  // Independent layer from sccache (compiler objects in SCCACHE_DIR) —
  // the sweep never touches the sccache cache.
  await sweepEngine();
  if (env.RUSTC_WRAPPER) await sccacheStats();
  return bin;
}

function engineEnv(flags, clientPort) {
  const env = {
    // The engine only allows localhost:4200 by default; a custom client port
    // (and 127.0.0.1) must be whitelisted or the browser blocks every call.
    BEBOK_CORS: [
      process.env.BEBOK_CORS,
      `http://localhost:${clientPort}`,
      `http://127.0.0.1:${clientPort}`,
    ]
      .filter(Boolean)
      .join(','),
  };
  if (flags['no-auth']) env.BEBOK_NO_AUTH = '1';
  if (flags.diagnostic) env.BEBOK_DIAGNOSTIC = '1';
  // Variant 5 (pinned BEBOK_TOKEN): pass a stable token/port through to the
  // engine so the Companion extension can reconnect after every restart.
  // The engine pins its capability token from BEBOK_TOKEN (see auth.rs) and
  // listens on BEBOK_PORT when valid; both are opt-in, defaults unchanged.
  for (const k of ['BEBOK_TOKEN', 'BEBOK_PORT']) {
    if (process.env[k]) env[k] = process.env[k];
  }
  if (env.BEBOK_TOKEN) log('using pinned BEBOK_TOKEN from env (extension auto-reconnect on)');
  env.BEBOK_DIAGNOSTIC = '1'
  return env;
}

/** Start the engine and resolve with its `BEBOK_READY` URL (token included). */
function startEngine(bin, port, env) {
  return new Promise((resolve) => {
    let ready = false;
    const timer = setTimeout(() => {
      if (!ready) fail(`engine did not print BEBOK_READY within ${READY_TIMEOUT_MS / 1000}s`);
    }, READY_TIMEOUT_MS);
    const child = spawnTagged(TAGS.engine, bin, ['--port', String(port)], {
      cwd: ENGINE_DIR,
      env,
      onStdoutLine: (line) => {
        const m = line.match(/^BEBOK_READY\s+(\S+)/);
        if (m && !ready) {
          ready = true;
          clearTimeout(timer);
          resolve({ child, url: m[1] });
        }
      },
    });
    child.on('error', (err) => fail(`engine failed to start: ${err.message}`));
    child.on('exit', (code, signal) => {
      if (shuttingDown) return;
      if (!ready) fail(`engine exited before BEBOK_READY (${signal ?? code})`, code || 1);
      shutdown(code ?? 1, `engine exited (${signal ?? code}) - stopping`);
    });
  });
}

function startNgServe(port) {
  const child = spawnTagged(
    TAGS.client,
    process.execPath,
    [NG_JS, 'serve', '--port', String(port), '--host', 'localhost'],
    { cwd: CLIENT_DIR, env: { NG_CLI_ANALYTICS: 'false' } },
  );
  child.on('error', (err) => fail(`ng serve failed to start: ${err.message}`));
  child.on('exit', (code, signal) => {
    if (shuttingDown) return;
    shutdown(code ?? 1, `ng serve exited (${signal ?? code}) - stopping`);
  });
  return child;
}

function bootstrapUrl(clientPort, engineUrl) {
  return `http://localhost:${clientPort}/?engine=${encodeURIComponent(engineUrl)}`;
}

async function cmdFullBuildDev(flags) {
  const port = Number(flags.port ?? process.env.BEBOK_PORT ?? DEFAULT_ENGINE_PORT);
  if (!flags.port && process.env.BEBOK_PORT) log(`using BEBOK_PORT=${process.env.BEBOK_PORT} from env`);
  const clientPort = Number(flags['client-port'] ?? DEFAULT_CLIENT_PORT);
  await ensureClientDeps();

  if (flags.tauri) {
    // Desktop dev: the Tauri shell spawns `binaries/bebok-server-<triple>` as
    // its own sidecar (random port, token passed via the `engine_info`
    // command), so no separate engine process is started here. `tauri dev`
    // runs `npm run start` itself (beforeDevCommand) against the fixed
    // devUrl http://localhost:4200 - --client-port/--port do not apply.
    if (flags['client-port'] || flags.port) {
      warn('--tauri ignores --port/--client-port (tauri.conf.json devUrl is fixed to :4200)');
    }
    const triple = hostTriple();
    log(`desktop dev: engine release build (${triple}) -> sidecar -> tauri dev`);
    await buildEngine({ release: true });
    await runStep(TAGS.npm, process.execPath, [COPY_SIDECAR_JS], { cwd: CLIENT_DIR });
    const env = engineEnv(flags, DEFAULT_CLIENT_PORT);
    log(`${c.dim('$')} tauri dev  ${c.dim('(Ctrl+C stops the shell, ng serve and the sidecar)')}`);
    const child = spawnTagged(TAGS.tauri, process.execPath, [TAURI_JS, 'dev'], { cwd: CLIENT_DIR, env });
    child.on('exit', (code, signal) => shutdown(code ?? 0, `tauri dev exited (${signal ?? code})`));
    return;
  }

  const bin = await buildEngine({ release: false });
  const env = engineEnv(flags, clientPort);
  log(`starting engine on :${port}${flags['no-auth'] ? ' (BEBOK_NO_AUTH=1)' : ''}${flags.diagnostic ? ' (BEBOK_DIAGNOSTIC=1)' : ''}`);
  const { url: engineUrl } = await startEngine(bin, port, env);
  log(`engine ready: ${c.bold(engineUrl)}`);

  log(`starting ng serve on :${clientPort}`);
  startNgServe(clientPort);
  await waitForHttp(`http://localhost:${clientPort}/`, CLIENT_TIMEOUT_MS, 'ng serve');

  // The client adopts `?engine=` on first load (transport.strategy.ts): it
  // stores the engine URL + token exactly like a manual Connect and strips
  // the parameter from the address bar. No paste needed.
  const url = bootstrapUrl(clientPort, engineUrl);
  log('');
  log(`${c.green('ready')}  open ${c.bold(url)}`);
  log(c.dim('       (the token is adopted once and removed from the address bar; Ctrl+C stops both)'));
  log('');
  if (flags.open) openBrowser(url);
}

async function cmdEngine(flags) {
  const port = Number(flags.port ?? process.env.BEBOK_PORT ?? DEFAULT_ENGINE_PORT);
  if (!flags.port && process.env.BEBOK_PORT) log(`using BEBOK_PORT=${process.env.BEBOK_PORT} from env`);
  const clientPort = Number(flags['client-port'] ?? DEFAULT_CLIENT_PORT);
  const bin = await buildEngine({ release: !!flags.release });
  const { url } = await startEngine(bin, port, engineEnv(flags, clientPort));
  log(`engine ready: ${c.bold(url)}`);
  log(`browser client bootstrap: ${bootstrapUrl(clientPort, url)}`);
}

async function cmdClient(flags) {
  const clientPort = Number(flags['client-port'] ?? DEFAULT_CLIENT_PORT);
  await ensureClientDeps();
  startNgServe(clientPort);
  await waitForHttp(`http://localhost:${clientPort}/`, CLIENT_TIMEOUT_MS, 'ng serve');
  const url = flags.engine
    ? bootstrapUrl(clientPort, flags.engine)
    : `http://localhost:${clientPort}/`;
  log(`${c.green('ready')}  ${url}`);
  if (flags.open) openBrowser(url);
}

async function cmdSweep(flags) {
  const dryRun = !!flags['dry-run'];
  const ok = await sweepEngine({ dryRun, required: true });
  if (ok) log(`${dryRun ? 'dry-run done' : 'sweep done'} (target cap per dir: ${SWEEP_MAXSIZE})`);
}

async function cmdClean() {
  await runStep(TAGS.cargo, cargoBin('cargo'), ['clean'], { cwd: ENGINE_DIR });
  await runStep(TAGS.cargo, cargoBin('cargo'), ['clean'], { cwd: TAURI_DIR });
  log('engine/target and src-tauri/target removed - the next build starts from scratch');
}

function defaultBundles() {
  if (isWin) return 'nsis,msi';
  if (isMac) return 'dmg';
  return 'deb,appimage';
}

function sha256(file) {
  return new Promise((resolve, reject) => {
    const h = createHash('sha256');
    createReadStream(file).on('data', (d) => h.update(d)).on('end', () => resolve(h.digest('hex'))).on('error', reject);
  });
}

function listFiles(dir, depth = 2) {
  if (!existsSync(dir)) return [];
  const out = [];
  for (const name of readdirSync(dir)) {
    const p = path.join(dir, name);
    const st = statSync(p);
    if (st.isDirectory()) {
      if (depth > 0 && !name.endsWith('.app')) out.push(...listFiles(p, depth - 1));
      else if (name.endsWith('.app')) out.push(p);
    } else out.push(p);
  }
  return out;
}

async function cmdFullBuildApp(flags) {
  const triple = hostTriple();
  const bundles = flags.bundles || defaultBundles();
  await ensureClientDeps();

  let engineBin = engineBinary('release', triple);
  if (flags['skip-engine']) {
    if (!existsSync(engineBin)) {
      engineBin = engineBinary('release');
    }
    log(`--skip-engine: using ${engineBin}`);
    if (!existsSync(engineBin)) fail('no release engine binary found; drop --skip-engine');
  } else {
    engineBin = await buildEngine({ release: true, triple });
  }

  if (flags['skip-tauri']) {
    await runStep(TAGS.client, process.execPath, [NG_JS, 'build'], {
      cwd: CLIENT_DIR,
      env: { NG_CLI_ANALYTICS: 'false' },
    });
  } else {
    await runStep(TAGS.npm, process.execPath, [COPY_SIDECAR_JS, '--target', triple], { cwd: CLIENT_DIR });
    // `tauri build` runs the production `ng build` itself (beforeBuildCommand).
    await runStep(
      TAGS.tauri,
      process.execPath,
      [TAURI_JS, 'build', '--ci', '--target', triple, '--bundles', bundles],
      { cwd: CLIENT_DIR, env: { NG_CLI_ANALYTICS: 'false' } },
    );
  }

  // ---- report ---------------------------------------------------------------
  const artifacts = [engineBin];
  if (!flags['skip-tauri']) {
    const rel = path.join(TAURI_DIR, 'target', triple, 'release');
    for (const n of [`bebok-desktop${EXE}`, `bebok${EXE}`]) {
      if (existsSync(path.join(rel, n))) artifacts.push(path.join(rel, n));
    }
    artifacts.push(...listFiles(path.join(rel, 'bundle'), 2));
  } else {
    const dist = path.join(CLIENT_DIR, 'dist', 'bebok', 'browser');
    if (existsSync(dist)) artifacts.push(dist);
  }

  log('');
  log(`${c.green('build complete')} (${triple}${flags['skip-tauri'] ? ', tauri skipped' : `, bundles: ${bundles}`})`);
  for (const p of artifacts) {
    const st = statSync(p);
    if (st.isDirectory()) {
      log(`  ${path.relative(ROOT, p)}  ${c.dim('(directory)')}`);
      continue;
    }
    const mb = (st.size / 1024 / 1024).toFixed(1);
    log(`  ${path.relative(ROOT, p)}  ${c.dim(`${mb} MB`)}`);
    log(`    sha256 ${await sha256(p)}`);
  }
}

async function cmdDoctor() {
  const rows = [];
  const add = (name, ok, detail, required = true) => rows.push({ name, ok, detail, required });

  const node = nodeVersion();
  add('node', Number(node.split('.')[0]) >= 20, `v${node}${Number(node.split('.')[0]) < 20 ? ' (need >= 20)' : ''}`);
  const npm = npmCli();
  add('npm', !!npm, npm ? probe(process.execPath, [npm, '--version']) ?? npm : 'npm-cli.js not found');

  const rustc = probe(cargoBin('rustc'), ['--version']);
  add('rustc', !!rustc, rustc ?? 'not found (https://rustup.rs)');
  const cargo = probe(cargoBin('cargo'), ['--version']);
  add('cargo', !!cargo, cargo ?? 'not found (https://rustup.rs)');
  add('host target', !!rustc, hostTriple(), false);

  add('client deps', hasClientDeps(), hasClientDeps() ? 'client/node_modules present' : 'run `npm ci` in client/ (full-build-* does it)', false);
  const tauriVer = existsSync(TAURI_JS) ? probe(process.execPath, [TAURI_JS, '--version']) : null;
  add('tauri cli', !!tauriVer, tauriVer ?? 'client/node_modules/@tauri-apps/cli missing (npm ci in client/)', false);
  const sweep = probe(cargoBin('cargo-sweep'), ['sweep', '--version']);
  add('cargo-sweep', !!sweep, sweep ?? 'not installed (cargo install cargo-sweep) - engine/target auto-trim disabled', false);
  const sccache = probe(cargoBin('sccache'), ['--version']);
  add('sccache', !!sccache, sccache ?? 'not installed (cargo binstall sccache) - RUSTC_WRAPPER disabled', false);

  if (isWin) {
    const keys = [
      'HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
      'HKLM\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
      'HKCU\\Software\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
    ];
    let wv2 = null;
    for (const k of keys) {
      const out = probe('reg', ['query', k, '/v', 'pv']);
      const m = out && out.match(/pv\s+REG_SZ\s+(\S+)/);
      if (m) {
        wv2 = m[1];
        break;
      }
    }
    add('WebView2 runtime', !!wv2, wv2 ?? 'not installed (https://developer.microsoft.com/microsoft-edge/webview2/)');
    const vswhere = path.join(process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)', 'Microsoft Visual Studio', 'Installer', 'vswhere.exe');
    const vs = existsSync(vswhere)
      ? probe(vswhere, ['-latest', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-property', 'installationName'])
      : null;
    add('MSVC build tools', !!vs, vs || 'Visual Studio C++ build tools not found (needed by the msvc Rust target)');
  } else if (isLinux) {
    const pkgconfig = probe('pkg-config', ['--version']);
    add('pkg-config', !!pkgconfig, pkgconfig ?? 'not found');
    const libs = ['webkit2gtk-4.1', 'javascriptcoregtk-4.1', 'libsoup-3.0', 'gtk+-3.0', 'librsvg-2.0', 'openssl'];
    for (const lib of libs) {
      const v = pkgconfig ? probe('pkg-config', ['--modversion', lib]) : null;
      add(lib, !!v, v ?? `missing (apt: libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libssl-dev ...)`);
    }
    const ayatana = pkgconfig ? probe('pkg-config', ['--modversion', 'ayatana-appindicator3-0.1']) : null;
    add('appindicator', !!ayatana, ayatana ?? 'libayatana-appindicator3-dev missing (optional: tray icons)', false);
    add('cc', !!probe('cc', ['--version']), probe('cc', ['--version'])?.split('\n')[0] ?? 'no C compiler (build-essential)');
  } else if (isMac) {
    const clt = probe('xcode-select', ['-p']);
    add('Xcode CLT', !!clt, clt ?? 'run `xcode-select --install`');
  }

  log(`doctor (${process.platform} ${process.arch})`);
  let missing = 0;
  for (const r of rows) {
    const mark = r.ok ? c.green('ok     ') : r.required ? c.red('MISSING') : c.yellow('warn   ');
    if (!r.ok && r.required) missing++;
    log(`  ${mark} ${r.name.padEnd(18)} ${c.dim(String(r.detail).split('\n')[0])}`);
  }
  log(missing ? c.red(`${missing} required item(s) missing`) : c.green('all required tools present'));
  process.exitCode = missing ? 1 : 0;
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

const USAGE = `usage: node scripts/bebok.mjs <command> [flags]

commands
  doctor           check rustc/cargo, node/npm, tauri cli and OS-level Tauri deps
  full-build-dev   build engine (dev) + start it + ng serve; opens with the token wired
  full-build-app   engine release + sidecar + Tauri bundles for this OS (+ SHA256 report)
  engine           build + run the engine only (prints the bootstrap URL)
  client           ng serve only
  sweep            trim engine/target + src-tauri/target to the size cap (BEBOK_SWEEP_MAXSIZE, default ${SWEEP_MAXSIZE})
  clean            cargo clean - remove both target dirs entirely

flags (sweep)
  --dry-run        only report what would be removed

env (engine builds)
  RUSTC_WRAPPER=sccache   opt-in compiler cache (auto-detected on PATH; BEBOK_SCCACHE=0 to skip)

flags (full-build-dev / engine / client)
  --port <n>          engine port            (default ${DEFAULT_ENGINE_PORT})
  --client-port <n>   ng serve port          (default ${DEFAULT_CLIENT_PORT})
  --no-auth           BEBOK_NO_AUTH=1  (unauthenticated local API)
  --diagnostic        BEBOK_DIAGNOSTIC=1
  --open              open the default browser on the bootstrap URL
  --tauri             full-build-dev: run \`tauri dev\` (desktop shell + its own sidecar)
  --release           engine: build the release profile
  --engine <url>      client: bootstrap URL to open with (--open)

flags (full-build-app)
  --bundles <list>    tauri bundle list      (default: windows nsis,msi / linux deb,appimage / macos dmg)
  --skip-engine       reuse engine/target/<triple>/release/bebok-server
  --skip-tauri        stop after the engine release build + \`ng build\`
`;

async function main() {
  let parsed;
  try {
    parsed = parseArgs({
      args: process.argv.slice(2),
      allowPositionals: true,
      strict: true,
      options: {
        port: { type: 'string' },
        'client-port': { type: 'string' },
        'no-auth': { type: 'boolean', default: false },
        diagnostic: { type: 'boolean', default: false },
        open: { type: 'boolean', default: false },
        tauri: { type: 'boolean', default: false },
        release: { type: 'boolean', default: false },
        engine: { type: 'string' },
        bundles: { type: 'string' },
        'skip-engine': { type: 'boolean', default: false },
        'skip-tauri': { type: 'boolean', default: false },
        'dry-run': { type: 'boolean', default: false },
        help: { type: 'boolean', short: 'h', default: false },
      },
    });
  } catch (err) {
    process.stderr.write(`${err.message}\n\n${USAGE}`);
    process.exit(2);
  }
  const { values: flags, positionals } = parsed;
  const command = positionals[0];
  // `dev.cmd tauri` compatibility: a bare "tauri" positional means --tauri.
  if (positionals.includes('tauri')) flags.tauri = true;

  if (flags.help || !command) {
    process.stdout.write(USAGE);
    process.exit(command ? 0 : 2);
  }
  for (const k of ['port', 'client-port']) {
    if (flags[k] !== undefined && !/^\d{1,5}$/.test(flags[k])) fail(`--${k} must be a port number`);
  }

  switch (command) {
    case 'doctor':
      return cmdDoctor();
    case 'full-build-dev':
    case 'dev':
      return cmdFullBuildDev(flags);
    case 'full-build-app':
    case 'app':
      return cmdFullBuildApp(flags);
    case 'engine':
      return cmdEngine(flags);
    case 'client':
      return cmdClient(flags);
    case 'sweep':
      return cmdSweep(flags);
    case 'clean':
      return cmdClean();
    default:
      process.stderr.write(`unknown command '${command}'\n\n${USAGE}`);
      process.exit(2);
  }
}

main().catch((err) => fail(err?.stack || String(err)));
