/**
 * Provider catalog client (WP-SETTINGS / F2-23, consumes WP-LLM's F3-1).
 *
 * `GET /providers/catalog` describes the *shape* of every built-in provider's
 * configuration - label, wire protocol, credential style, environment
 * variable, default base URL and the provider-specific extra fields. The
 * Providers tab renders its form from this instead of hard-coding one flat
 * `kind/endpoint/api_key` row per provider; in particular it hides the API-key
 * field entirely when `auth` is `none` (Ollama).
 *
 * The endpoint is read with `authFetch` directly rather than through
 * `EngineClient`, because `core/` is owned by another package in this wave
 * (see the report: a `providerCatalog()` method there would be the natural
 * home once core is editable again).
 */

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
}

/**
 * A provider row as edited in the GUI: the engine's `ProviderSpec`, whose
 * `extra` map (WP-LLM F3-2) carries the provider-specific fields - catalog
 * fields for HTTP providers, `backend`/`mode`/`allow_write`/… for CLI ones.
 */
export type ProviderDraft = ProviderSpec;

/**
 * Built-in provider ids, used as the offline fallback for F3-5 when the
 * catalog endpoint is unavailable (old engine). Mirrors
 * `bebok_llm::spec::builtin_provider_specs()`.
 */
export const BUILTIN_PROVIDER_IDS: readonly string[] = [
  'zai',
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

@Injectable({ providedIn: 'root' })
export class ProviderCatalog {
  private readonly engine = inject(EngineClient);

  /** Catalog entries, empty until `load()` succeeds. */
  readonly entries = signal<ProviderUiSpec[]>([]);
  /** True once a load attempt finished (successfully or not). */
  readonly loaded = signal(false);

  private inFlight: Promise<void> | null = null;

  /** Fetch the catalog once per session; failures degrade to the fallback. */
  load(): Promise<void> {
    if (this.inFlight) {
      return this.inFlight;
    }
    this.inFlight = this.fetchCatalog().finally(() => {
      this.loaded.set(true);
    });
    return this.inFlight;
  }

  /** Catalog entry for a provider id, or null for a genuinely custom one. */
  find(id: string): ProviderUiSpec | null {
    return this.entries().find((e) => e.id === id) ?? null;
  }

  /**
   * True for providers that come from the engine's built-in registry. Their
   * `kind` is fixed by the engine, so the GUI must not let it be switched
   * (F3-5). Falls back to the static id list when the catalog is unavailable.
   */
  isBuiltin(id: string): boolean {
    if (this.entries().length > 0) {
      return this.entries().some((e) => e.id === id);
    }
    return BUILTIN_PROVIDER_IDS.includes(id);
  }

  /** Allowed `kind` values for a provider: one fixed value for built-ins. */
  allowedKinds(id: string): ProviderKind[] {
    const entry = this.find(id);
    if (entry) {
      return [entry.kind];
    }
    if (this.entries().length === 0 && BUILTIN_PROVIDER_IDS.includes(id)) {
      // No catalog: we know it is built-in but not which kind - keep whatever
      // the config says by offering both, the select is disabled anyway.
      return ['openai', 'anthropic'];
    }
    // Custom providers stay HTTP-only here: a CLI provider is created through
    // the "CLI agents" card, which knows the backend id and its options.
    return ['openai', 'anthropic'];
  }

  /** Extra fields declared for a provider (empty for custom ones). */
  extraFields(id: string): ProviderExtraField[] {
    return this.find(id)?.extraFields ?? [];
  }

  /** True when the provider needs no credential at all (`auth: "none"`). */
  needsApiKey(id: string): boolean {
    const entry = this.find(id);
    return entry ? entry.auth !== 'none' && entry.auth !== 'github-oauth' : true;
  }

  /**
   * True when the provider authenticates through the GitHub web OAuth flow
   * (`auth: "github-oauth"`, e.g. the `copilot` provider) instead of an API
   * key: the settings form shows a "Log in with GitHub" button, not a key
   * field. Falls back to the static id list when the catalog is unavailable.
   */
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
      /* old engine or offline: the static fallback above covers F3-5 */
    }
  }
}
