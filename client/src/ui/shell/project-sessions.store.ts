
import { Injectable, effect, inject, signal, untracked } from '@angular/core';

import { EngineClient } from '../../core/engine-client.service';
import { EventsStore } from '../../core/events.store';
import { AgentInfo, SessionMeta } from '../../core/engine.dtos';

@Injectable({ providedIn: 'root' })
export class ProjectSessionsStore {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);

  /**
   * Project picked by the user in this run; `null` until then. Deliberately not
   * seeded from the remembered last directory: sessions load only on a pick.
   */
  readonly directory = signal<string | null>(null);
  readonly sessions = signal<SessionMeta[]>([]);
  readonly agents = signal<AgentInfo[]>([]);
  readonly loading = signal(false);
  readonly error = signal<string | null>(null);

  private lastLoaded: string | null = null;
  private refreshVersion = 0;

  constructor() {
    this.events.onEvent((event) => {
      if (event.type.startsWith('session.')) {
        void this.refresh();
      }
    });
    effect(() => {
      void this.events.reconnectVersion();
      const dir = untracked(() => this.directory());
      if (dir) {
        void this.refresh();
      }
    });
  }

  async select(directory: string | null, force = false): Promise<void> {
    if (!force && directory === this.directory() && this.lastLoaded === directory) {
      return;
    }
    const changedDirectory = directory !== this.directory();
    if (changedDirectory) {
      this.refreshVersion += 1;
      this.sessions.set([]);
      this.agents.set([]);
      this.lastLoaded = null;
      this.loading.set(false);
      this.error.set(null);
    }
    this.directory.set(directory);
    if (directory) {
      this.engine.saveDirectory(directory);
      if (changedDirectory) {
        void this.refreshCodeIndex(directory);
      }
    } else {
      this.sessions.set([]);
      this.agents.set([]);
    }
    await this.refresh();
  }

  private async refreshCodeIndex(directory: string): Promise<void> {
    try {
      await this.engine.connect();
      await Promise.all([
        this.engine.getIndexStatus(directory),
        this.rebindProjectPlugins(directory),
      ]);
    } catch (err) {
      console.warn(`[project] code index refresh failed for ${directory}`, err);
    }
  }

  private async rebindProjectPlugins(directory: string): Promise<void> {
    let declared;
    try {
      declared = (await this.engine.listPlugins(directory)).declared ?? [];
    } catch (err) {
      console.warn(`[project] plugin list failed for ${directory}`, err);
      return;
    }
    for (const plugin of declared) {
      if (!plugin.enabled) {
        continue;
      }
      try {
        await this.engine.togglePlugin(directory, plugin.name, false);
        await this.engine.togglePlugin(directory, plugin.name, true);
        console.info(`[project] rebound plugin ${plugin.name} for ${directory}`);
      } catch (err) {
        console.warn(`[project] rebind failed for plugin ${plugin.name}`, err);
      }
    }
  }

  async refresh(): Promise<void> {
    const dir = this.directory();
    if (!dir || !this.engine.connected()) {
      return;
    }
    const version = ++this.refreshVersion;
    this.loading.set(true);
    this.error.set(null);
    try {
      const [sessions, agents] = await Promise.all([
        this.engine.listSessions(dir),
        this.engine.listAgents(dir),
      ]);
      if (version !== this.refreshVersion || dir !== this.directory()) {
        return;
      }
      this.sessions.set(sessions);
      this.agents.set(agents);
      this.lastLoaded = dir;
    } catch (err) {
      if (version !== this.refreshVersion || dir !== this.directory()) {
        return;
      }
      this.error.set(err instanceof Error ? err.message : String(err));
    } finally {
      if (version === this.refreshVersion && dir === this.directory()) {
        this.loading.set(false);
      }
    }
  }

  forget(sessionId: string): void {
    this.sessions.update((list) => list.filter((s) => s.id !== sessionId));
  }
}
