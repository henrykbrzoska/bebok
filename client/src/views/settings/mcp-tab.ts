/**
 * MCP tab (WP-SETTINGS / F2-25, full form).
 *
 * Stacked server rows (status dot + name + status text + inline Enabled
 * checkbox, dimmed when disabled), a "+ Add server" dialog (name, transport,
 * command/args or URL, enabled=true by default) and a detail card for the
 * selected server: transport selector, command/URL, args as a tag list (each
 * tag is one argv entry, so quoted values with spaces survive — the old
 * space-split input mangled them), env/headers as key=value row editors, a
 * preview of the server's tools (`mcp__<server>__*` from `GET /tools/list`),
 * "Test connection" with a readable result, and Delete.
 *
 * Also covers part of known issue B11: an enabled server whose tools have not
 * been verified gets a trust note, worded like the Permissions tab's YOLO
 * warning - MCP tools run with the same reach as built-in tools.
 */

import { Component, computed, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Router } from '@angular/router';

import { EngineClient } from '../../core/engine-client.service';
import { McpStatus, McpTransport } from '../../core/engine.dtos';
import { I18nService } from '../../i18n/i18n.service';
import { McpServerConfig, SettingsStore } from './settings.store';

/** One editable key=value row (env vars / http headers). */
interface KvRow {
  key: string;
  value: string;
}

@Component({
  selector: 'app-settings-mcp',
  imports: [FormsModule],
  templateUrl: './mcp-tab.html',
  styleUrls: ['./settings-shared.css', './mcp-tab.css'],
})
export class McpTab {
  private readonly i18n = inject(I18nService);
  private readonly router = inject(Router);
  private readonly engine = inject(EngineClient);

  readonly store = inject(SettingsStore);
  readonly t = this.i18n.t.bind(this.i18n);

  // --- edit drafts for the selected server (null = untouched, use config) --

  readonly transportDraft = signal<McpTransport | null>(null);
  readonly commandDraft = signal<string | null>(null);
  readonly urlDraft = signal<string | null>(null);
  readonly argsDraft = signal<string[] | null>(null);
  readonly envDraft = signal<KvRow[] | null>(null);
  readonly headersDraft = signal<KvRow[] | null>(null);
  readonly argInput = signal('');

  readonly testing = signal(false);
  readonly testError = signal<string | null>(null);
  readonly testOk = signal<string | null>(null);
  readonly confirmingDelete = signal(false);

  // --- "+ Add server" dialog ------------------------------------------------

  readonly adding = signal(false);
  readonly newName = signal('');
  readonly newTransport = signal<McpTransport>('stdio');
  readonly newCommand = signal('');
  readonly newUrl = signal('');
  readonly newArgs = signal<string[]>([]);
  readonly newArgInput = signal('');
  readonly newEnv = signal<KvRow[]>([]);
  readonly newHeaders = signal<KvRow[]>([]);
  readonly newEnabled = signal(true);
  readonly formError = signal<string | null>(null);

  // --- "Ask the code agent" helper -----------------------------------------

  readonly agentPrompt = signal('');
  readonly agentBusy = signal(false);
  readonly agentError = signal<string | null>(null);

  /**
   * Open a new `code` session in this project and send it the user's MCP
   * request as the first prompt (e.g. "add an MCP server for …").
   * The code agent has the tools to create/edit the config entry and test
   * the connection, then reports back in chat.
   */
  async askCodeAgent(): Promise<void> {
    const message = this.agentPrompt().trim();
    if (!message || this.agentBusy()) {
      return;
    }
    const dir = this.store.directory();
    if (!dir) {
      this.agentError.set(this.t('settings.mcpAgentNoDir'));
      return;
    }
    this.agentBusy.set(true);
    this.agentError.set(null);
    try {
      const created = await this.engine.createSession(dir, 'code');
      await this.engine.prompt(created.sessionID, message);
      await this.router.navigate(['/chat', created.sessionID]);
    } catch (err) {
      this.agentError.set(err instanceof Error ? err.message : String(err));
    } finally {
      this.agentBusy.set(false);
    }
  }

  readonly servers = computed<McpStatus[]>(() => this.store.config()?.mcp ?? []);

  readonly selected = computed<McpStatus | null>(
    () => this.servers().find((s) => s.name === this.store.selectedMcp()) ?? null,
  );

  readonly selectedConfig = computed<McpServerConfig>(() => {
    const name = this.store.selectedMcp();
    return (name ? this.store.mcpConfig()[name] : null) ?? {};
  });

  /** True when at least one enabled server is not connected/verified (B11). */
  readonly hasUnverified = computed(() =>
    this.servers().some((s) => s.enabled && !s.connected),
  );

  /**
   * Tools this server contributes (`GET /tools/list` rows whose source is
   * `mcp:<server>` or whose name is `mcp__<server>__<tool>`). Empty when the
   * tool list has not loaded or the server exposes none.
   */
  readonly serverTools = computed<string[]>(() => {
    const name = this.store.selectedMcp();
    if (!name) {
      return [];
    }
    const prefix = `mcp__${name}__`;
    return this.store
      .toolConfigs()
      .filter((tool) => tool.source === `mcp:${name}` || tool.name.startsWith(prefix))
      .map((tool) => tool.name);
  });

  select(name: string): void {
    this.store.selectedMcp.set(name);
    this.resetDrafts();
  }

  private resetDrafts(): void {
    this.transportDraft.set(null);
    this.commandDraft.set(null);
    this.urlDraft.set(null);
    this.argsDraft.set(null);
    this.envDraft.set(null);
    this.headersDraft.set(null);
    this.argInput.set('');
    this.testError.set(null);
    this.testOk.set(null);
    this.confirmingDelete.set(false);
  }

  statusText(server: McpStatus): string {
    if (server.connected) {
      return this.t('settings.mcpConnected', { n: server.tool_count });
    }
    if (server.enabled && server.error) {
      return `${this.t('settings.errorPrefix')} ${server.error}`;
    }
    if (server.enabled) {
      return this.t('settings.connectingStatus');
    }
    return this.t('settings.disabled');
  }

  statusTone(server: McpStatus): string {
    if (server.connected) {
      return 'ok';
    }
    if (!server.enabled) {
      return 'idle';
    }
    return server.error ? 'err' : 'warn';
  }

  // --- selected-server field accessors (draft ?? stored config) ------------

  transport(): McpTransport {
    const draft = this.transportDraft();
    if (draft) {
      return draft;
    }
    return this.selectedConfig().transport === 'http' ? 'http' : 'stdio';
  }

  command(): string {
    return this.commandDraft() ?? (this.selectedConfig().command ?? '');
  }

  url(): string {
    return this.urlDraft() ?? (this.selectedConfig().url ?? '');
  }

  args(): string[] {
    return this.argsDraft() ?? (this.selectedConfig().args ?? []);
  }

  envRows(): KvRow[] {
    return this.envDraft() ?? toRows(this.selectedConfig().env);
  }

  headerRows(): KvRow[] {
    return this.headersDraft() ?? toRows(this.selectedConfig().headers);
  }

  setTransport(value: McpTransport): void {
    this.transportDraft.set(value);
    this.testOk.set(null);
    this.testError.set(null);
  }

  setCommand(value: string): void {
    this.commandDraft.set(value);
  }

  setUrl(value: string): void {
    this.urlDraft.set(value);
  }

  // --- args tag editor -------------------------------------------------------

  addArg(): void {
    const value = this.argInput().trim();
    if (!value) {
      return;
    }
    this.argsDraft.set([...this.args(), value]);
    this.argInput.set('');
  }

  removeArg(index: number): void {
    this.argsDraft.set(this.args().filter((_, i) => i !== index));
  }

  onArgKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter' || event.key === ',') {
      event.preventDefault();
      this.addArg();
    }
  }

  // --- key=value row editors -------------------------------------------------

  setEnvRow(index: number, field: 'key' | 'value', value: string): void {
    this.envDraft.set(patchRow(this.envRows(), index, field, value));
  }

  addEnvRow(): void {
    this.envDraft.set([...this.envRows(), { key: '', value: '' }]);
  }

  removeEnvRow(index: number): void {
    this.envDraft.set(this.envRows().filter((_, i) => i !== index));
  }

  setHeaderRow(index: number, field: 'key' | 'value', value: string): void {
    this.headersDraft.set(patchRow(this.headerRows(), index, field, value));
  }

  addHeaderRow(): void {
    this.headersDraft.set([...this.headerRows(), { key: '', value: '' }]);
  }

  removeHeaderRow(index: number): void {
    this.headersDraft.set(this.headerRows().filter((_, i) => i !== index));
  }

  // --- save / test / delete --------------------------------------------------

  /** Build the config entry for the selected server from the drafts. */
  private buildConfig(): McpServerConfig {
    const current = this.selectedConfig();
    if (this.transport() === 'http') {
      return {
        ...current,
        transport: 'http',
        url: this.url().trim(),
        headers: fromRows(this.headerRows()),
        enabled: current.enabled ?? true,
      };
    }
    return {
      ...current,
      transport: 'stdio',
      command: this.command().trim(),
      args: this.args(),
      env: fromRows(this.envRows()),
      enabled: current.enabled ?? true,
    };
  }

  private isDirty(): boolean {
    return (
      this.transportDraft() !== null ||
      this.commandDraft() !== null ||
      this.urlDraft() !== null ||
      this.argsDraft() !== null ||
      this.envDraft() !== null ||
      this.headersDraft() !== null
    );
  }

  async save(): Promise<void> {
    const server = this.selected();
    if (!server) {
      return;
    }
    if (await this.store.updateMcpServer(server.name, this.buildConfig())) {
      this.resetDrafts();
    }
  }

  /**
   * "Test connection": save pending edits, re-enable the server (the engine
   * drops and rebuilds the connection), refresh the tool list, then report
   * the outcome in plain words — connected with a tool count, or the
   * server's own error text.
   */
  async test(): Promise<void> {
    const server = this.selected();
    if (!server || this.testing()) {
      return;
    }
    this.testing.set(true);
    this.testError.set(null);
    this.testOk.set(null);
    try {
      if (this.isDirty()) {
        const saved = await this.store.updateMcpServer(server.name, this.buildConfig());
        if (!saved) {
          this.testError.set(this.store.error() ?? this.t('settings.mcpTestSaveFailed'));
          return;
        }
        this.resetDrafts();
      }
      await this.store.toggleMcp(server, true);
      await this.store.loadTools();
      const fresh =
        this.servers().find((s) => s.name === server.name) ?? null;
      if (fresh?.connected) {
        this.testOk.set(
          this.t('settings.mcpTestOk', { name: server.name, n: fresh.tool_count }),
        );
      } else if (fresh?.error) {
        this.testError.set(
          this.t('settings.mcpTestFailed', { name: server.name, error: fresh.error }),
        );
      } else if (this.store.error()) {
        this.testError.set(this.store.error());
      } else {
        this.testError.set(this.t('settings.mcpTestFailed', { name: server.name, error: '—' }));
      }
    } finally {
      this.testing.set(false);
    }
  }

  async deleteSelected(): Promise<void> {
    const server = this.selected();
    if (!server) {
      return;
    }
    if (await this.store.deleteMcpServer(server.name)) {
      this.resetDrafts();
    }
  }

  // --- "+ Add server" dialog -------------------------------------------------

  showAdd(): void {
    this.adding.set(true);
    this.formError.set(null);
    this.newName.set('');
    this.newTransport.set('stdio');
    this.newCommand.set('');
    this.newUrl.set('');
    this.newArgs.set([]);
    this.newArgInput.set('');
    this.newEnv.set([]);
    this.newHeaders.set([]);
    this.newEnabled.set(true);
  }

  addNewArg(): void {
    const value = this.newArgInput().trim();
    if (!value) {
      return;
    }
    this.newArgs.update((list) => [...list, value]);
    this.newArgInput.set('');
  }

  removeNewArg(index: number): void {
    this.newArgs.update((list) => list.filter((_, i) => i !== index));
  }

  onNewArgKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter' || event.key === ',') {
      event.preventDefault();
      this.addNewArg();
    }
  }

  setNewEnvRow(index: number, field: 'key' | 'value', value: string): void {
    this.newEnv.update((rows) => patchRow(rows, index, field, value));
  }

  addNewEnvRow(): void {
    this.newEnv.update((rows) => [...rows, { key: '', value: '' }]);
  }

  removeNewEnvRow(index: number): void {
    this.newEnv.update((rows) => rows.filter((_, i) => i !== index));
  }

  setNewHeaderRow(index: number, field: 'key' | 'value', value: string): void {
    this.newHeaders.update((rows) => patchRow(rows, index, field, value));
  }

  addNewHeaderRow(): void {
    this.newHeaders.update((rows) => [...rows, { key: '', value: '' }]);
  }

  removeNewHeaderRow(index: number): void {
    this.newHeaders.update((rows) => rows.filter((_, i) => i !== index));
  }

  async addServer(): Promise<void> {
    const name = this.newName().trim();
    if (!name) {
      this.formError.set(this.t('settings.mcpNeedName'));
      return;
    }
    if (this.servers().some((s) => s.name.toLowerCase() === name.toLowerCase())) {
      this.formError.set(this.t('settings.mcpDuplicateName', { name }));
      return;
    }
    const transport = this.newTransport();
    if (transport === 'stdio' && !this.newCommand().trim()) {
      this.formError.set(this.t('settings.mcpNeedCommand'));
      return;
    }
    if (transport === 'http' && !this.newUrl().trim()) {
      this.formError.set(this.t('settings.mcpNeedUrl'));
      return;
    }
    this.formError.set(null);
    const server: McpServerConfig =
      transport === 'http'
        ? {
            transport,
            url: this.newUrl().trim(),
            headers: fromRows(this.newHeaders()),
            enabled: this.newEnabled(),
          }
        : {
            transport,
            command: this.newCommand().trim(),
            args: this.newArgs(),
            env: fromRows(this.newEnv()),
            enabled: this.newEnabled(),
          };
    if (await this.store.addMcpServer(name, server)) {
      this.adding.set(false);
      this.resetDrafts();
    }
  }
}

/** Stored string map -> editable rows (stable key order). */
function toRows(map: Record<string, string> | undefined): KvRow[] {
  if (!map) {
    return [];
  }
  return Object.keys(map)
    .sort()
    .map((key) => ({ key, value: map[key] ?? '' }));
}

/** Editable rows -> string map (blank keys dropped, later rows win). */
function fromRows(rows: KvRow[]): Record<string, string> {
  const out: Record<string, string> = {};
  for (const row of rows) {
    const key = row.key.trim();
    if (key) {
      out[key] = row.value;
    }
  }
  return out;
}

function patchRow(rows: KvRow[], index: number, field: 'key' | 'value', value: string): KvRow[] {
  return rows.map((row, i) => (i === index ? { ...row, [field]: value } : row));
}
