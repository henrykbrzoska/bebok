
import { Component, computed, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';

import { I18nService } from '../../i18n/i18n.service';
import { EngineClient } from '../../core/engine-client.service';
import {
  CliBackend,
  CliDeployResult,
  CliProbeResult,
  CliProfilePreview,
  CopilotAuthorizeStart,
  CopilotDeviceStart,
  CopilotStatus,
  ProviderKind,
} from '../../core/engine.dtos';
import { ProviderCatalog, ProviderDraft, ProviderExtraField, ProviderUiSpec } from './provider-catalog';
import { SettingsStore } from './settings.store';

@Component({
  selector: 'app-settings-providers',
  imports: [FormsModule],
  templateUrl: './providers-tab.html',
  styleUrls: ['./settings-shared.css', './providers-tab.css'],
})
export class ProvidersTab {
  private readonly i18n = inject(I18nService);
  private readonly engine = inject(EngineClient);

  readonly store = inject(SettingsStore);
  readonly catalog = inject(ProviderCatalog);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly adding = signal(false);
  readonly draftName = signal('');
  readonly draftKind = signal<ProviderKind>('openai');

  readonly assignType = signal('code');
  readonly assignModel = signal('');
  readonly modelSearch = signal('');

  readonly backends = signal<CliBackend[]>([]);
  readonly loadingBackends = signal(false);
  readonly cliError = signal<string | null>(null);
  readonly probing = signal<string | null>(null);
  readonly probeResults = signal<Record<string, CliProbeResult>>({});
  readonly deploying = signal<string | null>(null);
  readonly deployResults = signal<Record<string, CliDeployResult>>({});

  readonly copilotStatus = signal<CopilotStatus | null>(null);
  readonly copilotAuth = signal<CopilotAuthorizeStart | null>(null);
  readonly copilotStarting = signal(false);
  readonly copilotPolling = signal(false);
  readonly pastedCode = signal('');
  readonly exchanging = signal(false);
  readonly copilotError = signal<string | null>(null);
  readonly copilotDevice = signal<CopilotDeviceStart | null>(null);
  readonly copilotCodeCopied = signal(false);
  readonly copilotNow = signal(Date.now());
  private copilotTimer: ReturnType<typeof setInterval> | null = null;
  private copilotTicker: ReturnType<typeof setInterval> | null = null;
  private copilotDeadline = 0;

  constructor() {
    void this.loadCliBackends();
  }

  readonly selected = computed<ProviderDraft | null>(
    () => this.store.providers().find((p) => p.name === this.store.selectedProvider()) ?? null,
  );

  readonly extraFields = computed<ProviderExtraField[]>(() => {
    const provider = this.selected();
    return provider ? this.catalog.extraFields(provider.name) : [];
  });

  readonly dirty = computed(() => {
    const provider = this.selected();
    if (!provider) {
      return false;
    }
    if ((this.store.keyDrafts()[provider.name] ?? '').trim().length > 0) {
      return true;
    }
    const saved = this.store.config()?.providers?.find((p) => p.name === provider.name);
    if (!saved) {
      return true;
    }
    // `models` is filled by "Test connection" itself, so it must not flag the
    // connection settings as unsaved.
    const comparable = (p: ProviderDraft) =>
      JSON.stringify({ ...p, api_key: null, has_key: null, models: null });
    return comparable(saved) !== comparable(provider);
  });

  readonly discovered = computed<string[]>(() => {
    const provider = this.selected();
    if (!provider) {
      return [];
    }
    return (this.store.checkedModels()[provider.name] ?? []).filter(
      (model) => model.trim() !== '',
    );
  });

  readonly filteredModels = computed<string[]>(() => {
    const q = this.modelSearch().trim().toLowerCase();
    if (!q) {
      return this.discovered();
    }
    return this.discovered().filter((m) => m.toLowerCase().includes(q));
  });

  select(name: string): void {
    this.store.selectedProvider.set(name);
    this.store.providerModelsError.set(null);
    this.stopCopilotPolling();
    this.copilotAuth.set(null);
    this.copilotDevice.set(null);
    this.copilotCodeCopied.set(false);
    this.copilotError.set(null);
    this.pastedCode.set('');
    if (this.catalog.needsOAuthLogin(name)) {
      void this.refreshCopilotStatus();
    } else {
      this.copilotStatus.set(null);
    }
  }

  isCli(provider: ProviderDraft): boolean {
    return provider.kind === 'cli';
  }

  isOAuthLogin(provider: ProviderDraft): boolean {
    return this.catalog.needsOAuthLogin(provider.name);
  }

  isConfigured(provider: ProviderDraft): boolean {
    if (this.isCli(provider) || !this.catalog.needsApiKey(provider.name)) {
      return true;
    }
    return !!provider.has_key || (this.store.keyDrafts()[provider.name] ?? '').trim().length > 0;
  }

  statusLabel(provider: ProviderDraft): string {
    if (this.isCli(provider)) {
      return this.t('settings.providerCli');
    }
    if (this.isOAuthLogin(provider)) {
      const login = this.copilotStatus()?.login;
      return login
        ? this.t('settings.copilotLoggedInAs', { login })
        : this.t('settings.providerNoKey');
    }
    if (!this.catalog.needsApiKey(provider.name)) {
      return this.t('settings.providerKeyless');
    }
    return this.isConfigured(provider)
      ? this.t('settings.providerConfigured')
      : this.t('settings.providerNoKey');
  }

  async refreshCopilotStatus(): Promise<void> {
    try {
      this.copilotStatus.set(await this.engine.copilotStatus());
    } catch (err) {
      this.copilotStatus.set(null);
    }
  }

  loginMode(): 'loopback' | 'paste' | null {
    return this.copilotAuth()?.mode ?? null;
  }

  readonly copilotRedirectCopied = signal(false);

  copilotRedirectUri(provider: ProviderDraft): string {
    const fromEngine = this.copilotStatus()?.redirectUri?.trim();
    if (fromEngine) {
      return fromEngine;
    }
    const configured = this.extraValue(provider, 'oauth_redirect_uri').trim();
    if (configured) {
      return configured;
    }
    const field = this.catalog
      .extraFields(provider.name)
      .find((f) => f.key === 'oauth_redirect_uri');
    return field?.placeholder ?? '';
  }

  async copyCopilotRedirect(uri: string): Promise<void> {
    try {
      await navigator.clipboard?.writeText(uri);
      this.copilotRedirectCopied.set(true);
    } catch {
      this.copilotError.set(this.t('settings.copilotCopyFailed'));
    }
  }

  async startCopilotOAuth(): Promise<void> {
    if (this.copilotStarting() || this.copilotPolling() || this.exchanging()) {
      return;
    }
    const provider = this.selected();
    if (provider && this.useDeviceFlow(provider)) {
      return this.startCopilotDevice();
    }
    this.copilotStarting.set(true);
    this.copilotError.set(null);
    this.pastedCode.set('');
    try {
      const started = await this.engine.authorizeCopilot();
      this.copilotAuth.set(started);
      await this.openUrl(started.authorizeUrl);
      if (started.mode === 'loopback') {
        this.copilotPolling.set(true);
        this.copilotDeadline = Date.now() + started.expiresIn * 1000;
        this.stopCopilotPolling();
        this.copilotTimer = setInterval(() => void this.pollCopilotOnce(started.loginId), 2000);
      }
    } catch (err) {
      this.copilotError.set(this.store.describe(err));
      this.copilotPolling.set(false);
    } finally {
      this.copilotStarting.set(false);
    }
  }

  useDeviceFlow(provider: ProviderDraft): boolean {
    return this.extraValue(provider, 'oauth_client_secret').trim() === '';
  }

  async startCopilotDevice(): Promise<void> {
    if (this.copilotStarting() || this.copilotPolling() || this.exchanging()) {
      return;
    }
    this.copilotStarting.set(true);
    this.copilotError.set(null);
    this.copilotCodeCopied.set(false);
    this.pastedCode.set('');
    try {
      const started = await this.engine.authorizeCopilotDevice();
      this.copilotDevice.set(started);
      this.copilotPolling.set(true);
      this.copilotDeadline = Date.now() + started.expiresIn * 1000;
      this.stopCopilotPolling();
      this.copilotNow.set(Date.now());
      this.copilotTimer = setInterval(() => void this.pollCopilotOnce(started.loginId), 2000);
      this.copilotTicker = setInterval(() => this.copilotNow.set(Date.now()), 1000);
    } catch (err) {
      this.copilotError.set(this.store.describe(err));
      this.copilotPolling.set(false);
    } finally {
      this.copilotStarting.set(false);
    }
  }

  copilotRemaining(): string {
    const secs = Math.max(0, Math.ceil((this.copilotDeadline - this.copilotNow()) / 1000));
    const m = Math.floor(secs / 60);
    const s = String(secs % 60).padStart(2, '0');
    return `${m}:${s}`;
  }

  async copyCopilotUserCode(code: string): Promise<void> {
    try {
      await navigator.clipboard?.writeText(code);
      this.copilotCodeCopied.set(true);
    } catch {
      this.copilotError.set(this.t('settings.copilotCopyFailed'));
    }
  }

  async cancelCopilotDevice(): Promise<void> {
    const device = this.copilotDevice();
    this.stopCopilotPolling();
    this.copilotPolling.set(false);
    this.copilotDevice.set(null);
    this.copilotCodeCopied.set(false);
    this.copilotError.set(null);
    if (!device) {
      return;
    }
    try {
      await this.engine.cancelCopilotDevice(device.loginId);
    } catch (err) {
      this.copilotError.set(this.store.describe(err));
    }
  }

  private async pollCopilotOnce(loginId: string): Promise<void> {
    if (Date.now() >= this.copilotDeadline) {
      this.stopCopilotPolling();
      this.copilotPolling.set(false);
      this.copilotDevice.set(null);
      this.copilotError.set(this.t('settings.copilotStateExpired'));
      return;
    }
    try {
      const poll = await this.engine.pollCopilotLogin(loginId);
      if (poll.status === 'done') {
        this.stopCopilotPolling();
        this.copilotPolling.set(false);
        this.copilotAuth.set(null);
        this.copilotDevice.set(null);
        await this.refreshCopilotStatus();
      } else if (poll.status === 'failed') {
        this.stopCopilotPolling();
        this.copilotPolling.set(false);
        this.copilotDevice.set(null);
        this.copilotError.set(poll.error ?? this.t('settings.copilotFailed'));
      }
    } catch (err) {
      this.stopCopilotPolling();
      this.copilotPolling.set(false);
      this.copilotError.set(this.store.describe(err));
    }
  }

  private stopCopilotPolling(): void {
    if (this.copilotTimer !== null) {
      clearInterval(this.copilotTimer);
      this.copilotTimer = null;
    }
    if (this.copilotTicker !== null) {
      clearInterval(this.copilotTicker);
      this.copilotTicker = null;
    }
  }

  async submitCopilotCode(): Promise<void> {
    const auth = this.copilotAuth();
    const code = this.pastedCode().trim();
    if (!auth || !code || this.exchanging()) {
      if (!code) {
        this.copilotError.set(this.t('settings.copilotBadCode'));
      }
      return;
    }
    this.exchanging.set(true);
    this.copilotError.set(null);
    try {
      const result = await this.engine.exchangeCopilot(auth.loginId, code);
      if (result.ok) {
        this.stopCopilotPolling();
        this.copilotPolling.set(false);
        this.copilotAuth.set(null);
        this.pastedCode.set('');
        await this.refreshCopilotStatus();
      }
    } catch (err) {
      this.copilotError.set(this.store.describe(err));
    } finally {
      this.exchanging.set(false);
    }
  }

  private async openUrl(url: string): Promise<void> {
    try {
      if (this.engine.isTauri()) {
        const { open } = await import('@tauri-apps/plugin-shell');
        await open(url);
        return;
      }
    } catch {
    }
    window.open(url, '_blank', 'noopener');
  }

  async logoutCopilot(): Promise<void> {
    this.copilotError.set(null);
    try {
      await this.engine.logoutCopilot();
      this.copilotStatus.set(null);
      this.copilotAuth.set(null);
      this.pastedCode.set('');
    } catch (err) {
      this.copilotError.set(this.store.describe(err));
    }
  }

  endpointPlaceholder(provider: ProviderDraft): string {
    return this.catalog.find(provider.name)?.baseUrlDefault ?? '';
  }

  envVar(provider: ProviderDraft): string {
    return (
      this.catalog.find(provider.name)?.envVar ??
      `${provider.name.toUpperCase().replace(/-/g, '_')}_API_KEY`
    );
  }

  isBuiltin(provider: ProviderDraft): boolean {
    return this.catalog.isBuiltin(provider.name);
  }

  isDefault(provider: ProviderDraft): boolean {
    return this.catalog.isDefault(provider.name);
  }

  readonly templates = computed(() =>
    this.catalog.templatesExcept(this.store.providers().map((p) => p.name)),
  );

  addTemplate(entry: ProviderUiSpec): void {
    this.store.addProvider({
      name: entry.id,
      kind: entry.kind,
      endpoint: null,
      api_key: null,
      models: [],
    });
    this.adding.set(false);
  }

  allowedKinds(provider: ProviderDraft): ProviderKind[] {
    const kinds = this.catalog.allowedKinds(provider.name);
    return kinds.includes(provider.kind) ? kinds : [...kinds, provider.kind];
  }

  keyDraft(name: string): string {
    return this.store.keyDrafts()[name] ?? '';
  }

  extraValue(provider: ProviderDraft, key: string): string {
    const value = provider.extra?.[key];
    return value === undefined || value === null ? '' : String(value);
  }

  inputType(field: ProviderExtraField): string {
    switch (field.type) {
      case 'password':
        return 'password';
      case 'number':
        return 'number';
      case 'url':
        return 'url';
      default:
        return 'text';
    }
  }

  showAdd(): void {
    this.adding.set(true);
    this.draftName.set('');
    this.draftKind.set('openai');
  }

  addProvider(): void {
    const name = this.draftName().trim();
    if (!name) {
      return;
    }
    this.store.addProvider({
      name,
      kind: this.draftKind(),
      endpoint: null,
      api_key: null,
      models: [],
    });
    this.adding.set(false);
  }

  providerUsages(name: string): string[] {
    const prefix = `${name}/`;
    const uses: string[] = [];
    for (const [type, model] of Object.entries(this.store.typeModels())) {
      if (model?.startsWith(prefix)) {
        uses.push(`models.${type}`);
      }
    }
    for (const member of this.store.fleetMembers()) {
      if (member.model?.startsWith(prefix)) {
        uses.push(`fleet: ${member.name || '?'}`);
      }
    }
    return uses;
  }

  async deleteProvider(provider: ProviderDraft): Promise<void> {
    const reset = this.isDefault(provider);
    let message = this.t(reset ? 'settings.providerResetConfirm' : 'settings.providerDeleteConfirm', {
      name: provider.name,
    });
    const uses = this.providerUsages(provider.name);
    if (uses.length > 0) {
      message += '\n\n' + this.t('settings.providerDeleteInUse', { uses: uses.join(', ') });
    }
    if (!window.confirm(message)) {
      return;
    }
    this.stopCopilotPolling();
    await this.store.deleteProvider(provider.name);
  }

  async loadCliBackends(): Promise<void> {
    if (this.loadingBackends()) {
      return;
    }
    this.loadingBackends.set(true);
    this.cliError.set(null);
    try {
      this.backends.set(await this.engine.cliBackends());
    } catch (err) {
      this.cliError.set(
        this.t('settings.cliBackendsError', { msg: this.store.describe(err) }),
      );
    } finally {
      this.loadingBackends.set(false);
    }
  }

  async probeBackend(backend: CliBackend): Promise<void> {
    if (this.probing() !== null) {
      return;
    }
    this.probing.set(backend.id);
    this.cliError.set(null);
    try {
      const result = await this.engine.probeCliBackend(backend.id);
      this.probeResults.update((r) => ({ ...r, [backend.id]: result }));
      await this.deployBackend(backend);
    } catch (err) {
      this.cliError.set(this.store.describe(err));
    } finally {
      this.probing.set(null);
    }
  }

  async deployBackend(backend: CliBackend): Promise<void> {
    const dir = this.store.directory();
    if (!dir) {
      return;
    }
    this.deploying.set(backend.id);
    try {
      const result = await this.engine.deployCliBackend(backend.id, dir);
      this.deployResults.update((r) => ({ ...r, [backend.id]: result }));
    } catch (err) {
      this.cliError.set(this.store.describe(err));
    } finally {
      this.deploying.set(null);
    }
  }

  probeResult(id: string): CliProbeResult | null {
    return this.probeResults()[id] ?? null;
  }

  deployResult(id: string): CliDeployResult | null {
    return this.deployResults()[id] ?? null;
  }

  readonly cliProfileModes: { value: string; labelKey: 'settings.cliProfileBebok' | 'settings.cliProfileUser' | 'settings.cliProfileIsolated' }[] = [
    { value: 'bebok', labelKey: 'settings.cliProfileBebok' },
    { value: 'user', labelKey: 'settings.cliProfileUser' },
    { value: 'isolated', labelKey: 'settings.cliProfileIsolated' },
  ];

  readonly profiles = signal<Record<string, CliProfilePreview>>({});
  readonly profileLoading = signal<string | null>(null);
  readonly profileError = signal<string | null>(null);
  readonly profileUnsupported = signal(false);
  readonly profileCopied = signal(false);

  profilePreview(name: string): CliProfilePreview | null {
    return this.profiles()[name] ?? null;
  }

  cliProfile(provider: ProviderDraft): string {
    const mode = provider.extra?.['profile'];
    return typeof mode === 'string' && mode.length > 0 ? mode : 'bebok';
  }

  setCliProfile(provider: ProviderDraft, value: string): void {
    this.store.updateProviderExtraValue(provider.name, 'profile', value);
    this.profiles.update((all) => {
      const next = { ...all };
      delete next[provider.name];
      return next;
    });
  }

  async loadProfile(provider: ProviderDraft): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.profileLoading() !== null) {
      return;
    }
    this.profileLoading.set(provider.name);
    this.profileError.set(null);
    this.profileCopied.set(false);
    try {
      const preview = await this.engine.cliProfile(provider.name, dir);
      if (preview === null) {
        this.profileUnsupported.set(true);
        return;
      }
      this.profiles.update((all) => ({ ...all, [provider.name]: preview }));
    } catch (err) {
      this.profileError.set(this.store.describe(err));
    } finally {
      this.profileLoading.set(null);
    }
  }

  async copyProfileDir(preview: CliProfilePreview): Promise<void> {
    try {
      await navigator.clipboard?.writeText(preview.dir);
      this.profileCopied.set(true);
    } catch {
      this.profileError.set(this.t('settings.cliProfileCopyFailed'));
    }
  }

  probeFlagsLine(result: CliProbeResult): string {
    return result.features?.flags.join(', ') ?? '';
  }

  cliProviderName(backend: CliBackend): string {
    return `${backend.id}-cli`;
  }

  async addCliProvider(backend: CliBackend): Promise<void> {
    const name = this.cliProviderName(backend);
    if (!this.store.providers().some((p) => p.name === name)) {
      this.store.addProvider({
        name,
        kind: 'cli',
        endpoint: null,
        api_key: null,
        models: [...backend.defaultModels],
        extra: {
          backend: backend.id,
          mode: 'agent',
          allow_write: false,
          timeout_secs: 900,
        },
      });
    }
    this.store.selectedProvider.set(name);
    await this.store.saveProviders();
    await this.deployBackend(backend);
  }

  cliArgs(provider: ProviderDraft): string {
    const args = provider.extra?.['args'];
    return Array.isArray(args) ? args.filter((a) => typeof a === 'string').join(' ') : '';
  }

  setCliArgs(provider: ProviderDraft, value: string): void {
    const args = value.split(/\s+/).filter((a) => a.length > 0);
    this.store.updateProviderExtraValue(provider.name, 'args', args.length > 0 ? args : undefined);
  }

  cliMode(provider: ProviderDraft): string {
    const mode = provider.extra?.['mode'];
    return typeof mode === 'string' && mode.length > 0 ? mode : 'agent';
  }

  cliAllowWrite(provider: ProviderDraft): boolean {
    return provider.extra?.['allow_write'] === true;
  }

  setCliAllowWrite(provider: ProviderDraft, value: boolean): void {
    this.store.updateProviderExtraValue(provider.name, 'allow_write', value);
  }

  cliTimeout(provider: ProviderDraft): number {
    const raw = provider.extra?.['timeout_secs'];
    const parsed = typeof raw === 'number' ? raw : Number(raw);
    return Number.isFinite(parsed) && parsed > 0 ? Math.round(parsed) : 900;
  }

  setCliTimeout(provider: ProviderDraft, value: string | number): void {
    const parsed = Math.round(Number(value));
    this.store.updateProviderExtraValue(
      provider.name,
      'timeout_secs',
      Number.isFinite(parsed) && parsed > 0 ? parsed : undefined,
    );
  }

  async checkModels(provider: ProviderDraft): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.store.checkingProvider()) {
      return;
    }
    this.store.checkingProvider.set(provider.name);
    this.store.error.set(null);
    this.store.providerModelsError.set(null);
    try {
      const res = await this.engine.listModels(dir, provider.name);
      this.store.checkedModels.update((m) => ({ ...m, [provider.name]: res.models }));
      this.assignModel.set(res.models[0] ?? '');
      this.store.updateProvider(provider.name, { models: res.models });
    } catch (err) {
      this.store.providerModelsError.set(this.store.describe(err));
    } finally {
      this.store.checkingProvider.set(null);
    }
  }

  async assign(): Promise<void> {
    const provider = this.selected();
    const model = this.assignModel();
    if (!provider || !model) {
      return;
    }
    this.store.setTypeModel(this.assignType(), `${provider.name}/${model}`);
    await this.store.saveTypeModels();
  }
}
