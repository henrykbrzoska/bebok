/**
 * Tool safety categories (WP-CHAT4 / F7-7).
 *
 * One directory-scoped cache of `GET /tools/safety`: every tool the engine
 * knows right now (built-ins, MCP servers' tools, plugin tools) with its
 * explicit category (`safe` / `caution` / `dangerous` / `uncategorized`).
 *
 * Two consumers:
 *  - the chat transcript, which colours the safety dots of *historical*
 *    tool parts (persisted before the engine stamped `safety`) by looking
 *    the tool name up here (`categoryOf`);
 *  - Settings > Permissions > "Tool safety", which lists, re-categorizes
 *    and resets tools (`setCategory` / `resetCategory`) and shows the
 *    uncategorized badge count.
 *
 * Categories are informational only: nothing here touches the permission
 * rules, and the engine never lets a category change an allow/ask/deny
 * verdict.
 */

import { Injectable, computed, inject, signal } from '@angular/core';

import { EngineClient } from './engine-client.service';
import { SafetyCategory, ToolSafetyEntry, ToolSafetyResponse } from './engine.dtos';

@Injectable({ providedIn: 'root' })
export class ToolSafetyStore {
  private readonly engine = inject(EngineClient);

  readonly directory = signal<string | null>(null);
  readonly entries = signal<ToolSafetyEntry[]>([]);
  readonly loading = signal(false);
  readonly saving = signal(false);
  readonly error = signal<string | null>(null);
  readonly layerOverrides = signal<{ global: Record<string, string>; project: Record<string, string> }>({
    global: {},
    project: {},
  });

  private readonly byName = computed(() => {
    const map = new Map<string, SafetyCategory>();
    for (const entry of this.entries()) {
      map.set(entry.name, entry.category);
    }
    return map;
  });

  readonly uncategorized = computed(() =>
    this.entries().filter((e) => e.category === 'uncategorized'),
  );
  readonly uncategorizedCount = computed(() => this.uncategorized().length);

  categoryOf(toolName: string): SafetyCategory | null {
    return this.byName().get(toolName) ?? null;
  }

  overrideScope(name: string): 'project' | 'global' | null {
    const layers = this.layerOverrides();
    if (name in layers.project) {
      return 'project';
    }
    if (name in layers.global) {
      return 'global';
    }
    return null;
  }

  async load(directory: string | null): Promise<void> {
    if (!directory) {
      return;
    }
    this.directory.set(directory);
    this.loading.set(true);
    this.error.set(null);
    try {
      const res = await this.engine.getToolSafety(directory);
      if (this.directory() !== directory) {
        return;
      }
      this.apply(res);
    } catch (err) {
      this.error.set(describe(err));
    } finally {
      this.loading.set(false);
    }
  }

  async ensure(directory: string | null): Promise<void> {
    if (!directory || (this.directory() === directory && this.entries().length > 0)) {
      return;
    }
    await this.load(directory);
  }

  async resync(): Promise<void> {
    const dir = this.directory();
    if (dir) {
      await this.load(dir);
    }
  }

  async setCategory(
    name: string,
    category: SafetyCategory,
    scope: 'global' | 'project' = 'global',
  ): Promise<void> {
    await this.write({ [name]: category }, scope);
  }

  async resetCategory(name: string): Promise<void> {
    const layers = this.layerOverrides();
    const patch = { [name]: null };
    if (name in layers.project) {
      await this.write(patch, 'project');
    }
    if (name in layers.global || !(name in layers.project)) {
      await this.write(patch, 'global');
    }
  }

  private async write(
    overrides: Record<string, SafetyCategory | null>,
    scope: 'global' | 'project',
  ): Promise<void> {
    const dir = this.directory();
    if (!dir || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.error.set(null);
    try {
      const res = await this.engine.putToolSafety(dir, overrides, { scope });
      this.apply(res);
    } catch (err) {
      this.error.set(describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  private apply(res: ToolSafetyResponse): void {
    this.entries.set(res.tools ?? []);
    this.layerOverrides.set({
      global: res.overrides?.global ?? {},
      project: res.overrides?.project ?? {},
    });
  }
}

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}
