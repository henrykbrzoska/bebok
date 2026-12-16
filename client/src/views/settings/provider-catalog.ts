
import { Injectable, inject, signal } from '@angular/core';

import { authFetch } from '../../core/auth.interceptor';
import { EngineClient } from '../../core/engine-client.service';
import { ProviderKind, ProviderSpec } from '../../core/engine.dtos';

/** Input type of a catalog-declared extra field. */
export type ProviderFieldType = 'text' | 'password' | 'url' | 'number' | 'bool';

/** One provider-specific configuration field (lands in `ProviderSpec.extra`). */
export interface ProviderExtraField {
  key: string;
  label: string;
  type: ProviderFieldType;
  required: boolean;
  placeholder?: string | null;
}

/** `GET /providers/catalog` entry (engine `ProviderUiSpec`, camelCase). */
export interface ProviderUiSpec {
  id: string;
  label: string;
  kind: ProviderKind;
  auth: 'bearer' | 'x-api-key' | 'none' | 'github-oauth';
  envVar: string;
  baseUrlDefault: string;
  extraFields: ProviderExtraField[];
  isDefault?: boolean;
}

/** A provider row as edited in the GUI: the engine's `ProviderSpec`, whose */
export type ProviderDraft = ProviderSpec;

/** Built-in provider ids, used as the offline fallback for F3-5 when the */
export const BUILTIN_PROVIDER_IDS: readonly string[] = [
  'openai',
  'anthropic',
  'xai',
  'deepseek',
  'google',
  'mistralai',
  'groq',
  'qwen',
  'openrouter',
  'opencode',
  'ollama',
  'copilot',
];

/** Providers present on a fresh install (offline fallback). Mirrors */
export const DEFAULT_PROVIDER_IDS: readonly string[] = ['openrouter', 'opencode'];

@Injectable({ providedIn: 'root' })
export class ProviderCatalog {
  private readonly engine = inject(EngineClient);

  readonly entries = signal<ProviderUiSpec[]>([]);
  readonly loaded = signal(false);

  private inFlight: Promise<void> | null = null;

  load(): Promise<void> {
    if (this.inFlight) {
      return this.inFlight;
    }
    this.inFlight = this.fetchCatalog().finally(() => {
      this.loaded.set(true);
    });
    return this.inFlight;
  }

  find(id: string): ProviderUiSpec | null {
    return this.entries().find((e) => e.id === id) ?? null;
  }

  isBuiltin(id: string): boolean {
    if (this.entries().length > 0) {
      return this.entries().some((e) => e.id === id);
    }
    return BUILTIN_PROVIDER_IDS.includes(id);
  }

  isDefault(id: string): boolean {
    const entry = this.find(id);
    if (entry && entry.isDefault !== undefined) {
      return entry.isDefault;
    }
    return DEFAULT_PROVIDER_IDS.includes(id);
  }

  templatesExcept(present: readonly string[]): ProviderUiSpec[] {
    return this.entries().filter((e) => !present.includes(e.id));
  }

  allowedKinds(id: string): ProviderKind[] {
    const entry = this.find(id);
    if (entry) {
      return [entry.kind];
    }
    if (this.entries().length === 0 && BUILTIN_PROVIDER_IDS.includes(id)) {
      return ['openai', 'anthropic'];
    }
    return ['openai', 'anthropic'];
  }

  extraFields(id: string): ProviderExtraField[] {
    return this.find(id)?.extraFields ?? [];
  }

  needsApiKey(id: string): boolean {
    const entry = this.find(id);
    return entry ? entry.auth !== 'none' && entry.auth !== 'github-oauth' : true;
  }

  needsOAuthLogin(id: string): boolean {
    const entry = this.find(id);
    if (entry) {
      return entry.auth === 'github-oauth';
    }
    return id === 'copilot';
  }

  private async fetchCatalog(): Promise<void> {
    const conn = this.engine.connection();
    if (!conn) {
      return;
    }
    try {
      const res = await authFetch(`${conn.baseUrl}/providers/catalog`);
      if (!res.ok) {
        return;
      }
      const body = (await res.json()) as { providers?: ProviderUiSpec[] };
      if (Array.isArray(body?.providers)) {
        this.entries.set(body.providers);
      }
    } catch {
    }
  }
}
