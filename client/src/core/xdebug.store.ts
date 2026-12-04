/**
 * Xdebug (DBGp) debugger state for the current project.
 *
 * One signal store shared by the Debug panel (right drawer and the bottom dock
 * of the Explorer) and the editor gutter. The engine owns everything (listener,
 * sessions, breakpoints persisted in `<project>/.bebok/xdebug-breakpoints.json`);
 * this store mirrors `GET /xdebug/status` and keeps it current from the
 * `xdebug.*` SSE events:
 *
 * - `xdebug.listening`          `{ listening, port, bind, error? }`
 * - `xdebug.session.started`    `{ debugSessionId, session }`
 * - `xdebug.running`            `{ debugSessionId, command }`
 * - `xdebug.break`              `{ debugSessionId, file, remoteFile, line, reason, exception, frames }`
 * - `xdebug.output`             `{ debugSessionId, stream, text }`
 * - `xdebug.session.ended`      `{ debugSessionId }`
 * - `xdebug.breakpoints.changed` `{ breakpoints }`
 * - `xdebug.tunnel`             `TunnelStatus`
 * - `xdebug.run`                `XdebugRun` (request / command Bebok started)
 *
 * A break shows the paused line: in the Explorer the file is opened on that
 * line; elsewhere the Debug drawer panel is revealed instead of stealing the
 * screen. Clicking a frame always opens the Explorer.
 */

import { Injectable, computed, effect, inject, signal, untracked } from '@angular/core';
import { Router } from '@angular/router';

import { EngineClient } from './engine-client.service';
import {
  EngineEvent,
  XdebugAction,
  XdebugBreakpoint,
  XdebugEvalResponse,
  XdebugFrame,
  XdebugProperty,
  XdebugRun,
  XdebugSessionInfo,
  XdebugStatus,
  XdebugTunnelStatus,
} from './engine.dtos';
import { EventsStore } from './events.store';
import { ExplorerSelectionStore } from './explorer-selection.store';
import { UiPrefsStore } from './ui-prefs.store';
import { ProjectSessionsStore } from '../ui/shell/project-sessions.store';

/** Output kept per session (characters); older text is dropped. */
const OUTPUT_CAP = 64_000;

/** Compare engine and client directory strings (slashes, trailing slash, drive case). */
export function sameDirectory(a: string | null | undefined, b: string | null | undefined): boolean {
  if (!a || !b) {
    return false;
  }
  const norm = (d: string): string => {
    let s = d.replace(/\\/g, '/');
    while (s.length > 1 && s.endsWith('/')) {
      s = s.slice(0, -1);
    }
    return /^[a-zA-Z]:/.test(s) ? s.toLowerCase() : s;
  };
  return norm(a) === norm(b);
}

/** A watch expression and its last value. */
export interface XdebugWatch {
  expression: string;
  result: XdebugProperty | null;
  error: string | null;
}

function describe(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  // `engine POST /x -> 400: {"error":"..."}` -> the engine's message.
  const json = raw.indexOf('{');
  if (json >= 0) {
    try {
      const body = JSON.parse(raw.slice(json)) as { error?: unknown; message?: unknown };
      const msg = body.error ?? body.message;
      if (typeof msg === 'string' && msg) {
        return msg;
      }
    } catch {
      /* not JSON */
    }
  }
  return raw;
}

function watchesKey(directory: string): string {
  return `bebok.xdebug.watches:${directory}`;
}

@Injectable({ providedIn: 'root' })
export class XdebugStore {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);
  private readonly project = inject(ProjectSessionsStore);
  private readonly router = inject(Router);
  private readonly selection = inject(ExplorerSelectionStore);
  private readonly prefs = inject(UiPrefsStore);

  /** Project the store follows (the current project, or the Explorer's directory). */
  readonly directory = signal<string | null>(null);
  readonly status = signal<XdebugStatus | null>(null);
  readonly error = signal<string | null>(null);
  /** Request in flight (`listen`, an action name, ...); disables the buttons. */
  readonly busy = signal<string | null>(null);

  readonly sessions = signal<XdebugSessionInfo[]>([]);
  readonly breakpoints = signal<XdebugBreakpoint[]>([]);
  readonly tunnels = signal<XdebugTunnelStatus[]>([]);
  /** Last debugged request / command started from Bebok. */
  readonly lastRun = signal<XdebugRun | null>(null);
  /** Session the panel shows (defaults to the newest live one). */
  readonly selectedId = signal<string | null>(null);
  /** Frames of each paused session (from `xdebug.break` or `GET stack`). */
  readonly frames = signal<Record<string, XdebugFrame[]>>({});
  /** Selected stack depth of the shown session. */
  readonly frameDepth = signal(0);
  /** Script output per session. */
  readonly output = signal<Record<string, string>>({});
  readonly watches = signal<XdebugWatch[]>([]);
  /** Bumped on every break / frame change so variable trees reload. */
  readonly pauseVersion = signal(0);

  readonly enabled = computed(() => !!this.status()?.enabled);
  readonly listening = computed(() => !!this.status()?.listening);
  readonly session = computed<XdebugSessionInfo | null>(() => {
    const all = this.sessions();
    const id = this.selectedId();
    return (
      all.find((s) => s.id === id) ??
      all.find((s) => s.state === 'break') ??
      all.find((s) => s.state !== 'stopped') ??
      all[0] ??
      null
    );
  });
  readonly paused = computed(() => this.session()?.state === 'break');
  readonly live = computed(() => {
    const s = this.session();
    return !!s && s.state !== 'stopped';
  });
  readonly currentFrames = computed<XdebugFrame[]>(() => {
    const s = this.session();
    return s && s.state === 'break' ? (this.frames()[s.id] ?? []) : [];
  });
  /** Location of the selected frame (project-relative file + line). */
  readonly currentLocation = computed<{ file: string | null; line: number } | null>(() => {
    const s = this.session();
    if (!s || s.state !== 'break') {
      return null;
    }
    const frame = this.currentFrames()[this.frameDepth()];
    if (frame) {
      return { file: frame.file ?? null, line: frame.line };
    }
    return s.line ? { file: s.file ?? null, line: s.line } : null;
  });
  /** Where execution is paused (top frame), for the gutter arrow. */
  readonly execLocation = computed<{ file: string; line: number } | null>(() => {
    const s = this.session();
    return s && s.state === 'break' && s.file && s.line ? { file: s.file, line: s.line } : null;
  });
  readonly sessionOutput = computed(() => {
    const s = this.session();
    return s ? (this.output()[s.id] ?? '') : '';
  });
  /** Debugging is in progress or ready: decides whether the Explorer dock shows. */
  readonly active = computed(
    () => this.listening() || this.sessions().some((s) => s.state !== 'stopped'),
  );

  private loadSeq = 0;

  constructor() {
    this.events.start();
    this.events.onEvent((e) => this.onEvent(e));
    // Follow the current project (the Explorer may point it elsewhere).
    effect(() => {
      const dir = this.project.directory();
      if (dir) {
        untracked(() => this.follow(dir));
      }
    });
    // Re-sync after an SSE gap.
    effect(() => {
      if (this.events.reconnectVersion() > 0) {
        untracked(() => void this.refresh());
      }
    });
  }

  /** Point the store at `directory` (no-op when it already follows it). */
  follow(directory: string | null): void {
    if (!directory || sameDirectory(directory, this.directory())) {
      return;
    }
    this.directory.set(directory);
    this.status.set(null);
    this.sessions.set([]);
    this.breakpoints.set([]);
    this.tunnels.set([]);
    this.lastRun.set(null);
    this.frames.set({});
    this.output.set({});
    this.selectedId.set(null);
    this.frameDepth.set(0);
    this.error.set(null);
    this.watches.set(this.readWatches(directory));
    void this.refresh();
  }

  async refresh(): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    const seq = ++this.loadSeq;
    try {
      const status = await this.engine.xdebugStatus(dir);
      if (seq !== this.loadSeq) {
        return;
      }
      this.adopt(status);
      // Paused sessions found on load: fetch their stacks.
      for (const s of status.sessions) {
        if (s.state === 'break' && !this.frames()[s.id]) {
          void this.loadStack(s.id);
        }
      }
    } catch (err) {
      if (seq === this.loadSeq) {
        this.error.set(describe(err));
      }
    }
  }

  private adopt(status: XdebugStatus): void {
    this.status.set(status);
    this.sessions.set(status.sessions);
    this.breakpoints.set(status.breakpoints);
    this.tunnels.set(status.tunnels);
    this.lastRun.set(status.lastRun ?? null);
  }

  // -- breakpoints ------------------------------------------------------------

  /** Breakpoints of one project-relative file, keyed by line. */
  breakpointsFor(file: string | null): Map<number, XdebugBreakpoint> {
    const out = new Map<number, XdebugBreakpoint>();
    if (!file) {
      return out;
    }
    for (const bp of this.breakpoints()) {
      if (bp.file === file) {
        out.set(bp.line, bp);
      }
    }
    return out;
  }

  /**
   * Gutter click. The engine moves a breakpoint off a non-executable line
   * (brace, comment, blank) to the next statement. Adding one also starts
   * listening, so the next triggered request stops there.
   */
  async toggleBreakpoint(file: string, line: number): Promise<void> {
    await this.run(null, async (dir) => {
      const res = await this.engine.xdebugToggleBreakpoint(dir, file, line);
      if (res.breakpoint && !this.listening()) {
        this.adopt(await this.engine.xdebugListen(dir, true));
      }
    });
  }

  /**
   * Debug a URL (`http(s)://…`) or a CLI command (`ddev exec php bin/x.php`):
   * the engine starts it in the background with the Xdebug trigger.
   */
  async runTarget(target: string): Promise<void> {
    const t = target.trim();
    if (!t) {
      return;
    }
    await this.run('runTarget', async (dir) => {
      const spec = /^https?:\/\//i.test(t) ? { url: t } : { command: t };
      this.lastRun.set(await this.engine.xdebugRun(dir, spec));
      if (!this.listening()) {
        await this.refresh();
      }
    });
  }

  async setBreakpointEnabled(bp: XdebugBreakpoint, enabled: boolean): Promise<void> {
    await this.run(null, async (dir) => {
      await this.engine.xdebugUpdateBreakpoint(dir, bp.id, { enabled });
    });
  }

  async setBreakpointCondition(bp: XdebugBreakpoint, condition: string): Promise<void> {
    await this.run(null, async (dir) => {
      await this.engine.xdebugUpdateBreakpoint(dir, bp.id, { condition: condition.trim() });
    });
  }

  async removeBreakpoint(bp: XdebugBreakpoint): Promise<void> {
    await this.run(null, async (dir) => {
      await this.engine.xdebugRemoveBreakpoint(dir, bp.id);
    });
  }

  async clearBreakpoints(): Promise<void> {
    await this.run(null, async (dir) => {
      await this.engine.xdebugClearBreakpoints(dir);
    });
  }

  // -- listener / sessions ----------------------------------------------------

  async setListening(enabled: boolean): Promise<void> {
    await this.run('listen', async (dir) => {
      this.adopt(await this.engine.xdebugListen(dir, enabled));
    });
  }

  async action(action: XdebugAction): Promise<void> {
    const s = this.session();
    if (!s) {
      return;
    }
    await this.run(action, async (dir) => {
      const res = await this.engine.xdebugAction(dir, s.id, action);
      this.upsertSession(res.session);
    });
  }

  async clearEnded(): Promise<void> {
    await this.run(null, async (dir) => {
      this.adopt(await this.engine.xdebugClearSessions(dir));
    });
  }

  selectSession(id: string): void {
    this.selectedId.set(id);
    this.frameDepth.set(0);
    this.pauseVersion.update((v) => v + 1);
    const s = this.sessions().find((x) => x.id === id);
    if (s?.state === 'break' && !this.frames()[id]) {
      void this.loadStack(id);
    }
  }

  /** Select a stack frame and show its location. */
  selectFrame(depth: number): void {
    this.frameDepth.set(depth);
    this.pauseVersion.update((v) => v + 1);
    const loc = this.currentLocation();
    if (loc?.file) {
      this.reveal(loc.file, loc.line, true);
    }
    void this.evaluateWatches();
  }

  // -- inspection -------------------------------------------------------------

  async contexts(): Promise<{ id: number; name: string }[]> {
    const s = this.session();
    const dir = this.directory();
    if (!s || !dir || s.state !== 'break') {
      return [];
    }
    return this.engine.xdebugContexts(dir, s.id, this.frameDepth());
  }

  async variables(context: number): Promise<XdebugProperty[]> {
    const s = this.session();
    const dir = this.directory();
    if (!s || !dir || s.state !== 'break') {
      return [];
    }
    return this.engine.xdebugVariables(dir, s.id, this.frameDepth(), context);
  }

  async property(fullname: string, context: number, page = 0): Promise<XdebugProperty | null> {
    const s = this.session();
    const dir = this.directory();
    if (!s || !dir || s.state !== 'break') {
      return null;
    }
    return this.engine.xdebugProperty(dir, s.id, fullname, this.frameDepth(), context, page);
  }

  async evaluate(expression: string): Promise<XdebugEvalResponse> {
    const s = this.session();
    const dir = this.directory();
    if (!s || !dir || s.state !== 'break') {
      return { ok: false, error: 'not paused' };
    }
    try {
      return await this.engine.xdebugEval(dir, s.id, expression);
    } catch (err) {
      return { ok: false, error: describe(err) };
    }
  }

  // -- watches ----------------------------------------------------------------

  addWatch(expression: string): void {
    const expr = expression.trim();
    if (!expr || this.watches().some((w) => w.expression === expr)) {
      return;
    }
    this.watches.update((list) => [...list, { expression: expr, result: null, error: null }]);
    this.saveWatches();
    void this.evaluateWatches();
  }

  removeWatch(expression: string): void {
    this.watches.update((list) => list.filter((w) => w.expression !== expression));
    this.saveWatches();
  }

  async evaluateWatches(): Promise<void> {
    if (!this.paused()) {
      return;
    }
    const list = this.watches();
    const results = await Promise.all(list.map((w) => this.evaluate(w.expression)));
    this.watches.set(
      list.map((w, i) => ({
        expression: w.expression,
        result: results[i].ok ? (results[i].result ?? null) : null,
        error: results[i].ok ? null : (results[i].error ?? 'error'),
      })),
    );
  }

  private readWatches(directory: string): XdebugWatch[] {
    try {
      const raw = localStorage.getItem(watchesKey(directory));
      const list = raw ? (JSON.parse(raw) as unknown) : [];
      return Array.isArray(list)
        ? list
            .filter((x): x is string => typeof x === 'string')
            .map((expression) => ({ expression, result: null, error: null }))
        : [];
    } catch {
      return [];
    }
  }

  private saveWatches(): void {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    try {
      localStorage.setItem(
        watchesKey(dir),
        JSON.stringify(this.watches().map((w) => w.expression)),
      );
    } catch {
      /* storage unavailable */
    }
  }

  // -- events -----------------------------------------------------------------

  private onEvent(event: EngineEvent): void {
    if (event.type === 'config.changed') {
      // `xdebug.enabled` / port / servers may have changed.
      if (!event.directory || sameDirectory(event.directory, this.directory())) {
        void this.refresh();
      }
      return;
    }
    if (!event.type.startsWith('xdebug.') || !sameDirectory(event.directory, this.directory())) {
      return;
    }
    const p = (event.properties ?? {}) as Record<string, unknown>;
    const id = typeof p['debugSessionId'] === 'string' ? p['debugSessionId'] : null;
    switch (event.type) {
      case 'xdebug.listening': {
        const status = this.status();
        if (status) {
          this.status.set({
            ...status,
            listening: !!p['listening'],
            port: typeof p['port'] === 'number' ? p['port'] : status.port,
            bind: typeof p['bind'] === 'string' ? p['bind'] : status.bind,
          });
        }
        this.error.set(typeof p['error'] === 'string' ? p['error'] : null);
        if (!p['listening']) {
          this.tunnels.set([]);
        }
        break;
      }
      case 'xdebug.session.started': {
        const info = p['session'] as XdebugSessionInfo | undefined;
        if (info) {
          this.upsertSession(info);
          this.selectedId.set(info.id);
          this.frameDepth.set(0);
        }
        break;
      }
      case 'xdebug.running':
        if (id) {
          this.patchSession(id, {
            state: 'running',
            file: undefined,
            remote_file: undefined,
            line: undefined,
            reason: undefined,
            exception: undefined,
          });
          this.frames.update((f) => ({ ...f, [id]: [] }));
        }
        break;
      case 'xdebug.break':
        if (id) {
          this.onBreak(id, p);
        }
        break;
      case 'xdebug.output':
        if (id && typeof p['text'] === 'string') {
          const text = p['text'];
          this.output.update((o) => {
            const next = (o[id] ?? '') + text;
            return { ...o, [id]: next.length > OUTPUT_CAP ? next.slice(-OUTPUT_CAP) : next };
          });
        }
        break;
      case 'xdebug.session.ended':
        if (id) {
          this.patchSession(id, { state: 'stopped', file: undefined, line: undefined });
        }
        break;
      case 'xdebug.breakpoints.changed':
        if (Array.isArray(p['breakpoints'])) {
          this.breakpoints.set(p['breakpoints'] as XdebugBreakpoint[]);
        }
        break;
      case 'xdebug.run':
        if (typeof p['id'] === 'string') {
          this.lastRun.set(p as unknown as XdebugRun);
        }
        break;
      case 'xdebug.tunnel': {
        const t = p as unknown as XdebugTunnelStatus;
        if (typeof t.server === 'string') {
          this.tunnels.update((list) => {
            const rest = list.filter((x) => x.server !== t.server);
            return [...rest, t].sort((a, b) => a.server.localeCompare(b.server));
          });
        }
        break;
      }
    }
  }

  private onBreak(id: string, p: Record<string, unknown>): void {
    const file = typeof p['file'] === 'string' ? p['file'] : undefined;
    const line = typeof p['line'] === 'number' ? p['line'] : undefined;
    const known = this.sessions().some((s) => s.id === id);
    this.patchSession(id, {
      state: 'break',
      file,
      remote_file: typeof p['remoteFile'] === 'string' ? p['remoteFile'] : undefined,
      line,
      reason: typeof p['reason'] === 'string' ? p['reason'] : undefined,
      exception: typeof p['exception'] === 'string' ? p['exception'] : undefined,
    });
    if (!known) {
      void this.refresh();
    }
    if (Array.isArray(p['frames'])) {
      this.frames.update((f) => ({ ...f, [id]: p['frames'] as XdebugFrame[] }));
    }
    this.selectedId.set(id);
    this.frameDepth.set(0);
    this.pauseVersion.update((v) => v + 1);
    if (file && line) {
      this.reveal(file, line, false);
    } else {
      this.prefs.revealRightDrawerPanel('debug');
    }
    void this.evaluateWatches();
  }

  /**
   * Show `file:line`. In the Explorer (or when `navigate`) open it there;
   * otherwise reveal the Debug drawer panel and leave the screen alone.
   */
  reveal(file: string, line: number, navigate: boolean): void {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    const inExplorer = this.router.url.startsWith('/explorer');
    if (!inExplorer && !navigate) {
      this.prefs.revealRightDrawerPanel('debug');
      return;
    }
    this.selection.openInExplorer(dir, file, line);
    if (!inExplorer) {
      void this.router.navigate(['/explorer'], { queryParams: { directory: dir } });
    }
  }

  private async loadStack(id: string): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    try {
      const frames = await this.engine.xdebugStack(dir, id);
      this.frames.update((f) => ({ ...f, [id]: frames }));
    } catch {
      /* session gone */
    }
  }

  private upsertSession(info: XdebugSessionInfo): void {
    this.sessions.update((list) => {
      const idx = list.findIndex((s) => s.id === info.id);
      if (idx < 0) {
        return [info, ...list];
      }
      const next = list.slice();
      next[idx] = info;
      return next;
    });
  }

  private patchSession(id: string, patch: Partial<XdebugSessionInfo>): void {
    this.sessions.update((list) => list.map((s) => (s.id === id ? { ...s, ...patch } : s)));
  }

  private async run(label: string | null, fn: (dir: string) => Promise<void>): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    if (label) {
      this.busy.set(label);
    }
    this.error.set(null);
    try {
      await fn(dir);
    } catch (err) {
      this.error.set(describe(err));
    } finally {
      if (label) {
        this.busy.set(null);
      }
    }
  }
}
