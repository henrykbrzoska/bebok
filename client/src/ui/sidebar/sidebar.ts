
import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Router } from '@angular/router';

import { AgentInfo, SessionMeta, isSubAgentSession, parentSessionId } from '../../core/engine.dtos';
import { EngineClient } from '../../core/engine-client.service';
import { EventsStore } from '../../core/events.store';
import { ExplorerSelectionStore } from '../../core/explorer-selection.store';
import { OpenSessionsStore } from '../../core/open-sessions.store';
import { SessionActivityStore } from '../../core/session-activity.store';
import { ToolSafetyStore } from '../../core/tool-safety.store';
import { I18nService } from '../../i18n/i18n.service';
import { LANGUAGES, type Language } from '../../i18n';
import { ContextMenuDirective } from '../context-menu/context-menu.directive';
import { ContextMenuService } from '../context-menu/context-menu.service';
import { BranchBadge } from '../new-session-dialog/branch-badge';
import { NewSessionDialog } from '../new-session-dialog/new-session-dialog';
import { NewSessionDialogStore } from '../new-session-dialog/new-session-dialog.store';
import { ProjectSessionsStore } from '../shell/project-sessions.store';
import { ShellStore, type Screen } from '../shell/shell.store';
import { StatusDot, type StatusTone } from '../status-dot/status-dot';
import { NavIcon, type NavIconName } from './nav-icon';
import { SIDEBAR_SESSION_PROVIDER, isRemoteEngineUrl, type SidebarSessionPayload } from './sidebar.menus';

const ROW_INDENT_PX = 14;
const ROW_BASE_PADDING_PX = 8;
const MAX_ROW_DEPTH = 4;

@Component({
  selector: 'app-sidebar',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [FormsModule, StatusDot, BranchBadge, NewSessionDialog, NavIcon, ContextMenuDirective],
  templateUrl: './sidebar.html',
  styleUrl: './sidebar.css',
})
export class Sidebar {
  readonly shell = inject(ShellStore);
  readonly events = inject(EventsStore);
  readonly project = inject(ProjectSessionsStore);
  readonly tabs = inject(OpenSessionsStore);
  readonly activity = inject(SessionActivityStore);
  private readonly toolSafety = inject(ToolSafetyStore);
  private readonly newSessionDialog = inject(NewSessionDialogStore);
  private readonly engine = inject(EngineClient);
  private readonly i18n = inject(I18nService);
  private readonly router = inject(Router);
  private readonly menus = inject(ContextMenuService);
  private readonly explorerSelection = inject(ExplorerSelectionStore);

  constructor() {
    this.menus.register(SIDEBAR_SESSION_PROVIDER);
  }

  readonly engineUrl = computed(() => this.engine.engineUrlWithToken());
  readonly showEngineUrl = signal(false);
  toggleEngineUrl(): void {
    this.showEngineUrl.update((v) => !v);
  }

  readonly t = this.i18n.t.bind(this.i18n);
  readonly languages = LANGUAGES;
  readonly currentLang = this.i18n.lang;

  readonly expanded = this.shell.sidebarExpanded;
  readonly activeScreen = this.shell.activeScreen;

  readonly width = this.shell.sidebarWidth;
  readonly resizing = signal(false);

  private dragPointerId: number | null = null;
  private dragStartX = 0;
  private dragStartWidth = 0;

  onResizeStart(event: PointerEvent): void {
    event.preventDefault();
    this.dragPointerId = event.pointerId;
    this.dragStartX = event.clientX;
    this.dragStartWidth = this.width();
    this.resizing.set(true);
    (event.target as HTMLElement).setPointerCapture(event.pointerId);
  }

  onResizeMove(event: PointerEvent): void {
    if (this.dragPointerId !== event.pointerId) {
      return;
    }
    this.shell.setSidebarWidth(this.dragStartWidth + (event.clientX - this.dragStartX));
  }

  onResizeEnd(event: PointerEvent): void {
    if (this.dragPointerId !== event.pointerId) {
      return;
    }
    (event.target as HTMLElement).releasePointerCapture(event.pointerId);
    this.dragPointerId = null;
    this.resizing.set(false);
  }

  readonly isDisconnected = this.engine.isDisconnected;

  readonly directory = this.project.directory;
  readonly agents = this.project.agents;

  readonly search = signal('');
  readonly selectedAgent = signal('code');
  readonly creating = signal(false);

  agentLabel(agent: AgentInfo): string {
    return agent.model ? `${agent.name} · ${agent.model}` : agent.name;
  }

  newSession(): void {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    this.newSessionDialog.openFor(dir, { agent: this.selectedAgent() });
  }

  readonly navItems: { screen: Screen; path: string; labelKey: NavLabelKey; icon: NavIconName }[] =
    [
      { screen: 'explorer', path: '/explorer', labelKey: 'nav.explorer', icon: 'explorer' },
      { screen: 'terminal', path: '/terminal', labelKey: 'nav.terminal', icon: 'terminal' },
      { screen: 'debug', path: '/debug', labelKey: 'nav.debugLog', icon: 'debug' },
      { screen: 'schedules', path: '/schedules', labelKey: 'nav.schedules', icon: 'schedules' },
      { screen: 'settings', path: '/settings', labelKey: 'nav.settings', icon: 'settings' },
    ];

  /** F9-13: Settings badge - tools the safety table does not categorize yet. */
  readonly uncategorizedCount = this.toolSafety.uncategorizedCount;

  readonly statusTone = computed<StatusTone>(() => {
    switch (this.events.state()) {
      case 'live':
        return 'success';
      case 'connecting':
      case 'reconnecting':
        return 'warning';
      case 'error':
      case 'unauthorized':
        return 'danger';
      default:
        return 'idle';
    }
  });

  readonly statusLabel = computed(() => {
    switch (this.events.state()) {
      case 'live':
        return this.t('status.live');
      case 'connecting':
        return this.t('status.connecting');
      case 'reconnecting':
        return this.t('status.reconnecting');
      case 'error':
        return this.t('status.error');
      case 'unauthorized':
        return this.t('status.unauthorized');
      default:
        return this.t('status.idle');
    }
  });

  readonly groups = computed<SessionGroup[]>(() => {
    const query = this.search().trim().toLowerCase();
    const pinnedIds = new Set(this.tabs.sessions().map((s) => s.id));
    const startOfToday = new Date().setHours(0, 0, 0, 0);

    const matches = this.project
      .sessions()
      .filter((session) => {
        if (!query) {
          return true;
        }
        const haystack = `${session.title ?? ''} ${session.alias ?? ''} ${session.agent} ${session.id}`;
        return haystack.toLowerCase().includes(query);
      })
      .slice()
      .sort((a, b) => b.updated_at - a.updated_at);

    const tree = buildSessionTree(matches);
    const pinned = tree.roots.filter((s) => pinnedIds.has(s.id));
    const rest = tree.roots.filter((s) => !pinnedIds.has(s.id));
    const expand = (list: SessionMeta[]): SessionRow[] => list.flatMap((s) => tree.rows(s));

    return [
      { key: 'pinned' as const, labelKey: 'sidebar.pinned' as const, rows: expand(pinned) },
      {
        key: 'today' as const,
        labelKey: 'sidebar.today' as const,
        rows: expand(rest.filter((s) => s.updated_at >= startOfToday)),
      },
      {
        key: 'older' as const,
        labelKey: 'sidebar.older' as const,
        rows: expand(rest.filter((s) => s.updated_at < startOfToday)),
      },
    ].filter((group) => group.rows.length > 0);
  });

  readonly hasSessions = computed(() => this.project.sessions().length > 0);

  sessionTitle(session: SessionMeta): string {
    return (
      session.alias?.trim() ||
      session.title?.trim() ||
      `${session.id.slice(0, 8)} — ${this.t('start.untitled')}`
    );
  }

  rowIndent(row: SessionRow): number {
    return ROW_BASE_PADDING_PX + Math.min(row.depth, MAX_ROW_DEPTH) * ROW_INDENT_PX;
  }

  rowTooltip(row: SessionRow): string {
    if (!row.subAgent) {
      return this.sessionTitle(row.session);
    }
    const parent = row.parent
      ? this.sessionTitle(row.parent)
      : (parentSessionId(row.session)?.slice(0, 8) ?? '');
    return `${this.sessionTitle(row.session)} — ${this.t('sidebar.subAgentOf', { parent })}`;
  }

  sessionMeta(session: SessionMeta): string {
    const tokens = session.usage.input_tokens + session.usage.output_tokens;
    const formatted = tokens >= 1000 ? `${(tokens / 1000).toFixed(1)}k` : String(tokens);
    return `${session.agent} · ${formatted} tok · ${this.sessionTime(session.updated_at)}`;
  }

  worktreeBranch(session: SessionMeta): string | null {
    return session.worktree_branch?.trim() || null;
  }

  sessionTone(session: SessionMeta): StatusTone {
    return this.activity.isRunning(session.id) ? 'success' : 'idle';
  }

  sessionStatusLabel(session: SessionMeta): string {
    return this.activity.isRunning(session.id) ? this.t('nav.working') : this.t('status.idle');
  }

  isCurrentSession(session: SessionMeta): boolean {
    return this.shell.currentSessionId() === session.id;
  }

  sessionMenuData(session: SessionMeta): SidebarSessionPayload {
    return {
      session,
      remoteEngine: isRemoteEngineUrl(this.engine.engineUrlWithToken()),
      actions: {
        copyText: (text: string) => void this.menus.copyText(text),
        openInExplorer: () => {
          const dir = session.directory ?? '';
          if (!dir) {
            return;
          }
          this.explorerSelection.openInExplorer(dir, '');
          void this.router.navigate(['/explorer'], { queryParams: { directory: dir } });
        },
        showInFileManager: () => {
          const dir = session.directory ?? '';
          if (!dir) {
            return;
          }
          void this.engine.fsReveal(dir).catch(() => {});
        },
      },
    };
  }

  openSession(session: SessionMeta): void {
    void this.router.navigate(['/chat', session.id]);
  }

  private sessionTime(ms: number): string {
    const date = new Date(ms);
    if (ms >= new Date().setHours(0, 0, 0, 0)) {
      return date.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
    }
    return date.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  }

  isActive(screen: Screen): boolean {
    return this.activeScreen() === screen;
  }

  go(path: string): void {
    void this.router.navigateByUrl(path);
  }

  switchProject(): void {
    this.shell.openProjectSwitcher();
  }

  setLanguage(lang: Language): void {
    this.i18n.setLanguage(lang);
  }

  async toggleConnection(): Promise<void> {
    if (this.engine.connected() && !this.engine.isDisconnected()) {
      this.engine.disconnect();
      this.events.stop();
    } else {
      this.engine.isDisconnected.set(false);
      this.engine.connection.set(null);
      this.events.restart();
      try {
        await this.engine.connect();
        await this.engine.ping();
      } catch {
      }
    }
  }
}

type NavLabelKey = 'nav.explorer' | 'nav.terminal' | 'nav.debugLog' | 'nav.schedules' | 'nav.settings';

/** One rendered line of the session list (F9-12). */
export interface SessionRow {
  session: SessionMeta;
  depth: number;
  subAgent: boolean;
  parent: SessionMeta | null;
}

interface SessionGroup {
  key: 'pinned' | 'today' | 'older';
  labelKey: 'sidebar.pinned' | 'sidebar.today' | 'sidebar.older';
  rows: SessionRow[];
}

/** F9-12: fold a flat, time-sorted session list into parent -> children. */
export function buildSessionTree(sessions: readonly SessionMeta[]): {
  roots: SessionMeta[];
  rows: (root: SessionMeta) => SessionRow[];
} {
  const byId = new Map(sessions.map((s) => [s.id, s]));
  const children = new Map<string, SessionMeta[]>();
  const roots: SessionMeta[] = [];
  for (const session of sessions) {
    const parentId = parentSessionId(session);
    if (isSubAgentSession(session) && parentId && byId.has(parentId)) {
      const list = children.get(parentId) ?? [];
      list.push(session);
      children.set(parentId, list);
    } else {
      roots.push(session);
    }
  }
  for (const list of children.values()) {
    list.sort((a, b) => a.created_at - b.created_at);
  }
  const rows = (root: SessionMeta): SessionRow[] => {
    const out: SessionRow[] = [];
    const seen = new Set<string>();
    const walk = (session: SessionMeta, depth: number, parent: SessionMeta | null): void => {
      if (seen.has(session.id)) {
        return;
      }
      seen.add(session.id);
      out.push({ session, depth, subAgent: isSubAgentSession(session), parent });
      for (const child of children.get(session.id) ?? []) {
        walk(child, depth + 1, session);
      }
    };
    walk(root, 0, null);
    return out;
  };
  return { roots, rows };
}
