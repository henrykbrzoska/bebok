
import { Component, OnDestroy, OnInit, computed, effect, inject, signal } from '@angular/core';
import { ActivatedRoute } from '@angular/router';

import { EngineClient } from '../../core/engine-client.service';
import { ProcessInfo } from '../../core/engine.dtos';
import { ProcessesStore, type ProcessTone, formatUptime, processTone } from '../../core/processes.store';
import { ProjectSessionsStore } from '../../ui/shell/project-sessions.store';
import { I18nService } from '../../i18n/i18n.service';
import { ChatSessionStore } from '../chat/chat-session.store';
import { ContextMenuDirective } from '../../ui/context-menu/context-menu.directive';
import { ContextMenuService } from '../../ui/context-menu/context-menu.service';
import {
  TERMINAL_PROCESS_PROVIDER,
  TERMINAL_TAB_PROVIDER,
  type TerminalProcessPayload,
  type TerminalTabPayload,
} from './terminal.menus';
import { ProcessLogTab } from './process-log-tab';
import { TerminalTab, type TerminalTabStatus } from './terminal-tab';

/** Registry list poll while the screen is visible (F9-14). */
export const PROCESS_POLL_MS = 5_000;
const CLOCK_MS = 1_000;

interface TabMeta {
  ptyId: string;
  title: string;
  status: TerminalTabStatus;
}

@Component({
  selector: 'app-terminal',
  imports: [TerminalTab, ProcessLogTab, ContextMenuDirective],
  templateUrl: './terminal.html',
  styleUrl: './terminal.css',
})
export class TerminalView implements OnInit, OnDestroy {
  private readonly engine = inject(EngineClient);
  private readonly route = inject(ActivatedRoute);
  private readonly i18n = inject(I18nService);
  private readonly session = inject(ChatSessionStore);
  private readonly project = inject(ProjectSessionsStore);
  private readonly menus = inject(ContextMenuService);
  readonly procs = inject(ProcessesStore);

  readonly t = this.i18n.t.bind(this.i18n);

  readonly directory = signal<string | null>(null);
  readonly tabs = signal<TabMeta[]>([]);
  readonly activePtyId = signal<string | null>(null);
  readonly loading = signal(false);
  readonly error = signal<string | null>(null);

  readonly promptPrefix = computed(() => `PS ${this.directory() ?? ''}>`);

  readonly processes = this.procs.processes;
  readonly now = signal(Date.now());
  readonly logTabs = signal<string[]>([]);
  readonly activeLogId = signal<string | null>(null);
  readonly activeProcess = computed<ProcessInfo | null>(() => {
    const id = this.activeLogId();
    return id ? this.procs.byId(id) : null;
  });

  private readonly resolvedSessionId = signal<string | null>(null);

  private nextTabNumber = 1;
  private pollTimer: number | undefined;
  private clockTimer: number | undefined;
  private readonly onVisibility = (): void => {
    if (!document.hidden) {
      void this.refreshProcesses();
    }
  };

  constructor() {
    this.menus.register(TERMINAL_TAB_PROVIDER);
    this.menus.register(TERMINAL_PROCESS_PROVIDER);
    effect(
      () => {
        const meta = this.session.meta();
        const dir = this.directory();
        if (meta && (!dir || meta.directory === dir)) {
          this.resolvedSessionId.set(meta.id);
        }
      },
      { allowSignalWrites: true },
    );
    effect(
      () => {
        const id = this.resolvedSessionId();
        if (id && this.procs.sessionId() !== id) {
          void this.procs.load(id);
        }
      },
      { allowSignalWrites: true },
    );
    effect(
      () => {
        const selected = this.procs.selected();
        if (selected && this.activeLogId() !== selected) {
          this.openLog(selected);
        }
      },
      { allowSignalWrites: true },
    );
    effect(
      () => {
        const dir = this.project.directory();
        if (dir && dir !== this.directory()) {
          this.directory.set(dir);
          this.resolvedSessionId.set(null);
          void this.refresh();
          void this.refreshProcesses();
        }
      },
      { allowSignalWrites: true },
    );
  }

  statusLabel(status: TerminalTabStatus): string {
    switch (status) {
      case 'live':
        return this.i18n.t('term.statusLive');
      case 'connecting':
        return this.i18n.t('term.statusConnecting');
      case 'error':
        return this.i18n.t('term.statusError');
      default:
        return this.i18n.t('term.statusExited');
    }
  }

  async ngOnInit(): Promise<void> {
    this.directory.set(
      this.route.snapshot.queryParamMap.get('directory') ?? this.engine.readLastDirectory(),
    );
    if (!this.engine.connected()) {
      try {
        await this.engine.connect();
      } catch (err) {
        this.error.set(this.describe(err));
        return;
      }
    }
    await this.refresh();
    await this.resolveSession();
    await this.refreshProcesses();
    this.clockTimer = window.setInterval(() => this.now.set(Date.now()), CLOCK_MS);
    this.pollTimer = window.setInterval(() => {
      if (!document.hidden) {
        void this.refreshProcesses();
      }
    }, PROCESS_POLL_MS);
    document.addEventListener('visibilitychange', this.onVisibility);
  }

  ngOnDestroy(): void {
    if (this.clockTimer !== undefined) {
      window.clearInterval(this.clockTimer);
    }
    if (this.pollTimer !== undefined) {
      window.clearInterval(this.pollTimer);
    }
    document.removeEventListener('visibilitychange', this.onVisibility);
  }

  private async resolveSession(): Promise<void> {
    if (this.resolvedSessionId()) {
      return;
    }
    const dir = this.directory();
    if (!dir) {
      return;
    }
    try {
      const sessions = await this.engine.listSessions(dir);
      const roots = sessions.filter((s) => !s.parent);
      const newest = [...(roots.length ? roots : sessions)].sort(
        (a, b) => (b.updated_at ?? 0) - (a.updated_at ?? 0),
      )[0];
      if (newest && !this.resolvedSessionId()) {
        this.resolvedSessionId.set(newest.id);
      }
    } catch {
    }
  }

  async refreshProcesses(): Promise<void> {
    if (!this.resolvedSessionId()) {
      await this.resolveSession();
    }
    const id = this.resolvedSessionId();
    if (id) {
      await this.procs.load(id);
    }
  }

  tone(p: ProcessInfo): ProcessTone {
    return processTone(p);
  }

  processStatusLabel(p: ProcessInfo): string {
    if (p.status === 'running') {
      return this.i18n.t('processes.running');
    }
    const exited = this.i18n.t('processes.exited');
    return p.exit_code !== null && p.exit_code !== undefined
      ? `${exited} · ${this.i18n.t('processes.exitCode', { code: p.exit_code })}`
      : exited;
  }

  uptime(p: ProcessInfo): string {
    const end = p.status === 'running' ? this.now() : p.ended_at ?? this.now();
    return formatUptime(p.started_at, end);
  }

  portBadge(p: ProcessInfo): string {
    if (p.url) {
      try {
        return new URL(p.url).host || p.url;
      } catch {
        return p.url;
      }
    }
    return p.port ? `:${p.port}` : '';
  }

  logTabTitle(id: string): string {
    return this.procs.byId(id)?.command ?? this.i18n.t('processes.log');
  }

  openLog(id: string): void {
    if (!this.logTabs().includes(id)) {
      this.logTabs.update((list) => [...list, id]);
    }
    this.activePtyId.set(null);
    this.activeLogId.set(id);
    this.procs.select(id);
  }

  closeLog(id: string): void {
    this.logTabs.update((list) => list.filter((x) => x !== id));
    if (this.activeLogId() !== id) {
      return;
    }
    const remaining = this.logTabs();
    if (remaining.length > 0) {
      this.openLog(remaining[remaining.length - 1]);
      return;
    }
    this.activeLogId.set(null);
    this.procs.select(null);
    const ptys = this.tabs();
    this.activePtyId.set(ptys.length > 0 ? ptys[ptys.length - 1].ptyId : null);
  }

  tabMenuData(tab: TabMeta): TerminalTabPayload {
    return {
      ptyId: tab.ptyId,
      title: tab.title,
      active: this.activePtyId() === tab.ptyId,
      actions: {
        activate: () => this.activate(tab.ptyId),
        close: () => this.closeTab(tab.ptyId),
        copyTitle: () => void this.menus.copyText(tab.title),
      },
    };
  }

  processMenuData(p: ProcessInfo): TerminalProcessPayload {
    return {
      processId: p.id,
      command: p.command,
      url: p.url ?? null,
      running: p.status === 'running',
      actions: {
        openLog: () => this.openLog(p.id),
        openUrl: () => {
          if (p.url) {
            window.open(p.url, '_blank', 'noopener');
          }
        },
        stop: () => void this.procs.kill(p.id),
        copyCommand: () => void this.menus.copyText(p.command),
      },
    };
  }

  async refresh(): Promise<void> {
    this.loading.set(true);
    this.error.set(null);
    try {
      const ptys = await this.engine.listPtys();
      const existing: TabMeta[] = ptys.map((p, i) => ({
        ptyId: p.pty_id,
        title: p.title ?? p.command,
        status: p.exited ? 'exited' : 'connecting',
      }));
      this.nextTabNumber = Math.max(this.nextTabNumber, existing.length + 1);
      this.tabs.set(existing);
      if (!this.activePtyId() && !this.activeLogId() && existing.length > 0) {
        this.activePtyId.set(existing[0].ptyId);
      }
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.loading.set(false);
    }
  }

  async addTerminal(): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      this.error.set(this.i18n.t('term.noDirectory'));
      return;
    }
    this.error.set(null);
    try {
      const created = await this.engine.createPty(dir);
      const title = this.i18n.t('term.tabTitle', { n: this.nextTabNumber++ });
      this.tabs.update((list) => [
        ...list,
        { ptyId: created.ptyId, title, status: 'connecting' },
      ]);
      this.activate(created.ptyId);
    } catch (err) {
      this.error.set(this.describe(err));
    }
  }

  activate(ptyId: string): void {
    this.activeLogId.set(null);
    this.procs.select(null);
    this.activePtyId.set(ptyId);
  }

  closeTab(ptyId: string): void {
    this.tabs.update((list) => list.filter((t) => t.ptyId !== ptyId));
    if (this.activePtyId() === ptyId) {
      const remaining = this.tabs();
      this.activePtyId.set(
        remaining.length > 0 ? remaining[remaining.length - 1].ptyId : null,
      );
    }
  }

  onStatus(ptyId: string, status: TerminalTabStatus): void {
    this.tabs.update((list) =>
      list.map((t) => (t.ptyId === ptyId ? { ...t, status } : t)),
    );
  }

  describe(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }
}
