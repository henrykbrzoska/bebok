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
  }

  /**
   * True for a provider the engine runs as an external CLI. It has no API key
   * and no base URL at all, so both credential checks and both form fields are
   * meaningless for it.
   */
  isCli(provider: ProviderDraft): boolean {
    return provider.kind === 'cli';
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
    if (!this.catalog.needsApiKey(provider.name)) {
      return this.t('settings.providerKeyless');
    }
    return this.isConfigured(provider)
      ? this.t('settings.providerConfigured')
      : this.t('settings.providerNoKey');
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
