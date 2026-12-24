
import { Component, OnDestroy, OnInit, computed, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Router, RouterLink } from '@angular/router';

import { DirectoryPicker } from '../../core/directory-picker.service';
import { EngineClient } from '../../core/engine-client.service';
import { OpenSessionsStore } from '../../core/open-sessions.store';
import { ProjectsStore } from '../../core/projects.store';
import { EventsStore } from '../../core/events.store';
import { AgentInfo, ProjectEntry, SessionMeta } from '../../core/engine.dtos';
import { I18nService } from '../../i18n/i18n.service';
import { BranchBadge } from '../../ui/new-session-dialog/branch-badge';
import { NewSessionDialogStore } from '../../ui/new-session-dialog/new-session-dialog.store';
import { ProjectSessionsStore } from '../../ui/shell/project-sessions.store';
import { StatusDot, type StatusTone } from '../../ui/status-dot/status-dot';
import { QrScanner } from '../../ui/qr-scanner/qr-scanner';
import { toDataURL } from 'qrcode';

export type ConnectionPhase = 'connecting' | 'live' | 'error';

@Component({
  selector: 'app-start',
  imports: [FormsModule, RouterLink, StatusDot, BranchBadge, QrScanner],
  templateUrl: './start.html',
  styleUrl: './start.css',
})
export class StartView implements OnInit, OnDestroy {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);
  private readonly router = inject(Router);
  private readonly i18n = inject(I18nService);
  private readonly openSessions = inject(OpenSessionsStore);
  private readonly project = inject(ProjectSessionsStore);
  private readonly projects = inject(ProjectsStore);
  private readonly picker = inject(DirectoryPicker);
  private readonly newSessionDialog = inject(NewSessionDialogStore);

  readonly t = this.i18n.t.bind(this.i18n);

  readonly isTauri = this.engine.isTauri;

  readonly recentProjects = this.projects.recent;

  readonly connecting = signal(true);
  readonly connected = signal(false);
  readonly error = signal<string | null>(null);

  readonly remoteBaseUrl = signal('');
  readonly showAddressForm = signal(false);

  readonly fixedProfile = signal(false);

  readonly directory = signal<string | null>(null);
  readonly projectSelected = computed(() => this.project.directory() !== null);
  readonly sessions = this.project.sessions;
  readonly agents = this.project.agents;
  readonly loadingSessions = this.project.loading;
  readonly selectedAgent = signal('code');
  readonly creating = signal(false);
  readonly confirmDeleteId = signal<string | null>(null);
  readonly deletingId = signal<string | null>(null);
  readonly removeWorktreeToo = signal(false);
  readonly notice = signal<string | null>(null);

  readonly showEngineUrl = signal(false);
  toggleEngineUrl(): void {
    this.showEngineUrl.update((v) => !v);
  }
  readonly engineUrl = computed(() => this.engine.engineUrlWithToken());

  /** "Show QR to pair a phone": the QR is rendered on demand, never persisted. */
  readonly qrOpen = signal(false);
  readonly qrDataUrl = signal<string | null>(null);

  /**
   * Toggle the pairing QR. Payload is the client link `…/?engine=<url-encoded
   * engine URL with its token>`; the scanner (and `?engine=` bootstrap) unwraps it.
   */
  async toggleQr(): Promise<void> {
    if (this.qrOpen()) {
      this.qrOpen.set(false);
      return;
    }
    const engineUrl = this.engine.engineUrlWithToken();
    if (!engineUrl) {
      this.error.set(this.t('start.qrUnavailable'));
      return;
    }
    const payload = `${window.location.origin}/?engine=${encodeURIComponent(engineUrl)}`;
    try {
      this.qrDataUrl.set(await toDataURL(payload, { margin: 1, width: 240 }));
      this.qrOpen.set(true);
    } catch (err) {
      this.error.set(this.describe(err));
    }
  }
  private deleteTimer: ReturnType<typeof setTimeout> | null = null;

  readonly phase = computed<ConnectionPhase>(() => {
    if (this.error()) {
      return 'error';
    }
    if (this.connecting() || !this.connected()) {
      return 'connecting';
    }
    return 'live';
  });

  readonly statusTone = computed<StatusTone>(() => {
    switch (this.phase()) {
      case 'live':
        return 'success';
      case 'error':
        return 'danger';
      default:
        return 'warning';
    }
  });

  readonly statusLabel = computed(() => {
    switch (this.phase()) {
      case 'live':
        return this.t('status.live');
      case 'error':
        return this.t('start.connectError', { url: this.attemptedUrl() });
      default:
        return this.t('start.connectingTo', { url: this.attemptedUrl() });
    }
  });

  readonly attemptedUrl = signal('');

  async ngOnInit(): Promise<void> {
    const defaults = this.engine.remoteDefaults();
    this.remoteBaseUrl.set(defaults.baseUrl);
    this.attemptedUrl.set(defaults.baseUrl);

    const last = this.engine.readLastDirectory();
    if (last) {
      this.directory.set(last);
    }

    this.fixedProfile.set(this.engine.isFixedProfile());

    await this.connect();
  }

  async connect(): Promise<void> {
    this.connecting.set(true);
    this.error.set(null);
    try {
      const connection = await this.engine.connect();
      this.attemptedUrl.set(connection.baseUrl);
      this.events.start();
      await this.engine.ping();
      this.connected.set(true);
      this.showAddressForm.set(false);
      await this.projects.refresh();
      // No-op until the user picks a project; the remembered directory only
      // prefills the input.
      await this.project.refresh();
    } catch (err) {
      this.connected.set(false);
      this.showAddressForm.set(true);
      this.error.set(this.describe(err));
    } finally {
      this.connecting.set(false);
    }
  }

  async retry(): Promise<void> {
    if (!this.isTauri()) {
      const baseUrl = this.remoteBaseUrl().trim() || 'http://127.0.0.1:8787';
      const normalized = baseUrl.replace(/\/+$/, '');
      this.engine.reconfigure({ kind: 'http', baseUrl: normalized });
      this.attemptedUrl.set(normalized);
      this.events.restart();
    }
    await this.connect();
  }

  toggleAddressForm(): void {
    this.showAddressForm.update((shown) => !shown);
  }

  saveAsFixed(): void {
    const conn = this.engine.connection();
    if (!conn) {
      return;
    }
    const profile = this.engine.getProfile();
    this.engine.saveFixedProfile(conn.baseUrl, profile.token);
    this.fixedProfile.set(true);
  }

  clearProfile(): void {
    this.engine.clearProfile();
    this.fixedProfile.set(false);
    this.showAddressForm.set(true);
    this.remoteBaseUrl.set('http://127.0.0.1:8787');
  }

  async browse(): Promise<void> {
    this.error.set(null);
    const picked = await this.picker.pick(this.i18n.t('dialog.pickDirectory'));
    if (!picked) {
      return;
    }
    const added = await this.projects.add(picked);
    if (!added) {
      this.error.set(this.projects.error() ?? this.t('browser.invalidPath'));
      return;
    }
    const path = (await this.projects.open(added.id)) ?? added.path;
    this.directory.set(path);
    await this.project.select(path, true);
  }

  async openRecent(entry: ProjectEntry): Promise<void> {
    this.error.set(null);
    this.directory.set(entry.path);
    await this.project.select(entry.path, true);
    void this.projects.open(entry.id);
  }

  chipLabel(entry: ProjectEntry): string {
    return entry.name;
  }

  applyDirectory(): void {
    const value = this.directory()?.trim();
    if (!value) {
      return;
    }
    void this.project.select(value, true);
  }

  async refreshSessions(): Promise<void> {
    await this.project.refresh();
  }

  async openGlobalMode(): Promise<void> {
    this.error.set(null);
    this.directory.set(null);
    this.newSessionDialog.openFor('', { agent: 'hub' });
  }

  startSession(): void {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    this.error.set(null);
    this.newSessionDialog.openFor(dir, { agent: this.selectedAgent() });
  }

  async openSession(session: SessionMeta): Promise<void> {
    await this.router.navigate(['/chat', session.id]);
  }

  agentLabel(agent: AgentInfo): string {
    return agent.model ? `${agent.name} · ${agent.model}` : agent.name;
  }

  worktreeBranch(session: SessionMeta): string | null {
    return session.worktree_branch?.trim() || null;
  }

  requestDeleteSession(session: SessionMeta, event: Event): void {
    event.stopPropagation();
    if (this.confirmDeleteId() === session.id) {
      return;
    }
    this.confirmDeleteId.set(session.id);
    this.removeWorktreeToo.set(false);
    this.error.set(null);
    this.notice.set(null);
    if (this.deleteTimer) {
      clearTimeout(this.deleteTimer);
    }
    this.deleteTimer = setTimeout(() => this.confirmDeleteId.set(null), 6000);
  }

  async confirmDeleteSession(session: SessionMeta, event: Event): Promise<void> {
    event.stopPropagation();
    if (this.deletingId() !== null) {
      return;
    }
    const removeWorktree = this.removeWorktreeToo();
    this.cancelDelete();
    this.deletingId.set(session.id);
    this.error.set(null);
    this.notice.set(null);
    try {
      const deleted = await this.engine.deleteSession(session.id);
      this.project.forget(session.id);
      this.openSessions.close(session.id);
      if (removeWorktree && deleted.is_worktree && deleted.worktree_path) {
        await this.removeWorktree(deleted.project_root ?? this.directory(), deleted.worktree_path);
      }
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.deletingId.set(null);
    }
  }

  private async removeWorktree(root: string | null, path: string): Promise<void> {
    const entry = this.projects.findByPath(root) ?? this.projects.findByPath(this.directory());
    if (!entry) {
      this.error.set(this.t('start.worktreeRemoveFailed', { error: this.t('newSession.worktreeNoProject') }));
      return;
    }
    try {
      await this.engine.removeWorktree(entry.id, path);
      this.notice.set(this.t('start.worktreeRemoved'));
    } catch (err) {
      this.error.set(this.t('start.worktreeRemoveFailed', { error: this.describe(err) }));
    }
  }

  cancelDelete(): void {
    if (this.deleteTimer) {
      clearTimeout(this.deleteTimer);
      this.deleteTimer = null;
    }
    this.confirmDeleteId.set(null);
    this.removeWorktreeToo.set(false);
  }

  ngOnDestroy(): void {
    if (this.deleteTimer) {
      clearTimeout(this.deleteTimer);
    }
  }

  describe(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  sessionMeta(session: SessionMeta): string {
    const tokens = session.usage.input_tokens + session.usage.output_tokens;
    return `${session.agent} · ${tokens} tok · ${this.formatDate(session.created_at)}`;
  }

  formatDate(ms: number): string {
    return new Date(ms).toLocaleString();
  }
}
