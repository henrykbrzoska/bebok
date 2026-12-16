
import { Component, effect, inject, signal } from '@angular/core';

import { EngineClient } from '../../core/engine-client.service';
import { I18nService } from '../../i18n/i18n.service';
import { ToastStore } from '../../ui/toast/toast.store';
import { SettingsStore } from './settings.store';

@Component({
  selector: 'app-code-features-card',
  imports: [],
  templateUrl: './code-features-card.html',
  styleUrls: ['./settings-shared.css', './code-features-card.css'],
})
export class CodeFeaturesCard {
  private readonly i18n = inject(I18nService);
  private readonly engine = inject(EngineClient);
  private readonly toasts = inject(ToastStore);

  readonly store = inject(SettingsStore);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly codeIndexEnabled = signal(true);

  readonly codeMapEnabled = signal(false);
  readonly codeMapRegenerating = signal(false);
  readonly codeMapEntries = signal<number | null>(null);

  readonly codeGraphEnabled = signal(false);
  readonly codeGraphRegenerating = signal(false);
  readonly codeGraphModules = signal<number | null>(null);
  readonly codeGraphEdges = signal<number | null>(null);

  readonly astSearchEnabled = signal(false);

  readonly sshEnabled = signal(true);

  readonly saving = signal(false);

  constructor() {
    effect(() => {
      const cfg = this.store.config()?.config;
      if (!cfg) {
        return;
      }
      this.codeIndexEnabled.set(cfg.code_index?.enabled !== false);
      this.codeMapEnabled.set(!!cfg.code_map?.enabled);
      this.codeGraphEnabled.set(!!cfg.code_graph?.enabled);
      this.astSearchEnabled.set(!!cfg.ast_search?.enabled);
      this.sshEnabled.set(cfg.ssh?.enabled !== false);
    });
  }

  async toggleCodeIndex(enabled: boolean): Promise<void> {
    await this.saveEnabled('code_index', enabled);
  }

  async toggleCodeMap(enabled: boolean): Promise<void> {
    await this.saveEnabled('code_map', enabled);
    if (enabled) {
      await this.refreshCodeMapInfo();
    }
  }

  async toggleCodeGraph(enabled: boolean): Promise<void> {
    await this.saveEnabled('code_graph', enabled);
    if (enabled) {
      await this.refreshCodeGraphInfo();
    }
  }

  async toggleAstSearch(enabled: boolean): Promise<void> {
    await this.saveEnabled('ast_search', enabled);
  }

  async toggleSsh(enabled: boolean): Promise<void> {
    await this.saveEnabled('ssh', enabled);
  }

  async regenerateCodeMap(): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.codeMapRegenerating()) {
      return;
    }
    this.codeMapRegenerating.set(true);
    try {
      await this.engine.regenerateCodeMap(dir);
      await this.refreshCodeMapInfo();
      this.toasts.show(this.t('settings.codeMapRegenerated'), { kind: 'success' });
    } catch (err) {
      this.store.error.set(this.t('settings.codeFeaturesError', { msg: describe(err) }));
    } finally {
      this.codeMapRegenerating.set(false);
    }
  }

  async regenerateCodeGraph(): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.codeGraphRegenerating()) {
      return;
    }
    this.codeGraphRegenerating.set(true);
    try {
      await this.engine.regenerateCodeGraph(dir);
      await this.refreshCodeGraphInfo();
      this.toasts.show(this.t('settings.codeGraphRegenerated'), { kind: 'success' });
    } catch (err) {
      this.store.error.set(this.t('settings.codeFeaturesError', { msg: describe(err) }));
    } finally {
      this.codeGraphRegenerating.set(false);
    }
  }

  private async saveEnabled(
    section: 'code_index' | 'code_map' | 'code_graph' | 'ast_search' | 'ssh',
    enabled: boolean,
  ): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.store.error.set(null);
    this.store.saved.set(null);
    try {
      const cfg = await this.engine.putConfig(dir, { [section]: { enabled } });
      this.store.applyConfig(cfg);
    } catch (err) {
      this.store.error.set(this.t('settings.codeFeaturesError', { msg: describe(err) }));
    } finally {
      this.saving.set(false);
    }
  }

  private async refreshCodeMapInfo(): Promise<void> {
    const dir = this.store.directory();
    if (!dir) {
      return;
    }
    try {
      const res = await this.engine.getCodeMap(dir);
      const map = res.map as { entries?: unknown } | null | undefined;
      const entries = Array.isArray(map?.entries) ? (map?.entries as unknown[]).length : null;
      this.codeMapEntries.set(entries);
    } catch {
      this.codeMapEntries.set(null);
    }
  }

  private async refreshCodeGraphInfo(): Promise<void> {
    const dir = this.store.directory();
    if (!dir) {
      return;
    }
    try {
      const res = await this.engine.getCodeGraph(dir);
      const graph = res.graph as { modules?: unknown[]; edges?: unknown[] } | null | undefined;
      this.codeGraphModules.set(Array.isArray(graph?.modules) ? graph.modules.length : null);
      this.codeGraphEdges.set(Array.isArray(graph?.edges) ? graph.edges.length : null);
    } catch {
      this.codeGraphModules.set(null);
      this.codeGraphEdges.set(null);
    }
  }
}

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}
