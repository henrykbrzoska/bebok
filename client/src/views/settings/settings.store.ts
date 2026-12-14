/**
 * Settings state (WP-SETTINGS / F2-22).
 *
 * The redesigned Settings screen is a left rail + a detail pane whose content
 * is a separate component per tab. All of them need the same loaded config and
 * the same save helpers, so the state that used to live inside `SettingsView`
 * moved here. The store is provided by `SettingsView` (not `root`), so it is
 * created with the screen and thrown away with it.
 *
 * Nothing here is new data logic: every save is still a `PUT /config` delta on
 * the engine, exactly as before.
 */

import { Injectable, computed, inject, signal } from '@angular/core';

import { EngineClient } from '../../core/engine-client.service';
import { CustomCssService } from '../../core/custom-css.service';
import {
  ConfigResponse,
  DockerStatus,
  FleetMember,
  McpServerInput,
  McpStatus,
  ResolvedSkill,
  ResolvedTool,
  ToolConfigPatch,
} from '../../core/engine.dtos';
import { I18nService } from '../../i18n/i18n.service';
import { selectableModels } from '../../core/model-list';
import { ProviderDraft } from './provider-catalog';

/** The nine tabs of the redesigned Settings screen (design handoff §8). */
export type SettingsTab =
  | 'general'
  | 'providers'
  | 'agents'
  | 'mcp'
  | 'skills'
  | 'tools'
  | 'permissions'
  | 'appearance'
  | 'rawJson';

export const SETTINGS_TABS: readonly SettingsTab[] = [
  'general',
  'providers',
  'agents',
  'mcp',
  'skills',
  'tools',
  'permissions',
  'appearance',
  'rawJson',
];

/** One permission rule as stored in `config.permission.rules`. */
export interface PermissionRule {
  pattern: string;
  action: 'allow' | 'ask' | 'deny';
}

/** One MCP server entry as stored in `config.mcp.<name>`. */
export interface McpServerConfig {
  transport?: string;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  url?: string;
  headers?: Record<string, string>;
  enabled?: boolean;
  [key: string]: unknown;
}

@Injectable()
export class SettingsStore {
  private readonly engine = inject(EngineClient);
  private readonly i18n = inject(I18nService);
  private readonly customCss = inject(CustomCssService);

  readonly directory = signal<string | null>(null);
  readonly loading = signal(false);
  readonly saving = signal(false);
  readonly error = signal<string | null>(null);
  readonly saved = signal<string | null>(null);

  readonly config = signal<ConfigResponse | null>(null);

  /** Active tab of the left rail. */
  readonly tab = signal<SettingsTab>('providers');

  /** Selected row inside a list+detail tab. */
  readonly selectedProvider = signal<string | null>(null);
  readonly selectedAgent = signal<string | null>(null);
  readonly selectedMcp = signal<string | null>(null);
  readonly selectedSkill = signal<string | null>(null);
  readonly selectedTool = signal<string | null>(null);

  /** Native file pickers are only available in the Tauri desktop shell. */
  readonly isTauri = this.engine.isTauri;

  // --- providers -----------------------------------------------------------

  readonly providers = signal<ProviderDraft[]>([]);
  readonly checkedModels = signal<Record<string, string[]>>({});
  readonly checkingProvider = signal<string | null>(null);
  readonly providerModelsError = signal<string | null>(null);

  /**
   * Per-provider API-key drafts. The stored key is NEVER bound into the DOM:
   * the field starts empty and shows whether a key is configured, and only a
   * non-empty draft replaces the saved value on save.
   */
  readonly keyDrafts = signal<Record<string, string>>({});

  // --- agents --------------------------------------------------------------

  /** agent types with a per-type model override in `config.models`. */
  readonly agentTypes = ['code', 'ask', 'plan', 'debug', 'orchestrator'];
  readonly typeModels = signal<Record<string, string>>({});
  readonly systemPrompts = signal<Record<string, string>>({});

  /** Parallel-agents fleet: enabled flag + editable member list. */
  readonly fleetEnabled = signal(false);
  readonly fleetMembers = signal<FleetMember[]>([]);
  /** True while `POST /fleet/generate` is in flight. */
  readonly generatingFleet = signal(false);
  /** Non-fatal note from the last generation (engine fell back to a default list). */
  readonly fleetNotice = signal<string | null>(null);

  /** Validation error for the fleet list (null = valid). */
  readonly fleetError = signal<string | null>(null);

  // --- tools ---------------------------------------------------------------

  /** Every tool the engine exposes for this project (`GET /tools/list`). */
  readonly toolConfigs = signal<ResolvedTool[]>([]);
  /** True while the tool list is being fetched. */
  readonly loadingTools = signal(false);
  /** Tool-tab-local error (the global banner is reserved for config saves). */
  readonly toolsError = signal<string | null>(null);

  // --- permissions ---------------------------------------------------------

  readonly rules = signal<PermissionRule[]>([]);
  /** YOLO mode: auto-allow every tool call (dangerous). */
  readonly yolo = signal(false);

  // --- appearance ----------------------------------------------------------

  readonly pythonPath = signal('');
  readonly python3Path = signal('');
  readonly nodePath = signal('');
  readonly phpPath = signal('');
  readonly dockerPath = signal('');
  readonly gitPath = signal('');
  readonly customCssText = signal('');
  readonly customCssFilesText = signal('');
  readonly dockerStatus = signal<DockerStatus | null>(null);
  readonly checkingDocker = signal(false);

  // --- raw json ------------------------------------------------------------

  readonly rawTab = signal<'project' | 'global'>('project');
  readonly rawProjectText = signal('{}');
  readonly rawGlobalText = signal('{}');
  readonly rawProjectExists = signal(false);
  readonly rawGlobalExists = signal(false);
  /** Scope keys of the raw layers (`project:<dir>` / `global`). */
  readonly rawProjectScope = signal('');
  readonly rawGlobalScope = signal('global');

  /**
   * Flat list of selectable models (`provider/model`): only usable providers
   * (key resolvable or keyless, e.g. Ollama) and only non-blank model names.
   */
  readonly availableModels = computed<string[]>(() =>
    selectableModels(this.providers()),
  );

  /** MCP server entries from the raw `config.mcp` object. */
  readonly mcpConfig = computed<Record<string, McpServerConfig>>(() => {
    const raw = this.config()?.config?.mcp;
    if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
      return raw as Record<string, McpServerConfig>;
    }
    return {};
  });

  setTab(tab: SettingsTab): void {
    this.tab.set(tab);
    this.error.set(null);
    this.saved.set(null);
  }

  async load(directory: string | null): Promise<void> {
    this.directory.set(directory);
    await this.reload();
    await this.loadTools();
  }

  async reload(): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      this.error.set(this.i18n.t('settings.noDirectory'));
      return;
    }
    this.loading.set(true);
    this.error.set(null);
    try {
      const cfg = await this.engine.getConfig(dir);
      this.applyConfig(cfg);
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.loading.set(false);
    }
  }

  /** Fan a loaded `GET /config` response out into the per-tab signals. */
  applyConfig(cfg: ConfigResponse): void {
    this.config.set(cfg);
    // WP-SEC redacts `api_key` server-side (null + `has_key`); drop it here too
    // so an older engine's response can never put a key into the GUI state.
    // `PUT /config` restores an unchanged null placeholder by provider name.
    this.providers.set((cfg.providers ?? []).map((p) => ({ ...p, api_key: null })));
    this.keyDrafts.set({});
    this.rules.set(readRules(cfg.config.permission));
    this.typeModels.set({ ...(cfg.config.models ?? {}) });
    this.yolo.set(!!cfg.config.yolo);
    const fleet = cfg.config.fleet;
    this.fleetEnabled.set(!!fleet?.enabled);
    this.fleetMembers.set(
      Array.isArray(fleet?.members)
        ? fleet.members.map((m) => ({
            name: m.name ?? '',
            agent: m.agent ?? 'code',
            model: m.model ?? '',
          }))
        : [],
    );
    // Surface (do not block on) fleet members whose model is not listed by
    // any provider - they may fall back to another fleet model at runtime.
    if (this.fleetNotice() === null) {
      const warning = this.fleetModelWarning(this.fleetMembers());
      if (warning) {
        this.fleetNotice.set(warning);
      }
    }
    const ui = (cfg.config.ui ?? {}) as {
      customCss?: string;
      custom_css?: string;
      customCssFiles?: string[];
      custom_css_files?: string[];
    };
    this.customCssText.set(ui.customCss ?? ui.custom_css ?? '');
    const files = ui.customCssFiles ?? ui.custom_css_files ?? [];
    this.customCssFilesText.set(Array.isArray(files) ? files.join('\n') : '');
    this.pythonPath.set(cfg.runtimes.python);
    this.python3Path.set(cfg.runtimes.python3);
    this.nodePath.set(cfg.runtimes.node);
    this.phpPath.set(cfg.runtimes.php);
    this.dockerPath.set(cfg.runtimes.docker);
    this.gitPath.set(cfg.runtimes.git);
    this.rawProjectText.set(cfg.scopes?.project?.content ?? '{}');
    this.rawGlobalText.set(cfg.scopes?.global?.content ?? '{}');
    this.rawProjectExists.set(!!cfg.scopes?.project?.exists);
    this.rawGlobalExists.set(!!cfg.scopes?.global?.exists);
    this.rawProjectScope.set(cfg.scopes?.project?.scope ?? '');
    this.rawGlobalScope.set(cfg.scopes?.global?.scope ?? 'global');

    // Keep the list selections valid after a reload.
    if (!this.providers().some((p) => p.name === this.selectedProvider())) {
      this.selectedProvider.set(this.providers()[0]?.name ?? null);
    }
    const agents = cfg.agents ?? [];
    if (!agents.some((a) => a.name === this.selectedAgent())) {
      this.selectedAgent.set(agents[0]?.name ?? null);
    }
    const mcp = cfg.mcp ?? [];
    if (!mcp.some((s) => s.name === this.selectedMcp())) {
      this.selectedMcp.set(mcp[0]?.name ?? null);
    }
    const skills = cfg.skills ?? [];
    if (!skills.some((s) => s.name === this.selectedSkill())) {
      this.selectedSkill.set(skills[0]?.name ?? null);
    }
  }

  // --- provider actions ----------------------------------------------------

  /**
   * The providers list as it should be persisted: the saved key is kept unless
   * the user typed a new one into the (always empty) key field.
   */
  providersToPersist(): ProviderDraft[] {
    const drafts = this.keyDrafts();
    return this.providers().map((p) => {
      const draft = drafts[p.name];
      if (draft === undefined || draft.trim().length === 0) {
        return { ...p };
      }
      return { ...p, api_key: draft.trim() };
    });
  }

  async saveProviders(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      // Providers are global-only: one provider config for every project.
      await this.engine.putConfig(dir, { providers: this.providersToPersist() }, { scope: 'global' });
      this.saved.set(this.i18n.t('settings.savedProviders'));
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  updateProvider(name: string, patch: Partial<ProviderDraft>): void {
    this.providers.update((list) =>
      list.map((p) => (p.name === name ? { ...p, ...patch } : { ...p })),
    );
  }

  /** Set one `extra` field of a provider (catalog-declared dynamic field). */
  updateProviderExtra(name: string, key: string, value: string): void {
    this.updateProviderExtraValue(name, key, value.trim().length === 0 ? undefined : value);
  }

  /**
   * Set one `extra` field to a raw JSON value. CLI providers need it: the
   * engine reads `allow_write` as a bool, `timeout_secs` as a number and
   * `args` as an array, so a string-only setter would write unusable config.
   * `undefined`/`null` removes the key (the engine then uses its default).
   */
  updateProviderExtraValue(name: string, key: string, value: unknown): void {
    this.providers.update((list) =>
      list.map((p) => {
        if (p.name !== name) {
          return { ...p };
        }
        const extra = { ...(p.extra ?? {}) };
        if (value === undefined || value === null) {
          delete extra[key];
        } else {
          extra[key] = value;
        }
        return { ...p, extra };
      }),
    );
  }

  setKeyDraft(name: string, value: string): void {
    this.keyDrafts.update((d) => ({ ...d, [name]: value }));
  }

  addProvider(spec: ProviderDraft): void {
    if (this.providers().some((p) => p.name === spec.name)) {
      return;
    }
    this.providers.update((list) => [...list, spec]);
    this.selectedProvider.set(spec.name);
  }

  removeProvider(name: string): void {
    this.providers.update((list) => list.filter((p) => p.name !== name));
    this.keyDrafts.update((d) => {
      const next = { ...d };
      delete next[name];
      return next;
    });
    if (this.selectedProvider() === name) {
      this.selectedProvider.set(this.providers()[0]?.name ?? null);
    }
  }

  /**
   * Delete a provider and persist right away. The engine merges the stored
   * list over its built-ins, so a built-in provider dropped here comes back
   * with its defaults (stored key / endpoint / extras are gone); a custom
   * provider disappears for good.
   */
  async deleteProvider(name: string): Promise<void> {
    if (this.saving()) {
      return;
    }
    this.removeProvider(name);
    await this.saveProviders();
  }

  // --- agents actions ------------------------------------------------------

  setTypeModel(type: string, value: string): void {
    this.typeModels.update((m) => ({ ...m, [type]: value }));
  }

  typeModelFor(type: string): string {
    return this.typeModels()[type] ?? '';
  }

  async saveTypeModels(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      const models: Record<string, string> = {};
      for (const type of this.agentTypes) {
        const v = this.typeModels()[type]?.trim();
        if (v) {
          models[type] = v;
        }
      }
      await this.engine.putConfig(dir, { models });
      this.saved.set(this.i18n.t('settings.savedModels'));
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  addFleetMember(): void {
    this.fleetMembers.update((list) => [...list, { name: '', agent: '', model: '' }]);
  }

  removeFleetMember(index: number): void {
    this.fleetMembers.update((list) => list.filter((_, i) => i !== index));
  }

  updateFleetMember(index: number, field: 'name' | 'agent' | 'model', value: string): void {
    this.fleetError.set(null);
    this.fleetMembers.update((list) => {
      const next = list.map((m) => ({ ...m }));
      if (next[index]) {
        next[index] = { ...next[index], [field]: value };
      }
      return next;
    });
  }

  /**
   * First fleet member whose non-empty, non-`heavy` model is not in
   * `availableModels()` (`provider/model`), as a localized warning - or null.
   */
  private fleetModelWarning(
    members: readonly { name: string; model: string }[],
  ): string | null {
    const available = new Set(this.availableModels());
    for (const m of members) {
      const model = m.model.trim();
      if (!model || model.toLowerCase() === 'heavy') {
        continue;
      }
      if (!available.has(model)) {
        return this.i18n.t('settings.fleetModelNotInProviders', {
          name: m.name.trim(),
          model,
        });
      }
    }
    return null;
  }

  async toggleFleet(enabled: boolean): Promise<void> {
    this.fleetEnabled.set(enabled);
    await this.saveFleet();
  }

  async saveFleet(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    const members = this.fleetMembers()
      .map((m) => ({
        name: m.name.trim(),
        agent: m.agent.trim(),
        model: m.model.trim(),
      }))
      .filter((m) => m.name.length > 0 || m.agent.length > 0 || m.model.length > 0);
    // Unique non-empty names; agent required; model optional (empty = parent model).
    const seen = new Set<string>();
    for (const m of members) {
      if (!m.name) {
        this.error.set(this.i18n.t('settings.fleetNeedName'));
        this.fleetError.set(this.i18n.t('settings.fleetNeedName'));
        return;
      }
      const key = m.name.toLowerCase();
      if (seen.has(key)) {
        this.error.set(this.i18n.t('settings.fleetDuplicateName', { name: m.name }));
        this.fleetError.set(this.i18n.t('settings.fleetDuplicateName', { name: m.name }));
        return;
      }
      seen.add(key);
      if (!m.agent) {
        this.error.set(this.i18n.t('settings.fleetNeedAgent', { name: m.name }));
        this.fleetError.set(this.i18n.t('settings.fleetNeedAgent', { name: m.name }));
        return;
      }
    }
    // Non-blocking: warn about models missing from every provider's list,
    // but still save (the engine records the same as a context note).
    const modelWarning = this.fleetModelWarning(members);
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    this.fleetError.set(null);
    this.fleetNotice.set(modelWarning);
    try {
      await this.engine.putConfig(dir, {
        fleet: { enabled: this.fleetEnabled(), members },
      });
      this.saved.set(this.i18n.t('settings.fleetSaved'));
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  /**
   * Ask the engine to propose fleet members from the configured providers
   * (`POST /fleet/generate`). The reply only fills the editable list and flips
   * the enable flag - nothing is persisted here, the user still presses Save
   * (`PUT /config`) like before.
   *
   * One provider with a resolvable key is enough (the engine answers 400 on an
   * empty pool); the pre-check below just avoids a pointless round-trip.
   */
  async generateFleet(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving() || this.generatingFleet()) {
      return;
    }

    this.error.set(null);
    this.saved.set(null);
    this.fleetNotice.set(null);

    if (!this.providers().some((p) => p.has_key)) {
      this.error.set(this.i18n.t('settings.fleetNeedProviders'));
      return;
    }

    this.generatingFleet.set(true);
    try {
      const res = await this.engine.generateFleet(dir, {
        minPerType: 3,
        types: ['code', 'ask', 'plan', 'debug'],
      });
      this.fleetMembers.set(res.members);
      this.fleetEnabled.set(true);
      this.saved.set(this.i18n.t('settings.fleetGenerated', { count: res.members.length }));
      if (res.fallback || res.warning) {
        const warning = this.i18n.t('settings.fleetFallbackWarning');
        this.fleetNotice.set(res.warning ? `${warning} ${res.warning}` : warning);
      }
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.generatingFleet.set(false);
    }
  }

  // --- mcp / skills --------------------------------------------------------

  async toggleMcp(server: McpStatus, enabled: boolean): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    this.error.set(null);
    this.saved.set(null);
    try {
      await this.engine.toggleMcp(dir, server.name, enabled);
      this.saved.set(
        this.i18n.t(enabled ? 'settings.mcpEnabled' : 'settings.mcpDisabled', {
          name: server.name,
        }),
      );
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    }
  }

  /** Persist one MCP server's command/args back into `config.mcp.<name>`. */
  async saveMcpServer(name: string, patch: Partial<McpServerConfig>): Promise<boolean> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return false;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      const current = this.mcpConfig()[name] ?? {};
      await this.engine.putConfig(dir, { mcp: { [name]: { ...current, ...patch } } });
      this.saved.set(this.i18n.t('settings.mcpSaved', { name }));
      await this.reload();
      return true;
    } catch (err) {
      this.error.set(this.describe(err));
      return false;
    } finally {
      this.saving.set(false);
    }
  }

  /**
   * Create one MCP server (`POST /mcp`, with the `PUT /config` fallback in
   * the engine client). Returns true on success so the tab can close its
   * dialog; the error lands in the shared banner otherwise.
   */
  async addMcpServer(name: string, server: McpServerConfig): Promise<boolean> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return false;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      await this.engine.addMcp(dir, name, server as unknown as McpServerInput, this.mcpConfig() as unknown as Record<string, unknown>);
      this.saved.set(this.i18n.t('settings.mcpAdded', { name }));
      await this.reload();
      this.selectedMcp.set(name);
      return true;
    } catch (err) {
      this.error.set(this.describe(err));
      return false;
    } finally {
      this.saving.set(false);
    }
  }

  /** Replace one MCP server definition (`PUT /mcp/{name}` + fallback). */
  async updateMcpServer(name: string, server: McpServerConfig): Promise<boolean> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return false;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      await this.engine.updateMcp(dir, name, server as unknown as McpServerInput, this.mcpConfig() as unknown as Record<string, unknown>);
      this.saved.set(this.i18n.t('settings.mcpSaved', { name }));
      await this.reload();
      return true;
    } catch (err) {
      this.error.set(this.describe(err));
      return false;
    } finally {
      this.saving.set(false);
    }
  }

  /** Remove one MCP server (`DELETE /mcp/{name}` + fallback). */
  async deleteMcpServer(name: string): Promise<boolean> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return false;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      await this.engine.deleteMcp(dir, name, this.mcpConfig() as unknown as Record<string, unknown>);
      this.saved.set(this.i18n.t('settings.mcpDeleted', { name }));
      await this.reload();
      return true;
    } catch (err) {
      this.error.set(this.describe(err));
      return false;
    } finally {
      this.saving.set(false);
    }
  }

  async toggleSkill(skill: ResolvedSkill, enabled: boolean): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    this.error.set(null);
    this.saved.set(null);
    try {
      const skills: Record<string, boolean> = {};
      for (const s of this.config()?.skills ?? []) {
        skills[s.name] = s.enabled;
      }
      skills[skill.name] = enabled;
      await this.engine.putConfig(dir, { skills });
      this.saved.set(
        this.i18n.t(enabled ? 'settings.skillEnabled' : 'settings.skillDisabled', {
          name: skill.name,
        }),
      );
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    }
  }

  // --- tools actions -------------------------------------------------------

  /**
   * `GET /tools/list` -> the per-tool rows of the Tools tab. Kept separate
   * from `GET /config` because the list depends on the instance's live tool
   * registry (MCP servers, plugins, conditional tools).
   */
  async loadTools(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.loadingTools()) {
      return;
    }
    this.loadingTools.set(true);
    this.toolsError.set(null);
    try {
      const tools = await this.engine.listTools(dir);
      this.toolConfigs.set(tools);
      if (!tools.some((t) => t.name === this.selectedTool())) {
        this.selectedTool.set(tools[0]?.name ?? null);
      }
    } catch (err) {
      this.toolsError.set(this.describe(err));
    } finally {
      this.loadingTools.set(false);
    }
  }

  /**
   * Enable/disable one tool. Like `toggleSkill`, the save is a merge: every
   * known tool keeps its current state and only the clicked one flips, so a
   * project config this tab has not seen can never be wiped by accident.
   */
  async toggleTool(name: string, enabled: boolean): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    this.toolsError.set(null);
    this.saved.set(null);
    const tools = this.toolsPatch();
    tools[name] = { ...(tools[name] ?? {}), enabled };
    try {
      await this.putTools(dir, tools);
      this.saved.set(
        this.i18n.t(enabled ? 'settings.toolsEnabled' : 'settings.toolsDisabled', { name }),
      );
    } catch (err) {
      this.toolsError.set(this.describe(err));
    }
  }

  /** Persist one tool's user-facing description (empty restores the default). */
  async saveToolDescription(name: string, description: string): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    this.toolsError.set(null);
    this.saved.set(null);
    const tools = this.toolsPatch();
    tools[name] = { ...(tools[name] ?? {}), description: description.trim() };
    try {
      await this.putTools(dir, tools);
      this.saved.set(this.i18n.t('settings.toolsSaved', { name }));
    } catch (err) {
      this.toolsError.set(this.describe(err));
    }
  }

  /** Current per-tool state as a merge patch (all flags, no descriptions). */
  private toolsPatch(): Record<string, ToolConfigPatch> {
    const patch: Record<string, ToolConfigPatch> = {};
    for (const tool of this.toolConfigs()) {
      patch[tool.name] = { enabled: tool.enabled };
    }
    return patch;
  }

  private async putTools(
    dir: string,
    tools: Record<string, ToolConfigPatch>,
  ): Promise<void> {
    const next = await this.engine.putToolsConfig(dir, tools);
    if (next.length > 0) {
      this.toolConfigs.set(next);
      if (!next.some((t) => t.name === this.selectedTool())) {
        this.selectedTool.set(next[0]?.name ?? null);
      }
    } else {
      await this.loadTools();
    }
  }

  // --- permissions ---------------------------------------------------------

  updateRule(index: number, patch: Partial<PermissionRule>): void {
    this.rules.update((list) => {
      const next = list.map((r) => ({ ...r }));
      if (next[index]) {
        next[index] = { ...next[index], ...patch };
      }
      return next;
    });
  }

  addRule(): void {
    this.rules.update((list) => [...list, { pattern: '', action: 'ask' }]);
  }

  removeRule(index: number): void {
    this.rules.update((list) => list.filter((_, i) => i !== index));
  }

  async saveRules(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      const rules = this.rules()
        .map((r) => ({ pattern: r.pattern.trim(), action: r.action }))
        .filter((r) => r.pattern.length > 0);
      await this.engine.putConfig(dir, { permission: { rules } });
      this.saved.set(this.i18n.t('settings.savedRules'));
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  async toggleYolo(enabled: boolean): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      await this.engine.putConfig(dir, { yolo: enabled });
      this.yolo.set(enabled);
      this.saved.set(this.i18n.t('settings.yoloSaved'));
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  // --- appearance ----------------------------------------------------------

  async saveRuntimes(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      await this.engine.putConfig(dir, {
        runtimes: {
          python: this.pythonPath().trim(),
          python3: this.python3Path().trim(),
          node: this.nodePath().trim(),
          php: this.phpPath().trim(),
          docker: this.dockerPath().trim(),
          git: this.gitPath().trim(),
        },
      });
      this.saved.set(this.i18n.t('settings.savedPaths'));
      this.dockerStatus.set(null);
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  async saveAppearance(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    const files = this.customCssFilesText()
      .split('\n')
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      await this.engine.putConfig(dir, {
        ui: { customCss: this.customCssText(), customCssFiles: files },
      });
      this.saved.set(this.i18n.t('settings.savedAppearance'));
      await this.customCss.sync(dir);
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  async checkDocker(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.checkingDocker()) {
      return;
    }
    this.checkingDocker.set(true);
    this.error.set(null);
    this.dockerStatus.set(null);
    try {
      this.dockerStatus.set(await this.engine.checkDocker(dir));
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.checkingDocker.set(false);
    }
  }

  /** Browse for a runtime executable with the native file picker (Tauri only). */
  async browseRuntime(
    field: 'python' | 'python3' | 'node' | 'php' | 'docker' | 'git',
  ): Promise<void> {
    const picked = await this.engine.pickFile(field);
    if (!picked) {
      return;
    }
    const targets = {
      python: this.pythonPath,
      python3: this.python3Path,
      node: this.nodePath,
      php: this.phpPath,
      docker: this.dockerPath,
      git: this.gitPath,
    };
    targets[field].set(picked);
  }

  // --- raw json ------------------------------------------------------------

  rawText(): string {
    return this.rawTab() === 'project' ? this.rawProjectText() : this.rawGlobalText();
  }

  setRawText(value: string): void {
    if (this.rawTab() === 'project') {
      this.rawProjectText.set(value);
    } else {
      this.rawGlobalText.set(value);
    }
  }

  setRawTab(tab: 'project' | 'global'): void {
    this.rawTab.set(tab);
    this.error.set(null);
    this.saved.set(null);
  }

  /** Save the active layer: the whole editor text replaces the stored scope. */
  async saveRaw(): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(this.rawText());
    } catch (err) {
      this.error.set(this.i18n.t('settings.invalidRawJson', { msg: this.describe(err) }));
      return;
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      this.error.set(this.i18n.t('settings.rawMustBeObject'));
      return;
    }
    const scope = this.rawTab();
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(null);
    try {
      await this.engine.putConfig(dir, parsed, { scope, replace: true });
      this.saved.set(this.i18n.t('settings.savedRawDb', { scope }));
      await this.reload();
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  describe(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }
}

/** Read `config.permission.rules` into a typed list (tolerant of junk). */
function readRules(permission: unknown): PermissionRule[] {
  if (!permission || typeof permission !== 'object') {
    return [];
  }
  const raw = (permission as Record<string, unknown>)['rules'];
  if (!Array.isArray(raw)) {
    return [];
  }
  const out: PermissionRule[] = [];
  for (const entry of raw) {
    if (!entry || typeof entry !== 'object') {
      continue;
    }
    const obj = entry as Record<string, unknown>;
    const pattern = typeof obj['pattern'] === 'string' ? obj['pattern'] : '';
    const action = obj['action'];
    out.push({
      pattern,
      action: action === 'allow' || action === 'deny' ? action : 'ask',
    });
  }
  return out;
}
