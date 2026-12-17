#!/usr/bin/env node

import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream, existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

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

const SWEEP_MAXSIZE = process.env.BEBOK_SWEEP_MAXSIZE || '12GB';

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
const CAP_JS = path.join(CLIENT_DIR, 'node_modules', '@capacitor', 'cli', 'bin', 'capacitor');
const COPY_SIDECAR_JS = path.join(CLIENT_DIR, 'scripts', 'copy-sidecar.mjs');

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

const children = new Set();
let shuttingDown = false;

/**
 * Spawn `cmd args` with merged, prefixed output. POSIX children get their own
 * process group (`detached`) so the whole tree can be signalled at once;
 * Windows trees are killed with `taskkill /T`.
 */
function spawnTagged(tag, cmd, args, { cwd = ROOT, env = {}, onStdoutLine, onStderrLine } = {}) {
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
      if (onStderrLine && isErr) onStderrLine(line);
      (isErr ? process.stderr : process.stdout).write(`${tag} ${line}\n`);
    });
  };
  pipe(child.stdout, false);
  pipe(child.stderr, true);
  return child;
}

/**
 * Like runStep, but resolves with `{ code, out }` (both streams captured as
 * lines) instead of failing: callers inspect adb's output themselves.
 */
function runCapture(tag, cmd, args, opts = {}) {
  const out = [];
  const collect = (line) => out.push(line);
  return new Promise((resolve) => {
    const child = spawnTagged(tag, cmd, args, { ...opts, onStdoutLine: collect, onStderrLine: collect });
    child.on('error', (err) => resolve({ code: -1, out: [...out, err.message] }));
    child.on('exit', (code) => {
      if (shuttingDown) return resolve({ code: 0, out });
      resolve({ code: code ?? -1, out });
    });
  });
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
    }
  }
  setTimeout(() => {
    try {
      process.kill(-child.pid, 'SIGKILL');
    } catch {
    }
  }, 3000).unref();
}

function shutdown(code = 0, why = '') {
  if (shuttingDown) return;
  shuttingDown = true;
  if (why) log(why);
  process.exitCode = code;
  for (const child of [...children]) killTree(child);
  setTimeout(() => process.exit(code), isWin ? 800 : 400);
}

for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK']) {
  try {
    process.on(sig, () => shutdown(130, `${sig} received - stopping children`));
  } catch {
  }
}
process.on('exit', () => {
  for (const child of [...children]) killTree(child);
});

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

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

/** Capacitor 7 compiles its Android sources with `sourceCompatibility 21`. */
const MIN_JAVA_MAJOR = 21;
/**
 * Highest JDK the pinned Gradle (client/android/gradle/wrapper, 8.11.1) can
 * run on. Newer JDKs fail the build script with "Unsupported class file major
 * version 69" before any task runs - only BEBOK_GRADLE=gradle-9.x avoids that.
 */
const MAX_WRAPPER_GRADLE_JAVA = 23;

/**
 * The JDK Gradle will actually run on, resolved the way `gradlew` resolves it:
 * ANDROID_JAVA_HOME, then JAVA_HOME, then `java` on PATH. Returns
 * `{ cmd, home, version, major }` (home is null when the JDK came from PATH)
 * or null when no java executable exists at all.
 */
function javaInfo() {
  const home = process.env.ANDROID_JAVA_HOME || process.env.JAVA_HOME || '';
  const inHome = home ? path.join(home, 'bin', `java${EXE}`) : '';
  const fromHome = inHome && existsSync(inHome) ? inHome : null;
  const cmd = fromHome || findOnPath('java');
  if (!cmd) return null;
  const out = probe(cmd, ['-version']);
  // `java -version` prints e.g. `openjdk version "21.0.5" 2024-10-15` on stderr.
  const m = out && out.match(/version "(\d+)(?:\.(\d+))?/);
  const major = m ? (m[1] === '1' ? Number(m[2]) : Number(m[1])) : null;
  return {
    cmd,
    home: fromHome ? path.dirname(path.dirname(fromHome)) : null,
    version: m ? out.match(/version "([^"]+)"/)?.[1] : null,
    major,
  };
}

/**
 * Fail fast with an actionable message before Gradle gets a chance to die on a
 * cryptic "invalid source release: 21" or an AGP lint version-parse error.
 */
function requireAndroidJdk({ release = false } = {}) {
  const java = javaInfo();
  if (!java) {
    fail(
      `no JDK found: Capacitor 7 needs JDK ${MIN_JAVA_MAJOR}+ - install one and set JAVA_HOME ` +
        '(or ANDROID_JAVA_HOME to point at it)',
    );
  }
  if (java.major == null) {
    warn(`could not read the JDK version from \`${java.cmd} -version\`; continuing`);
    return java;
  }
  if (java.major < MIN_JAVA_MAJOR) {
    fail(
      `JDK ${java.version} at ${java.cmd} is too old: Capacitor 7 compiles its Android sources ` +
        `with release ${MIN_JAVA_MAJOR}, so Gradle fails with "invalid source release: 21".\n` +
        `  install JDK ${MIN_JAVA_MAJOR} and point JAVA_HOME (or ANDROID_JAVA_HOME) at it.`,
    );
  }
  if (release && java.major > MIN_JAVA_MAJOR) {
    warn(
      `JDK ${java.version} is newer than what Capacitor 7 / AGP 8.7 targets (${MIN_JAVA_MAJOR}): ` +
        'lintVitalAnalyzeRelease can fail while parsing the JDK version string. ' +
        `If assembleRelease dies in lint, set ANDROID_JAVA_HOME to a JDK ${MIN_JAVA_MAJOR} install.`,
    );
  }
  if (!process.env.BEBOK_GRADLE && java.major > MAX_WRAPPER_GRADLE_JAVA) {
    fail(
      `JDK ${java.version} is too new for the pinned Gradle wrapper (8.11.1): it dies with ` +
        '"Unsupported class file major version" before running a task.\n' +
        `  set JAVA_HOME (or ANDROID_JAVA_HOME) to a JDK ${MIN_JAVA_MAJOR} install, ` +
        `or point BEBOK_GRADLE at a Gradle that supports JDK ${java.major} (8.14+/9.x) - ` +
        'note that AGP 8.7 release lint can then fail on the JDK version string.',
    );
  }
  return java;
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
  if (isWin) {
    return runStep(tag, 'cmd.exe', ['/d', '/s', '/c', `npm ${args.join(' ')}`], { cwd });
  }
  return runStep(tag, 'npm', args, { cwd });
}

function engineBinary(profile, triple) {
  const dir = triple
    ? path.join(ENGINE_DIR, 'target', triple, profile)
    : path.join(ENGINE_DIR, 'target', profile);
  return path.join(dir, `bebok-server${EXE}`);
}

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
  await sweepEngine();
  if (env.RUSTC_WRAPPER) await sccacheStats();
  return bin;
}

function engineEnv(flags, clientPort) {
  const env = {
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
  for (const k of ['BEBOK_TOKEN', 'BEBOK_PORT']) {
    if (process.env[k]) env[k] = process.env[k];
  }
  if (env.BEBOK_TOKEN) log('using pinned BEBOK_TOKEN from env (extension auto-reconnect on)');
  env.BEBOK_DIAGNOSTIC = '1'
  return env;
}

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

/**
 * Android APK: ng build -> `cap sync android` -> Gradle assemble{Debug,Release}.
 * BEBOK_GRADLE overrides the Gradle executable (e.g. a locally installed Gradle
 * when the project wrapper cannot run); otherwise client/android/gradlew(.bat).
 * Release signing is read from the environment only (see app/build.gradle).
 */
async function cmdApk(flags) {
  const release = Boolean(flags.release);
  const task = release ? 'assembleRelease' : 'assembleDebug';
  const androidDir = path.join(CLIENT_DIR, 'android');
  await ensureClientDeps();
  if (!existsSync(CAP_JS)) fail('Capacitor CLI not found - run npm install in client/');

  const java = requireAndroidJdk({ release });
  if (java.home) log(`JDK ${java.version} (${java.home})`);
  else log(`JDK ${java.version} (${java.cmd})`);

  if (release && !process.env.ANDROID_KEYSTORE_PATH) {
    warn('ANDROID_KEYSTORE_PATH is not set: the release APK will be unsigned');
  }

  await runStep(TAGS.client, process.execPath, [NG_JS, 'build'], {
    cwd: CLIENT_DIR,
    env: { NG_CLI_ANALYTICS: 'false' },
  });
  await runStep(TAGS.npm, process.execPath, [CAP_JS, 'sync', 'android'], { cwd: CLIENT_DIR });

  const gradle =
    process.env.BEBOK_GRADLE || path.join(androidDir, isWin ? 'gradlew.bat' : 'gradlew');
  if (!process.env.BEBOK_GRADLE && !existsSync(gradle)) {
    fail(`Gradle wrapper not found: ${gradle} (set BEBOK_GRADLE to a Gradle executable)`);
  }
  // Gradle must run on the JDK we just validated - not on whatever `java` on
  // PATH happens to be. Pinning JAVA_HOME for the child makes the check and
  // the build agree (ANDROID_JAVA_HOME and JAVA_HOME are already resolved).
  const gradleEnv = java.home ? { JAVA_HOME: java.home } : {};
  if (isWin) {
    await runStep(TAGS.bebok, 'cmd', ['/d', '/s', '/c', gradle, task], {
      cwd: androidDir,
      env: gradleEnv,
    });
  } else {
    await runStep(TAGS.bebok, gradle, [task], { cwd: androidDir, env: gradleEnv });
  }

  const outDir = path.join(androidDir, 'app', 'build', 'outputs', 'apk', release ? 'release' : 'debug');
  const apks = existingApks(release);
  if (apks.length === 0) fail(`${task} finished but no .apk was found in ${path.relative(ROOT, outDir)}`);

  log('');
  log(`${c.green('apk build complete')} (${release ? 'release' : 'debug'})`);
  for (const p of apks) {
    const mb = (statSync(p).size / 1048576).toFixed(1);
    log(`  ${path.relative(ROOT, p)}  ${c.dim(`(${mb} MB)`)}`);
  }
  if (release && !process.env.ANDROID_KEYSTORE_PATH) {
    log('an unsigned release APK cannot be installed on a device - sign it (ANDROID_KEYSTORE_PATH) or use the debug APK');
  } else if (release) {
    log('attach the APK to the GitHub Release that matches the version (see the Android note in the About view)');
  }
  return apks;
}

/** APKs already sitting in the Gradle output dir for that build type. */
function existingApks(release) {
  const outDir = path.join(
    CLIENT_DIR,
    'android',
    'app',
    'build',
    'outputs',
    'apk',
    release ? 'release' : 'debug',
  );
  return existsSync(outDir)
    ? readdirSync(outDir).filter((n) => n.endsWith('.apk')).map((n) => path.join(outDir, n))
    : [];
}

/** `adb` from BEBOK_ADB, the Android SDK's platform-tools, or PATH. */
function adbBin() {
  if (process.env.BEBOK_ADB) return process.env.BEBOK_ADB;
  for (const dir of [process.env.ANDROID_HOME, process.env.ANDROID_SDK_ROOT]) {
    if (!dir) continue;
    const p = path.join(dir, 'platform-tools', `adb${EXE}`);
    if (existsSync(p)) return p;
  }
  return findOnPath('adb');
}

/** Android application id (`capacitor.config.ts` appId), used to launch/uninstall. */
function androidAppId() {
  try {
    const src = readFileSync(path.join(CLIENT_DIR, 'capacitor.config.ts'), 'utf8');
    const m = src.match(/appId:\s*['"]([^'"]+)['"]/);
    if (m) return m[1];
  } catch {
    /* fall through to the known id */
  }
  return 'dev.bebok.mobile';
}

/** Parse `adb devices -l` into `{ serial, state }` entries. */
async function adbDevices(adb) {
  const { code, out } = await runCapture(TAGS.bebok, adb, ['devices', '-l']);
  if (code !== 0) fail(`adb devices failed (exit ${code}) - is the adb server healthy?`);
  const devices = [];
  for (const line of out) {
    const m = line.match(/^(\S+)\s+(device|unauthorized|offline|no permissions|recovery|sideload)\b/);
    if (m) devices.push({ serial: m[1], state: m[2] });
  }
  return devices;
}

/** Pick the one USB/emulator device to install on (`--device` / BEBOK_ADB_SERIAL). */
async function pickAdbDevice(adb, flags) {
  const wanted = flags.device || process.env.BEBOK_ADB_SERIAL || '';
  const devices = await adbDevices(adb);
  if (wanted) {
    const hit = devices.find((d) => d.serial === wanted);
    if (!hit) {
      fail(
        `device '${wanted}' is not connected` +
          (devices.length ? ` (connected: ${devices.map((d) => `${d.serial}[${d.state}]`).join(', ')})` : '') +
          ' - check `adb devices`',
      );
    }
    if (hit.state !== 'device') {
      fail(`device '${wanted}' is ${hit.state}: unlock the phone and accept the "Allow USB debugging" prompt`);
    }
    return wanted;
  }
  const usable = devices.filter((d) => d.state === 'device');
  if (usable.length === 0) {
    const locked = devices.filter((d) => d.state === 'unauthorized' || d.state === 'offline');
    if (locked.length > 0) {
      fail(
        `phone ${locked.map((d) => d.serial).join(', ')} is ${locked[0].state}: ` +
          'unlock it and accept the "Allow USB debugging" prompt (re-plug the cable if it does not appear)',
      );
    }
    fail(
      'no Android device found - connect the phone over USB, enable Developer options -> USB debugging, ' +
        'accept the RSA prompt, then re-run (adb must list it)',
    );
  }
  if (usable.length > 1) {
    fail(
      `multiple devices connected: ${usable.map((d) => d.serial).join(', ')} - ` +
        'pick one with `--device <serial>` (or set BEBOK_ADB_SERIAL)',
    );
  }
  return usable[0].serial;
}

/** Prefer the app's own APK over e.g. androidTest artefacts. */
function pickApkForInstall(apks) {
  return apks.find((p) => /(^|[/\\])app-(debug|release[^/\\]*)\.apk$/.test(p)) ?? apks[0];
}

/**
 * Build the APK and install it on the USB-connected phone via adb
 * (`apk-install`): `apk` (or --skip-build to reuse the last APK) -> `adb -s
 * <serial> install -r` -> launch. A signature/version mismatch (debug APK
 * replacing a release build or vice versa) uninstalls the app first and says
 * that the app's on-device data went with it.
 */
async function cmdApkInstall(flags) {
  const release = Boolean(flags.release);
  const adb = adbBin();
  if (!adb) {
    fail(
      'adb not found - install Android platform-tools and put `adb` on PATH, ' +
        'or set ANDROID_HOME (platform-tools/adb) / BEBOK_ADB',
    );
  }
  const serial = await pickAdbDevice(adb, flags);
  log(`device: ${c.bold(serial)}`);

  let apks;
  if (flags['skip-build']) {
    apks = existingApks(release);
    if (apks.length === 0) {
      fail(`--skip-build: no ${release ? 'release' : 'debug'} APK found - run \`npm run apk\` first`);
    }
    log('reusing the existing APK (--skip-build)');
  } else {
    apks = await cmdApk(flags);
  }
  const apk = pickApkForInstall(apks);
  const pkg = androidAppId();
  const installArgs = ['-s', serial, 'install', '-r', apk];
  let result = await runCapture(TAGS.bebok, adb, installArgs);
  let text = result.out.join('\n');

  if (/INSTALL_FAILED_UPDATE_INCOMPATIBLE|INSTALL_FAILED_VERSION_DOWNGRADE/.test(text)) {
    warn(
      `signature/version mismatch installing over the existing ${pkg} ` +
        '(debug vs release build) - uninstalling it first; the app data on the phone is wiped',
    );
    await runCapture(TAGS.bebok, adb, ['-s', serial, 'uninstall', pkg]);
    result = await runCapture(TAGS.bebok, adb, installArgs);
    text = result.out.join('\n');
  } else if (/INSTALL_FAILED_USER_RESTRICTED/.test(text)) {
    warn('the phone blocked the install: enable "Install via USB" (MIUI/Xiaomi) and retry');
  }

  if (result.code !== 0 || /Failure/.test(text)) {
    const failure = text.split('\n').find((l) => /Failure|error/i.test(l));
    fail(`adb install failed${failure ? `: ${failure.trim()}` : ''} - full output above`);
  }
  const mb = (statSync(apk).size / 1048576).toFixed(1);
  log(`${c.green('installed')} ${path.relative(ROOT, apk)} ${c.dim(`(${mb} MB)`)} on ${serial}`);

  if (!flags['no-launch']) {
    const launch = await runCapture(TAGS.bebok, adb, [
      '-s',
      serial,
      'shell',
      'am',
      'start',
      '-n',
      `${pkg}/.MainActivity`,
    ]);
    if (launch.code !== 0 || /Error|Exception/.test(launch.out.join('\n'))) {
      warn(`installed, but launching ${pkg} failed - open the Bebok app manually`);
    } else {
      log(`launched ${pkg}`);
    }
  }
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
    await runStep(
      TAGS.tauri,
      process.execPath,
      [TAURI_JS, 'build', '--ci', '--target', triple, '--bundles', bundles],
      { cwd: CLIENT_DIR, env: { NG_CLI_ANALYTICS: 'false' } },
    );
  }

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
  const java = javaInfo();
  const javaOk = !!java && (java.major ?? MIN_JAVA_MAJOR) >= MIN_JAVA_MAJOR;
  add(
    'JDK (android)',
    javaOk,
    java
      ? `JDK ${java.version ?? '?'} at ${java.cmd}${javaOk ? '' : ` - needs ${MIN_JAVA_MAJOR}+ for the APK build`}`
      : `not found - needed for the APK build (JDK ${MIN_JAVA_MAJOR}+)`,
    false,
  );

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

const USAGE = `usage: node scripts/bebok.mjs <command> [flags]

commands
  doctor           check rustc/cargo, node/npm, tauri cli and OS-level Tauri deps
  full-build-dev   build engine (dev) + start it + ng serve; opens with the token wired
  full-build-app   engine release + sidecar + Tauri bundles for this OS (+ SHA256 report)
  apk              Android debug APK: ng build + cap sync + gradle assembleDebug
  apk-release      Android release APK: same, assembleRelease (signed when ANDROID_KEYSTORE_PATH is set)
  apk-install      Android debug APK + install it on a USB-connected phone (adb), then launch it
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

flags (apk-install)
  --device <serial>   target device (default: the only connected one; see \`adb devices\`)
  --release           install the release APK instead of the debug one
  --skip-build        reuse the APK from the last build (fast re-install after a rebuild)
  --no-launch         do not open the app after installing

env (apk / apk-release)
  BEBOK_GRADLE              Gradle executable to use instead of client/android/gradlew(.bat)
  ANDROID_JAVA_HOME         JDK the APK build runs on (checked first, then JAVA_HOME, then \`java\` on PATH)
  ANDROID_KEYSTORE_PATH     release keystore file (enables signing; never commit it)
  ANDROID_KEYSTORE_PASSWORD keystore password
  ANDROID_KEY_ALIAS         key alias inside the keystore
  ANDROID_KEY_PASSWORD      key password
  ANDROID_HOME / ANDROID_SDK_ROOT   where adb lives (platform-tools/adb); else adb on PATH

env (apk-install)
  BEBOK_ADB            explicit path to adb
  BEBOK_ADB_SERIAL     default device serial (same as --device)
  Needs a JDK that Capacitor 7 compiles against (release 21): the command fails fast
  with a clear message when JDK ${MIN_JAVA_MAJOR}+ is missing, before Gradle runs.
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
        'skip-build': { type: 'boolean', default: false },
        'no-launch': { type: 'boolean', default: false },
        device: { type: 'string' },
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
    case 'apk':
      return cmdApk(flags);
    case 'apk-release':
      return cmdApk({ ...flags, release: true });
    case 'apk-install':
    case 'apk:install':
      return cmdApkInstall(flags);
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
