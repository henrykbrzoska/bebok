/**
 * Providers tab (WP-SETTINGS / F2-23).
 *
 * 220px list (status dot + provider name) + a dashed "+ Add provider" button,
 * and a detail card driven by `GET /providers/catalog` (WP-LLM / F3-1): kind,
 * endpoint, API key (hidden when the provider's `auth` is `none`), the
 * provider-specific `extraFields[]`, a "Test connection" button with a spinner
 * and the discovered models as a monospace list, which can then be assigned to
 * an agent type.
 */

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
import { ProviderCatalog, ProviderDraft, ProviderExtraField } from './provider-catalog';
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

  /** The "+ Add provider" form is collapsed until the button is pressed. */
  readonly adding = signal(false);
  readonly draftName = signal('');
  readonly draftKind = signal<ProviderKind>('openai');

  /** Agent type the discovered model is about to be assigned to. */
  readonly assignType = signal('code');
  readonly assignModel = signal('');
  /** Filter for the discovered models list. */
  readonly modelSearch = signal('');

  // --- CLI agents card -----------------------------------------------------

  /** Agentic CLIs the engine reports (`GET /cli/backends`). */
  readonly backends = signal<CliBackend[]>([]);
  readonly loadingBackends = signal(false);
  readonly cliError = signal<string | null>(null);
  /** Backend id whose probe is in flight. */
  readonly probing = signal<string | null>(null);
  /** Last probe result per backend id (`POST /cli/backends/{id}/probe`). */
  readonly probeResults = signal<Record<string, CliProbeResult>>({});
  /** Backend id whose deploy check is in flight. */
  readonly deploying = signal<string | null>(null);
  /** Last deploy check per backend id (`POST /cli/backends/{id}/deploy`). */
  readonly deployResults = signal<Record<string, CliDeployResult>>({});

  // --- GitHub Copilot web OAuth flow ---------------------------------------

  /** `GET /providers/copilot/status` snapshot for the selected provider. */
  readonly copilotStatus = signal<CopilotStatus | null>(null);
  /** Authorize session from `POST /providers/copilot/authorize`. */
  readonly copilotAuth = signal<CopilotAuthorizeStart | null>(null);
  /** Login request in flight. */
  readonly copilotStarting = signal(false);
  /** Polling the login id until done/failed/timeout (loopback mode only). */
  readonly copilotPolling = signal(false);
  /** Code (or pasted redirect URL) the user submits in paste mode. */
  readonly pastedCode = signal('');
  /** Exchange request in flight. */
  readonly exchanging = signal(false);
  /** Inline error of the last login/logout attempt. */
  readonly copilotError = signal<string | null>(null);
  /** Device Flow session (`POST /providers/copilot/device/start`), no client secret. */
  readonly copilotDevice = signal<CopilotDeviceStart | null>(null);
  /** True after the user code was copied (inline feedback). */
  readonly copilotCodeCopied = signal(false);
  /** Current time, ticked once a second while a Device Flow login is shown. */
  readonly copilotNow = signal(Date.now());
  private copilotTimer: ReturnType<typeof setInterval> | null = null;
  private copilotTicker: ReturnType<typeof setInterval> | null = null;
  private copilotDeadline = 0;

  constructor() {
    // The card is the entry point for CLI providers, so it loads with the tab
    // instead of waiting for the user to press something. Failures are shown
    // inline: an old engine simply has no `/cli/backends`.
    void this.loadCliBackends();
  }

  readonly selected = computed<ProviderDraft | null>(
    () => this.store.providers().find((p) => p.name === this.store.selectedProvider()) ?? null,
  );

  /** Extra fields declared for the selected provider by the catalog. */
  readonly extraFields = computed<ProviderExtraField[]>(() => {
    const provider = this.selected();
    return provider ? this.catalog.extraFields(provider.name) : [];
  });

  /**
   * True when the selected provider has edits the engine has not seen yet.
   * "Test connection" exercises the SAVED configuration (F3-4), so the form
   * says so instead of silently persisting the draft.
   */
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
    return JSON.stringify({ ...saved, api_key: null }) !== JSON.stringify({ ...provider, api_key: null });
  });

  /** Models discovered by the last successful "Test connection" (blanks dropped). */
  readonly discovered = computed<string[]>(() => {
    const provider = this.selected();
    if (!provider) {
      return [];
    }
    return (this.store.checkedModels()[provider.name] ?? []).filter(
      (model) => model.trim() !== '',
    );
  });

  /** Discovered models filtered by the search term (case-insensitive substring). */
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

  /**
   * True for a provider the engine runs as an external CLI. It has no API key
   * and no base URL at all, so both credential checks and both form fields are
   * meaningless for it.
   */
  isCli(provider: ProviderDraft): boolean {
    return provider.kind === 'cli';
  }

  /** True when the provider logs in through the GitHub web OAuth flow. */
  isOAuthLogin(provider: ProviderDraft): boolean {
    return this.catalog.needsOAuthLogin(provider.name);
  }

  /** True when the provider is usable: CLI, keyless, or a key is resolvable. */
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

  // --- GitHub Copilot web OAuth flow ---------------------------------------

  /** `GET /providers/copilot/status` -> refresh the logged-in badge. */
  async refreshCopilotStatus(): Promise<void> {
    try {
      this.copilotStatus.set(await this.engine.copilotStatus());
    } catch (err) {
      // Old engine without the route: stay silent, the login button shows the error.
      this.copilotStatus.set(null);
    }
  }

  /** `mode` of the current authorize session (`loopback` polls, `paste` waits). */
  loginMode(): 'loopback' | 'paste' | null {
    return this.copilotAuth()?.mode ?? null;
  }

  /** True after the redirect URI was copied (inline feedback). */
  readonly copilotRedirectCopied = signal(false);

  /**
   * The exact `redirect_uri` the engine will send to GitHub: the configured
   * `extra.oauth_redirect_uri`, else the catalog default (which mirrors the
   * engine's own fallback). GitHub answers "The redirect_uri is not associated
   * with this application" unless this string matches the OAuth App's
   * registered callback URL character for character, so the form shows it
   * verbatim with a copy button instead of asking the user to retype it.
   */
  copilotRedirectUri(provider: ProviderDraft): string {
    // The engine's own answer wins: it knows the port it actually bound.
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

  /**
   * Copy the redirect URI so it can be pasted into the OAuth App's
   * "Authorization callback URL" field without a typo.
   */
  async copyCopilotRedirect(uri: string): Promise<void> {
    try {
      await navigator.clipboard?.writeText(uri);
      this.copilotRedirectCopied.set(true);
    } catch {
      this.copilotError.set(this.t('settings.copilotCopyFailed'));
    }
  }

  /**
   * Start a web-OAuth login: the engine returns an authorize URL, which is
   * opened in the system browser. In `loopback` mode the engine waits for the
   * GitHub callback and this polls `GET .../login/{id}` every 2 s until the
   * user approves (done), denies (failed) or the session expires (timeout).
   * In `paste` mode the user pastes the code (or the whole redirect URL)
   * back into the form instead.
   */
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

  /**
   * Device Flow is used when the provider has no OAuth App client secret
   * (`oauth_client_secret` empty); otherwise the web-OAuth flow runs.
   */
  useDeviceFlow(provider: ProviderDraft): boolean {
    return this.extraValue(provider, 'oauth_client_secret').trim() === '';
  }

  /**
   * Start a GitHub Device Flow login. The user copies the short code, enters
   * it at `verificationUri`, and the 2 s poll of `GET .../login/{id}` picks up
   * the approval. Nothing is opened automatically: the link is shown instead.
   */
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

  /** Seconds left on the Device Flow code, as `m:ss`. */
  copilotRemaining(): string {
    const secs = Math.max(0, Math.ceil((this.copilotDeadline - this.copilotNow()) / 1000));
    const m = Math.floor(secs / 60);
    const s = String(secs % 60).padStart(2, '0');
    return `${m}:${s}`;
  }

  /** Copy the Device Flow user code (the big code the user types at GitHub). */
  async copyCopilotUserCode(code: string): Promise<void> {
    try {
      await navigator.clipboard?.writeText(code);
      this.copilotCodeCopied.set(true);
    } catch {
      this.copilotError.set(this.t('settings.copilotCopyFailed'));
    }
  }

  /** Abandon a pending Device Flow login: stop polling, tell the engine. */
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
      // `pending` keeps polling until the deadline.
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

  /** Trade the pasted code (or redirect URL) for a stored token. */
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

  /** Open a URL in the system browser (Tauri shell plugin, else a new tab). */
  private async openUrl(url: string): Promise<void> {
    try {
      if (this.engine.isTauri()) {
        const { open } = await import('@tauri-apps/plugin-shell');
        await open(url);
        return;
      }
    } catch {
      // Fall through to window.open below.
    }
    window.open(url, '_blank', 'noopener');
  }

  /** `POST /providers/copilot/logout` -> forget the stored token. */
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

  /** Placeholder for the endpoint field: the catalog's default base URL. */
  endpointPlaceholder(provider: ProviderDraft): string {
    return this.catalog.find(provider.name)?.baseUrlDefault ?? '';
  }

  /** Environment variable consulted when no key is stored. */
  envVar(provider: ProviderDraft): string {
    return (
      this.catalog.find(provider.name)?.envVar ??
      `${provider.name.toUpperCase().replace(/-/g, '_')}_API_KEY`
    );
  }

  /**
   * F3-5: a built-in provider's wire protocol is fixed by the engine, so the
   * `kind` select is read-only for it and editable only for custom providers.
   */
  isBuiltin(provider: ProviderDraft): boolean {
    return this.catalog.isBuiltin(provider.name);
  }

  /** Kinds offered by the select (always including the configured one). */
  allowedKinds(provider: ProviderDraft): ProviderKind[] {
    const kinds = this.catalog.allowedKinds(provider.name);
    return kinds.includes(provider.kind) ? kinds : [...kinds, provider.kind];
  }

  /** Draft key typed for a provider (the stored key is never rendered). */
  keyDraft(name: string): string {
    return this.store.keyDrafts()[name] ?? '';
  }

  extraValue(provider: ProviderDraft, key: string): string {
    const value = provider.extra?.[key];
    return value === undefined || value === null ? '' : String(value);
  }

  /** HTML input type for a catalog field type. */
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

  /**
   * Places that still point at `<provider>/…` models (per-agent models and
   * fleet members); deleting the provider leaves them unresolvable.
   */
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

  /** Delete (custom) or reset (built-in) a provider after a confirmation. */
  async deleteProvider(provider: ProviderDraft): Promise<void> {
    const builtin = this.isBuiltin(provider);
    let message = this.t(builtin ? 'settings.providerResetConfirm' : 'settings.providerDeleteConfirm', {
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

  // --- CLI agents ----------------------------------------------------------

  /** Load the agentic CLIs installed on this machine (once per visit). */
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

  /**
   * Test one backend: probe it (`--version`, `--help`), then run the deploy
   * check (can the next turn mount Bebok's tools?). "Not installed" answers 200
   * with `ok: false`, so the results - not exceptions - carry the explanation
   * and are rendered inline under the row.
   */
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

  /**
   * Run the deploy check for one backend against the current project. Nothing
   * is written to the CLI's own config; the engine only verifies (and repairs,
   * if it ever has to) what the next turn needs. Skipped without a project
   * directory, because the check runs the MCP server for that project.
   */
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

  /** Profile modes offered for `extra.profile` (values match `ProfileMode` in the engine). */
  readonly cliProfileModes: { value: string; labelKey: 'settings.cliProfileBebok' | 'settings.cliProfileUser' | 'settings.cliProfileIsolated' }[] = [
    { value: 'bebok', labelKey: 'settings.cliProfileBebok' },
    { value: 'user', labelKey: 'settings.cliProfileUser' },
    { value: 'isolated', labelKey: 'settings.cliProfileIsolated' },
  ];

  /** Managed-profile previews per provider name (`GET /cli/profile/{provider}`). */
  readonly profiles = signal<Record<string, CliProfilePreview>>({});
  /** Provider whose preview request is in flight. */
  readonly profileLoading = signal<string | null>(null);
  readonly profileError = signal<string | null>(null);
  /** Set when the engine has no profile route (older engine): the section is hidden. */
  readonly profileUnsupported = signal(false);
  /** True after the profile directory path was copied (inline feedback). */
  readonly profileCopied = signal(false);

  profilePreview(name: string): CliProfilePreview | null {
    return this.profiles()[name] ?? null;
  }

  /** `extra.profile`, defaulting to the engine's default (`bebok`). */
  cliProfile(provider: ProviderDraft): string {
    const mode = provider.extra?.['profile'];
    return typeof mode === 'string' && mode.length > 0 ? mode : 'bebok';
  }

  /**
   * Change `extra.profile`. The cached preview is dropped: it describes the
   * SAVED config, so it is stale until the user saves and reloads it.
   */
  setCliProfile(provider: ProviderDraft, value: string): void {
    this.store.updateProviderExtraValue(provider.name, 'profile', value);
    this.profiles.update((all) => {
      const next = { ...all };
      delete next[provider.name];
      return next;
    });
  }

  /** Load the read-only preview of the managed profile the engine would write. */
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

  /**
   * Copy the profile directory path. The client has no way to open a folder
   * on the engine's machine, so the path goes to the clipboard instead.
   */
  async copyProfileDir(preview: CliProfilePreview): Promise<void> {
    try {
      await navigator.clipboard?.writeText(preview.dir);
      this.profileCopied.set(true);
    } catch {
      this.profileError.set(this.t('settings.cliProfileCopyFailed'));
    }
  }

  /** Flags the probe found for a backend, as one comma-separated line. */
  probeFlagsLine(result: CliProbeResult): string {
    return result.features?.flags.join(', ') ?? '';
  }

  /** Name a CLI provider gets: `<backend>-cli`, e.g. `claude-cli`. */
  cliProviderName(backend: CliBackend): string {
    return `${backend.id}-cli`;
  }

  /**
   * Add the backend as a provider and persist it. It goes through the same
   * `addProvider` + `PUT /config` path as the hand-written providers, so the
   * user can still edit it in the form afterwards.
   */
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
          // Never pre-enable writing: a CLI's edits bypass Bebok's permission
          // engine and change tracking (documented limitation, opt-in only).
          allow_write: false,
          timeout_secs: 900,
        },
      });
    }
    this.store.selectedProvider.set(name);
    await this.store.saveProviders();
    // Saving the provider is not enough on its own: confirm the next turn can
    // actually mount Bebok's tools, and show the verdict on the card.
    await this.deployBackend(backend);
  }

  // --- CLI provider `extra` fields -----------------------------------------

  /** `extra.args` edited as one space-separated line. */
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

  /**
   * Test the connection to a provider ("check available models").
   *
   * F3-4: this only exercises the connection. It deliberately does NOT write
   * the form back to the config first - testing must never persist an
   * unconfirmed draft of the other fields. The engine resolves the key from
   * its saved config, so an edited-but-unsaved provider is flagged with a
   * "save first" hint instead (see `dirty`).
   */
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
      // Merge the discovered models into the draft instead of reloading: a
      // reload would throw away the edits the user has not saved yet.
      this.store.updateProvider(provider.name, { models: res.models });
    } catch (err) {
      this.store.providerModelsError.set(this.store.describe(err));
    } finally {
      this.store.checkingProvider.set(null);
    }
  }

  /** Assign a discovered model to an agent type (`config.models.<type>`). */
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
