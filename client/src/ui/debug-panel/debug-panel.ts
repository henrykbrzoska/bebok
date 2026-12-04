/**
 * Xdebug Debug panel - the PhpStorm-style debugger window.
 *
 * Rendered in two places from one component:
 * - `layout="wide"`: docked at the bottom of the Explorer (Frames | Variables
 *   | Watches + Console side by side, breakpoints and output below);
 * - `layout="stack"`: the right-drawer "Debug" section (everything stacked).
 *
 * All state lives in `XdebugStore`; this component only renders and sends
 * input. Shortcuts while a session is paused: F9 resume, F8 step over,
 * F7 step into, Shift+F8 step out (PhpStorm defaults).
 */

import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  input,
  signal,
  untracked,
} from '@angular/core';
import { Router } from '@angular/router';

import {
  XdebugAction,
  XdebugBreakpoint,
  XdebugContextName,
  XdebugFrame,
  XdebugProperty,
} from '../../core/engine.dtos';
import { XdebugStore } from '../../core/xdebug.store';
import { I18nService } from '../../i18n/i18n.service';
import { MessageKey } from '../../i18n/index';
import { XdebugVar, xdebugValue } from './xdebug-var';

interface EvalEntry {
  expression: string;
  result: XdebugProperty | null;
  error: string | null;
}

function runKey(directory: string): string {
  return `bebok.xdebug.runTarget:${directory}`;
}

/** Last path segment (`src/a/b.php` -> `b.php`). */
function baseName(path: string): string {
  const i = path.replace(/\\/g, '/').lastIndexOf('/');
  return i >= 0 ? path.slice(i + 1) : path;
}

@Component({
  selector: 'app-debug-panel',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [XdebugVar],
  templateUrl: './debug-panel.html',
  styleUrl: './debug-panel.css',
  host: {
    '[class.wide]': "layout() === 'wide'",
    '(document:keydown)': 'onKeydown($event)',
  },
})
export class DebugPanel {
  readonly store = inject(XdebugStore);
  private readonly i18n = inject(I18nService);
  private readonly router = inject(Router);

  readonly t = this.i18n.t.bind(this.i18n);
  readonly layout = input<'stack' | 'wide'>('stack');

  readonly contexts = signal<XdebugContextName[]>([]);
  readonly contextId = signal(0);
  readonly variables = signal<XdebugProperty[]>([]);
  readonly varsLoading = signal(false);
  readonly varsError = signal<string | null>(null);

  readonly evalInput = signal('');
  readonly evalHistory = signal<EvalEntry[]>([]);
  readonly evalBusy = signal(false);
  readonly watchInput = signal('');
  /** URL or CLI command to debug (remembered per project). */
  readonly runInput = signal('');
  /** Site URL of the first server (ddev detected), offered as the default target. */
  readonly defaultTarget = computed(
    () => this.store.status()?.servers.find((s) => s.host)?.host ?? '',
  );

  /** Breakpoint whose condition is being edited. */
  readonly editingCondition = signal<string | null>(null);
  readonly conditionDraft = signal('');

  readonly baseName = baseName;
  readonly valueOf = xdebugValue;

  readonly session = this.store.session;
  readonly paused = this.store.paused;
  readonly frames = this.store.currentFrames;

  readonly stateLabel = computed<MessageKey>(() => {
    switch (this.session()?.state) {
      case 'break':
        return 'xdebug.statePaused';
      case 'running':
      case 'starting':
        return 'xdebug.stateRunning';
      case 'stopping':
      case 'stopped':
        return 'xdebug.stateStopped';
      default:
        return 'xdebug.stateIdle';
    }
  });

  readonly canStep = computed(() => this.paused() && this.store.busy() === null);
  readonly canStop = computed(() => this.store.live() && this.store.busy() === null);
  readonly hasEnded = computed(() => this.store.sessions().some((s) => s.state === 'stopped'));

  readonly actions: { id: XdebugAction; icon: string; key: MessageKey; shortcut: string }[] = [
    { id: 'run', icon: '▶', key: 'xdebug.resume', shortcut: 'F9' },
    { id: 'step_over', icon: '↷', key: 'xdebug.stepOver', shortcut: 'F8' },
    { id: 'step_into', icon: '↓', key: 'xdebug.stepInto', shortcut: 'F7' },
    { id: 'step_out', icon: '↑', key: 'xdebug.stepOut', shortcut: 'Shift+F8' },
  ];

  private varsSeq = 0;

  constructor() {
    effect(() => {
      const dir = this.store.directory();
      untracked(() => this.runInput.set(dir ? (localStorage.getItem(runKey(dir)) ?? '') : ''));
    });
    // Reload contexts + variables whenever execution pauses, the frame or
    // the session changes (`pauseVersion`) or another context tab is picked.
    effect(() => {
      this.store.pauseVersion();
      const paused = this.paused();
      const id = this.session()?.id;
      const ctx = this.contextId();
      untracked(() => void this.loadVariables(paused, id, ctx));
    });
  }

  private async loadVariables(paused: boolean, id: string | undefined, ctx: number): Promise<void> {
    const seq = ++this.varsSeq;
    if (!paused || !id) {
      this.variables.set([]);
      this.varsError.set(null);
      return;
    }
    this.varsLoading.set(true);
    this.varsError.set(null);
    try {
      if (this.contexts().length === 0) {
        const names = await this.store.contexts();
        if (seq !== this.varsSeq) {
          return;
        }
        this.contexts.set(names);
      }
      const vars = await this.store.variables(ctx);
      if (seq === this.varsSeq) {
        this.variables.set(vars);
      }
    } catch (err) {
      if (seq === this.varsSeq) {
        this.varsError.set(err instanceof Error ? err.message : String(err));
        this.variables.set([]);
      }
    } finally {
      if (seq === this.varsSeq) {
        this.varsLoading.set(false);
      }
    }
  }

  // -- toolbar ---------------------------------------------------------------

  toggleListen(): void {
    void this.store.setListening(!this.store.listening());
  }

  act(action: XdebugAction): void {
    void this.store.action(action);
  }

  selectSession(event: Event): void {
    this.store.selectSession((event.target as HTMLSelectElement).value);
  }

  openSettings(): void {
    void this.router.navigate(['/settings'], { queryParams: { tab: 'general' } });
  }

  onKeydown(event: KeyboardEvent): void {
    if (!this.canStep() || event.ctrlKey || event.metaKey || event.altKey) {
      return;
    }
    let action: XdebugAction | null = null;
    if (event.key === 'F9' && !event.shiftKey) {
      action = 'run';
    } else if (event.key === 'F8') {
      action = event.shiftKey ? 'step_out' : 'step_over';
    } else if (event.key === 'F7' && !event.shiftKey) {
      action = 'step_into';
    }
    if (action) {
      event.preventDefault();
      this.act(action);
    }
  }

  /** Start the URL / command with the Xdebug trigger (empty = the site URL). */
  runTarget(): void {
    const target = this.runInput().trim() || this.defaultTarget();
    const dir = this.store.directory();
    if (!target || this.store.busy() !== null) {
      return;
    }
    this.runInput.set(target);
    try {
      if (dir) {
        localStorage.setItem(runKey(dir), target);
      }
    } catch {
      /* storage unavailable */
    }
    void this.store.runTarget(target);
  }

  runSummary(): string {
    const r = this.store.lastRun();
    if (!r) {
      return '';
    }
    const code = r.status ?? r.exitCode;
    const parts: string[] = [r.state];
    if (code !== undefined && code !== null) {
      parts.push(String(code));
    }
    if (r.ms !== undefined) {
      parts.push(`${(r.ms / 1000).toFixed(1)}s`);
    }
    return parts.join(' · ');
  }

  // -- frames ----------------------------------------------------------------

  selectFrame(frame: XdebugFrame): void {
    this.store.selectFrame(frame.level);
  }

  openLocation(): void {
    const s = this.session();
    if (s?.file && s.line) {
      this.store.reveal(s.file, s.line, true);
    }
  }

  frameLabel(frame: XdebugFrame): string {
    const file = frame.file ?? frame.remote_file;
    return `${baseName(file)}:${frame.line}`;
  }

  // -- variables -------------------------------------------------------------

  selectContext(id: number): void {
    this.contextId.set(id);
  }

  // -- evaluate / watches ----------------------------------------------------

  async evaluate(): Promise<void> {
    const expression = this.evalInput().trim();
    if (!expression || !this.paused() || this.evalBusy()) {
      return;
    }
    this.evalBusy.set(true);
    try {
      const res = await this.store.evaluate(expression);
      this.evalHistory.update((list) =>
        [
          {
            expression,
            result: res.ok ? (res.result ?? null) : null,
            error: res.ok ? null : (res.error ?? 'error'),
          },
          ...list,
        ].slice(0, 20),
      );
      this.evalInput.set('');
    } finally {
      this.evalBusy.set(false);
    }
  }

  addWatch(): void {
    this.store.addWatch(this.watchInput());
    this.watchInput.set('');
  }

  // -- breakpoints -----------------------------------------------------------

  openBreakpoint(bp: XdebugBreakpoint): void {
    this.store.reveal(bp.file, bp.line, true);
  }

  editCondition(bp: XdebugBreakpoint): void {
    this.editingCondition.set(bp.id);
    this.conditionDraft.set(bp.condition ?? '');
  }

  saveCondition(bp: XdebugBreakpoint): void {
    if (this.editingCondition() !== bp.id) {
      return;
    }
    this.editingCondition.set(null);
    if ((bp.condition ?? '') !== this.conditionDraft().trim()) {
      void this.store.setBreakpointCondition(bp, this.conditionDraft());
    }
  }

  // -- helpers ---------------------------------------------------------------

  valueOfInput(event: Event): string {
    return (event.target as HTMLInputElement).value;
  }

  checkedOf(event: Event): boolean {
    return (event.target as HTMLInputElement).checked;
  }
}
