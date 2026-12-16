
import { ProviderSpec } from './engine.dtos';

const KEYLESS_PROVIDERS: ReadonlySet<string> = new Set(['ollama']);

/** True when the provider can serve requests: a CLI provider (keyless by */
export function providerUsable(provider: ProviderSpec): boolean {
  if (provider.kind === 'cli') {
    return true;
  }
  return !!provider.has_key || KEYLESS_PROVIDERS.has(provider.name.trim().toLowerCase());
}

/** Flat list of selectable `provider/model` ids: only usable providers, only */
export function selectableModels(providers: ProviderSpec[] | null | undefined): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const provider of providers ?? []) {
    if (!providerUsable(provider)) {
      continue;
    }
    const name = provider.name.trim();
    for (const model of provider.models ?? []) {
      const trimmed = model.trim();
      if (!trimmed || !name) {
        continue;
      }
      const id = `${name}/${trimmed}`;
      if (seen.has(id)) {
        continue;
      }
      seen.add(id);
      out.push(id);
    }
  }
  return out;
}
