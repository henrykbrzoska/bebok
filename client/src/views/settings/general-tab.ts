
import { Component, OnDestroy, effect, inject, signal, computed } from '@angular/core';
import { Router } from '@angular/router';

import {
  DeclaredPlugin,
  IndexStatusResponse,
  RegistryPlugin,
  ShareGuestPolicyDto,
  ShareProbeResponse,
} from '../../core/engine.dtos';
import { EngineClient } from '../../core/engine-client.service';
import { MessageKey } from '../../i18n';
import { I18nService } from '../../i18n/i18n.service';
import { ProjectsStore } from '../../core/projects.store';
import { ToastStore } from '../../ui/toast/toast.store';
import { SettingsStore } from './settings.store';
import { CodeFeaturesCard } from './code-features-card';
import { LocalModelsCard } from './local-models-card';
import { XdebugCard } from './xdebug-card';
import { ChatSessionStore } from '../chat/chat-session.store';

/** One plugin row: registry catalogue entry + per-project declared state. */
export interface PluginRow {
  name: string;
  repo: string;
  description: string;
  installed: boolean;
  enabled: boolean;
  version: string;
  binary?: 'present' | 'missing';
}

@Component({
  selector: 'app-settings-general',
  imports: [CodeFeaturesCard, LocalModelsCard, XdebugCard],
  templateUrl: './general-tab.html',
  styleUrls: ['./settings-shared.css', './general-tab.css'],
})
export class GeneralTab implements OnDestroy {
  private readonly engine = inject(EngineClient);
  private readonly i18n = inject(I18nService);
  private readonly toasts = inject(ToastStore);
  private readonly router = inject(Router);

  readonly store = inject(SettingsStore);
  readonly projectsStore = inject(ProjectsStore);
  readonly chatStore = inject(ChatSessionStore);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly registryPlugins = signal<RegistryPlugin[]>([]);
  readonly declaredPlugins = signal<DeclaredPlugin[]>([]);
  readonly pluginsLoading = signal(false);
  readonly pluginsError = signal<string | null>(null);
  readonly busyName = signal<string | null>(null);

  readonly indexStatus = signal<IndexStatusResponse | null>(null);
  readonly indexLoading = signal(false);
  readonly indexRebuilding = signal(false);
  readonly indexError = signal<string | null>(null);
  readonly indexLastRebuild = signal<Date | null>(null);
  private indexPoll: ReturnType<typeof setInterval> | null = null;

  private consecutiveFailures = 0;

  readonly shareEnabled = signal(false);
  readonly sharePath = signal('');
  readonly shareCollab = signal(false);
  readonly sharePolicy = signal<ShareGuestPolicyDto>({});
  readonly shareCollabOn = computed(() => this.shareEnabled() && this.shareCollab());
  readonly shareCollabOptions: ReadonlyArray<{ key: string; label: MessageKey }> = [
    { key: 'locks.enabled', label: 'settings.shareCollabLocks' },
    { key: 'locks.guest_can_lock', label: 'settings.shareCollabGuestLock' },
    { key: 'negotiation.enabled', label: 'settings.shareCollabNegotiation' },
    { key: 'chat.enabled', label: 'settings.shareCollabChat' },
    { key: 'chat.to_model_default', label: 'settings.shareCollabToModel' },
    { key: 'expose_changes', label: 'settings.shareCollabChanges' },
    { key: 'expose_files', label: 'settings.shareCollabFiles' },
  ];
  readonly shareSaving = signal(false);
  readonly shareToken = signal('');
  readonly shareTokenSaving = signal(false);
  readonly ngrokTokenUrl = 'https://dashboard.ngrok.com/get-started/your-authtoken';
  readonly shareProbe = signal<ShareProbeResponse | null>(null);
  readonly shareProbing = signal(false);

  readonly rows = computed<PluginRow[]>(() => {
    const declared = this.declaredPlugins();
    return this.registryPlugins().map((reg) => {
      const decl = declared.find((p) => p.name === reg.name) ?? null;
      const version = (decl?.version ?? reg.version ?? '').trim();
      return {
        name: reg.name,
        repo: reg.repo,
        description: reg.description,
        installed: decl?.installed ?? false,
        enabled: decl?.enabled ?? false,
        version,
        ...(decl?.binary ? { binary: decl.binary } : {}),
      };
    });
  });

  readonly copySourcePath = signal('');
  readonly copyConfirmOpen = signal(false);
  readonly copyBusy = signal(false);
  readonly copyError = signal<string | null>(null);

  readonly copySourceProjects = computed(() => {
    const current = (this.store.directory() ?? '').trim().toLowerCase();
    return this.projectsStore
      .projects()
      .filter((p) => p.path.trim().toLowerCase() !== current);
  });

  copySourceLabel(path: string): string {
    const entry = this.copySourceProjects().find((p) => p.path === path);
    if (!entry) {
      return path;
    }
    return entry.name && entry.name !== entry.path
      ? `${entry.name} (${entry.path})`
      : entry.path;
  }

  constructor() {
    effect(
      () => {
        const directory = this.store.directory();
        if (directory) {
          this.indexStatus.set(null);
          this.indexError.set(null);
          this.consecutiveFailures = 0;
          this.copySourcePath.set('');
          this.copyConfirmOpen.set(false);
          this.copyError.set(null);
          void this.refreshPlugins();
          void this.refreshIndexStatus();
          void this.projectsStore.refresh();
        }
      },
      { allowSignalWrites: true },
    );
    effect(() => {
      const share = this.store.config()?.config?.share;
      this.shareEnabled.set(share?.enabled === true);
      this.sharePath.set(share?.path ?? '');
      this.shareCollab.set(share?.guest_policy?.enabled === true);
      this.sharePolicy.set(share?.guest_policy ?? {});
    });
  }

  ngOnInit(): void {
    void this.refreshPlugins();
    void this.refreshIndexStatus();
    void this.probeShare();
    void this.projectsStore.refresh();
    this.indexPoll = setInterval(() => {
      void this.refreshIndexStatus(true);
    }, 5000);
  }

  ngOnDestroy(): void {
    if (this.indexPoll !== null) {
      clearInterval(this.indexPoll);
      this.indexPoll = null;
    }
  }

  async saveShare(): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.shareSaving()) {
      return;
    }
    this.shareSaving.set(true);
    try {
      await this.engine.putConfig(
        dir,
        { share: { enabled: this.shareEnabled() } },
        { scope: 'global' },
      );
      await this.engine.putConfig(dir, {
        share: { path: this.sharePath().trim() },
      });
      this.toasts.show(this.t('settings.shareSaved'), { kind: 'success' });
      await this.store.reload();
      await this.probeShare();
    } catch (err) {
      console.error('share config save failed', err);
      this.toasts.show(this.t('settings.shareError', { msg: describeError(err) }), {
        kind: 'danger',
      });
    } finally {
      this.shareSaving.set(false);
    }
  }

  async saveShareToken(clear = false): Promise<void> {
    const dir = this.store.directory();
    const token = clear ? '' : this.shareToken().trim();
    if (!dir || this.shareTokenSaving() || (!clear && !token)) {
      return;
    }
    this.shareTokenSaving.set(true);
    try {
      await this.engine.putConfig(
        dir,
        { share: { ngrok_authtoken: token } },
        { scope: 'global' },
      );
      this.shareToken.set('');
      this.toasts.show(
        this.t(clear ? 'settings.shareTokenRemoved' : 'settings.shareTokenSaved'),
        { kind: 'success' },
      );
      await this.store.reload();
      await this.probeShare();
    } catch (err) {
      console.error('ngrok token save failed', err);
      this.toasts.show(this.t('settings.shareError', { msg: describeError(err) }), {
        kind: 'danger',
      });
    } finally {
      this.shareTokenSaving.set(false);
    }
  }

  shareTokenStatusText(): string {
    switch (this.shareProbe()?.tokenSource) {
      case 'config':
        return this.t('settings.shareTokenFromConfig');
      case 'env':
        return this.t('settings.shareTokenFromEnv');
      default:
        return this.t('settings.shareTokenMissing');
    }
  }

  async openNgrokDashboard(): Promise<void> {
    try {
      if (this.engine.isTauri()) {
        const { open } = await import('@tauri-apps/plugin-shell');
        await open(this.ngrokTokenUrl);
        return;
      }
    } catch {
    }
    window.open(this.ngrokTokenUrl, '_blank', 'noopener');
  }

  shareCollabOption(key: string): boolean {
    let node: unknown = this.sharePolicy();
    for (const part of key.split('.')) {
      node = node && typeof node === 'object' ? (node as Record<string, unknown>)[part] : undefined;
    }
    return typeof node === 'boolean' ? node : key !== 'chat.to_model_default';
  }

  async toggleShareCollab(enabled: boolean): Promise<void> {
    this.shareCollab.set(enabled);
    await this.saveGuestPolicy({ enabled });
  }

  async setShareCollabOption(key: string, value: boolean): Promise<void> {
    const delta: Record<string, unknown> = {};
    const parts = key.split('.');
    let node = delta;
    parts.slice(0, -1).forEach((p) => {
      node = node[p] = {} as Record<string, unknown>;
    });
    node[parts[parts.length - 1]] = value;
    await this.saveGuestPolicy(delta);
  }

  private async saveGuestPolicy(delta: Record<string, unknown>): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.shareSaving()) {
      return;
    }
    this.shareSaving.set(true);
    try {
      await this.engine.putConfig(dir, { share: { guest_policy: delta } }, { scope: 'global' });
      this.toasts.show(this.t('settings.shareSaved'), { kind: 'success' });
      await this.store.reload();
    } catch (err) {
      console.error('share guest policy save failed', err);
      this.toasts.show(this.t('settings.shareError', { msg: describeError(err) }), {
        kind: 'danger',
      });
    } finally {
      this.shareSaving.set(false);
    }
  }

  async toggleShare(enabled: boolean): Promise<void> {
    this.shareEnabled.set(enabled);
    await this.saveShare();
  }

  async probeShare(): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.shareProbing()) {
      return;
    }
    this.shareProbing.set(true);
    try {
      await this.engine.connect();
      this.shareProbe.set(await this.engine.probeShare(dir));
    } catch (err) {
      console.error('share probe failed', err);
      this.shareProbe.set(null);
    } finally {
      this.shareProbing.set(false);
    }
  }

  shareStatusText(): string {
    const probe = this.shareProbe();
    if (!probe) {
      return this.t('settings.shareStatusUnknown');
    }
    if (!probe.enabled) {
      return this.t('settings.shareStatusDisabled');
    }
    switch (probe.tunnelState) {
      case 'connected':
        return this.t('share.tunnelConnected');
      case 'starting':
        return this.t('share.tunnelStarting');
      case 'error':
        return probe.tunnelMessage ?? this.t('share.tunnelError');
      case 'unavailable':
        return probe.tunnelMessage ?? this.t('share.tunnelUnavailable');
      case 'off':
        return this.t('share.tunnelOff');
      default:
        return this.t('settings.shareStatusUnknown');
    }
  }

  shareStatusTone(): string {
    const probe = this.shareProbe();
    if (!probe || !probe.enabled) {
      return 'idle';
    }
    switch (probe.tunnelState) {
      case 'connected':
        return 'ok';
      case 'starting':
        return 'warn';
      case 'error':
        return 'err';
      default:
        return 'idle';
    }
  }

  navigateStats(): void {
    void this.router.navigate(['/stats']);
  }

  openCopyConfirm(): void {
    if (this.copyBusy() || !this.copySourcePath()) {
      return;
    }
    this.copyError.set(null);
    this.copyConfirmOpen.set(true);
  }

  cancelCopy(): void {
    if (this.copyBusy()) {
      return;
    }
    this.copyConfirmOpen.set(false);
  }

  async confirmCopy(): Promise<void> {
    const dir = this.store.directory();
    const source = this.copySourcePath();
    if (!dir || !source || this.copyBusy()) {
      return;
    }
    this.copyBusy.set(true);
    this.copyError.set(null);
    try {
      await this.engine.connect();
      await this.engine.copyConfig(dir, source);
      this.copyConfirmOpen.set(false);
      this.toasts.show(this.t('settings.copyConfigDone'), { kind: 'success' });
      await this.store.reload();
    } catch (err) {
      const msg = describeError(err);
      this.copyError.set(msg);
      this.toasts.show(this.t('settings.copyConfigError', { msg }), { kind: 'danger' });
    } finally {
      this.copyBusy.set(false);
    }
  }

  async refreshPlugins(): Promise<void> {
    this.pluginsLoading.set(true);
    this.pluginsError.set(null);
    try {
      await this.engine.connect();
      const res = await this.engine.pluginRegistry();
      this.registryPlugins.set(normalizeRegistryPlugins(res));
    } catch (err) {
      this.pluginsError.set(describeError(err));
      console.error('plugin registry fetch failed', err);
      this.registryPlugins.set([]);
    }
    const dir = this.store.directory();
    if (!dir) {
      this.declaredPlugins.set([]);
      this.pluginsLoading.set(false);
      return;
    }
    try {
      const res = await this.engine.listPlugins(dir);
      this.declaredPlugins.set(normalizeDeclaredPlugins(res));
    } catch (err) {
      console.error('plugin list fetch failed', err);
      this.declaredPlugins.set([]);
    } finally {
      this.pluginsLoading.set(false);
    }
  }

  indexStatusText(): string {
    const status = this.indexStatus()?.status;
    switch (status) {
      case 'ready':
        return this.t('settings.indexReady');
      case 'indexing':
        return this.t('settings.indexIndexing');
      case 'disabled':
        return this.t('settings.indexDisabled');
      case 'error':
        return this.t('settings.indexErrorState');
      case 'unknown':
        return this.t('settings.indexUnknown');
      case undefined:
        return this.t('settings.indexUnknown');
      default:
        return status;
    }
  }

  indexStatusTone(): string {
    switch (this.indexStatus()?.status) {
      case 'ready':
        return 'ok';
      case 'indexing':
        return 'warn';
      case 'error':
        return 'err';
      default:
        return 'idle';
    }
  }

  indexLastRebuildText(): string {
    const when = this.indexLastRebuild();
    if (!when) {
      return this.t('settings.indexNeverRebuilt');
    }
    return this.t('settings.indexLastRebuild', { when: when.toLocaleString() });
  }

  async refreshIndexStatus(quiet = false): Promise<void> {
    const dir = this.store.directory();
    if (!dir) {
      if (!quiet) {
        this.indexStatus.set(null);
      }
      return;
    }
    if (!quiet) {
      this.indexLoading.set(true);
      this.indexError.set(null);
    }
    try {
      await this.engine.connect();
      const res = await this.engine.getIndexStatus(dir);
      this.indexStatus.set(normalizeIndexStatus(res));
      this.indexError.set(null);
      this.consecutiveFailures = 0;
    } catch (err) {
      if (quiet) {
        this.consecutiveFailures += 1;
        if (this.consecutiveFailures >= 3) {
          this.indexStatus.set({ status: 'unknown', files: 0, symbols: 0 });
        }
      } else {
        this.consecutiveFailures = 0;
        this.indexError.set(describeError(err));
        console.error('code index status fetch failed', err);
      }
    } finally {
      if (!quiet) {
        this.indexLoading.set(false);
      }
    }
  }

  async rebuildIndex(): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.indexRebuilding()) {
      return;
    }
    this.indexRebuilding.set(true);
    try {
      await this.engine.connect();
      const res = await this.engine.rebuildIndex(dir);
      this.indexStatus.set(normalizeIndexStatus(res));
      if (res.ok === false) {
        const msg = `rebuild rejected: ${JSON.stringify(res)}`;
        this.indexError.set(msg);
        this.toasts.show(this.t('settings.indexError', { msg }), { kind: 'danger' });
        return;
      }
      this.indexLastRebuild.set(new Date());
      this.indexError.set(null);
      this.toasts.show(this.t('settings.indexRebuilt'), { kind: 'success' });
    } catch (err) {
      this.indexError.set(describeError(err));
      this.toasts.show(this.t('settings.indexError', { msg: describeError(err) }), {
        kind: 'danger',
      });
    } finally {
      this.indexRebuilding.set(false);
    }
  }

  async install(name: string): Promise<void> {
    if (this.busyName()) {
      return;
    }
    const dir = this.store.directory();
    if (!dir) {
      return;
    }
    this.busyName.set(name);
    try {
      await this.engine.installPlugin(dir, name);
      this.toasts.show(this.t('settings.pluginSaved', { name }), {
        kind: 'success',
      });
      await this.refreshPlugins();
    } catch (err) {
      console.error('plugin install failed', err);
      this.toasts.show(this.t('settings.pluginError', { msg: describeError(err) }), {
        kind: 'danger',
      });
    } finally {
      this.busyName.set(null);
    }
  }

  updateLabel(row: PluginRow): string {
    const key: MessageKey =
      this.busyName() === row.name ? 'settings.pluginUpdating' : 'settings.pluginUpdate';
    const base = this.t(key);
    const target = (this.registryPlugins().find((p) => p.name === row.name)?.version ?? '').trim();
    const installed = (this.declaredPlugins().find((p) => p.name === row.name)?.version ?? '').trim();
    if (target) {
      return target !== installed ? `${base} v${target}` : base;
    }
    return row.version ? `${base} v${row.version}` : base;
  }

  isBinaryMissing(row: PluginRow): boolean {
    return row.binary === 'missing';
  }

  async update(row: PluginRow): Promise<void> {
    if (this.busyName()) {
      return;
    }
    const dir = this.store.directory();
    if (!dir) {
      return;
    }
    this.busyName.set(row.name);
    try {
      await this.engine.updatePlugin(dir, row.name);
      this.toasts.show(this.t('settings.pluginUpdated', { name: row.name }), {
        kind: 'success',
      });
      await this.refreshPlugins();
    } catch (err) {
      const raw = describeError(err);
      console.error('plugin update failed', err);
      const known = pluginUpdateErrorKey(raw);
      if (known) {
        this.toasts.show(this.t(known), {
          kind: known === 'settings.pluginOfflineFallback' ? 'warning' : 'danger',
        });
      } else {
        this.toasts.show(this.t('settings.pluginError', { msg: raw }), { kind: 'danger' });
      }
    } finally {
      this.busyName.set(null);
    }
  }

  async toggle(row: PluginRow): Promise<void> {
    if (this.busyName()) {
      return;
    }
    const dir = this.store.directory();
    if (!dir) {
      return;
    }
    this.busyName.set(row.name);
    try {
      await this.engine.togglePlugin(dir, row.name, !row.enabled);
      this.toasts.show(this.t('settings.pluginSaved', { name: row.name }), {
        kind: 'success',
      });
      await this.refreshPlugins();
    } catch (err) {
      console.error('plugin toggle failed', err);
      this.toasts.show(this.t('settings.pluginError', { msg: describeError(err) }), {
        kind: 'danger',
      });
    } finally {
      this.busyName.set(null);
    }
  }
}

/** Accept the `{plugins: [...]}` registry shape; defensively tolerate a */
export function normalizeRegistryPlugins(raw: unknown): RegistryPlugin[] {
  const list = (raw && typeof raw === 'object' && Array.isArray((raw as Record<string, unknown>)['plugins'])
    ? (raw as Record<string, unknown[]>)['plugins']
    : Array.isArray(raw)
      ? raw
      : []) as unknown[];
  return list
    .filter((p): p is Record<string, unknown> =>
      !!p && typeof p === 'object' && typeof (p as { name?: unknown }).name === 'string',
    )
    .map((p) => ({
      name: p['name'] as string,
      repo: typeof p['repo'] === 'string' ? (p['repo'] as string) : '',
      url: typeof p['url'] === 'string' ? (p['url'] as string) : '',
      description: typeof p['description'] === 'string' ? (p['description'] as string) : '',
      version: typeof p['version'] === 'string' ? (p['version'] as string) : undefined,
    }));
}

/** Accept the `{declared: [...]}` shape; defensively tolerate the */
export function normalizeDeclaredPlugins(raw: unknown): DeclaredPlugin[] {
  if (raw && typeof raw === 'object') {
    const declared = (raw as Record<string, unknown>)['declared'];
    if (Array.isArray(declared)) {
      return declared
        .filter((p): p is Record<string, unknown> =>
          !!p && typeof p === 'object' && typeof (p as DeclaredPlugin).name === 'string',
        )
        .map((p) => ({
          name: p['name'] as string,
          repo: typeof p['repo'] === 'string' ? (p['repo'] as string) : '',
          url: typeof p['url'] === 'string' ? (p['url'] as string) : '',
          enabled: !!p['enabled'],
          installed: !!p['installed'],
          version: typeof p['version'] === 'string' ? (p['version'] as string) : undefined,
          binary: p['binary'] === 'missing' || p['binary'] === 'present' ? p['binary'] : undefined,
        }));
    }
  }
  return normalizePluginNames(raw).map((name) => ({
    name,
    repo: '',
    url: '',
    enabled: false,
    installed: true,
  }));
}

/** Accept both `string[]` and `{plugins: string[]}` shapes (legacy host names). */
export function normalizePluginNames(raw: unknown): string[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === 'object' && Array.isArray((raw as Record<string, unknown>)['plugins'])
      ? (raw as Record<string, unknown[]>)['plugins']
      : [];
  return list.filter((p): p is string => typeof p === 'string');
}

/** Accept the `{status, files, symbols}` index-status shape; defensively */
export function normalizeIndexStatus(raw: unknown): IndexStatusResponse {
  const obj = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  return {
    status: typeof obj['status'] === 'string' ? (obj['status'] as string) : 'unknown',
    files: typeof obj['files'] === 'number' ? (obj['files'] as number) : 0,
    symbols: typeof obj['symbols'] === 'number' ? (obj['symbols'] as number) : 0,
    ...(typeof obj['rebuild'] === 'boolean' ? { rebuild: obj['rebuild'] as boolean } : {}),
  };
}

function describeError(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

const UPDATE_ERROR_PATTERNS: readonly (readonly [string, MessageKey])[] = [
  ['is running', 'settings.pluginRunningStopFirst'],
  ['stop it before updating', 'settings.pluginRunningStopFirst'],
  ['binary_missing', 'settings.pluginBinaryMissing'],
  ['binary is missing', 'settings.pluginBinaryMissing'],
  // TODO: the engine never sends these machine codes (only `binary_missing`
  ['no_asset_for_platform', 'settings.pluginNoAssetForPlatform'],
  ['no asset for', 'settings.pluginNoAssetForPlatform'],
  ['unsupported archive', 'settings.pluginNoAssetForPlatform'],
  // TODO: same as above — no `offline_fallback` code from the engine.
  ['offline_fallback', 'settings.pluginOfflineFallback'],
  ['offline fallback', 'settings.pluginOfflineFallback'],
  ['clone failed', 'settings.pluginOfflineFallback'],
  // TODO: same as above — no `checksum_mismatch` code from the engine.
  ['checksum_mismatch', 'settings.pluginChecksumMismatch'],
  ['checksum', 'settings.pluginChecksumMismatch'],
  ['sha256', 'settings.pluginChecksumMismatch'],
];

/** Map an update failure message onto a localised message key. The engine */
export function pluginUpdateErrorKey(message: string): MessageKey | null {
  const lower = message.toLowerCase();
  for (const [pattern, key] of UPDATE_ERROR_PATTERNS) {
    if (lower.includes(pattern)) {
      return key;
    }
  }
  return null;
}
