
import { AgentInfo, SessionMeta } from '../../core/engine.dtos';

export interface EffectiveModel {
  id: string;
  provider: string;
  model: string;
}

export const NO_MODEL: EffectiveModel = { id: '', provider: '', model: '' };

/** Split `provider/model` into its halves; `provider` is `''` without a slash. */
export function splitModelId(id: string): EffectiveModel {
  const trimmed = id.trim();
  if (!trimmed) {
    return NO_MODEL;
  }
  const slash = trimmed.indexOf('/');
  if (slash <= 0) {
    return { id: trimmed, provider: '', model: trimmed };
  }
  return { id: trimmed, provider: trimmed.slice(0, slash), model: trimmed.slice(slash + 1) };
}

function isPlaceholder(value: string | null | undefined): boolean {
  const v = (value ?? '').trim().toLowerCase();
  return !v || v === 'default' || v === '(default)';
}

export function resolveEffectiveModel(
  selected: string | null | undefined,
  meta: Pick<SessionMeta, 'agent' | 'model' | 'effective_model' | 'effective_provider'> | null | undefined,
  agents: readonly AgentInfo[] | null | undefined,
  configDefault: string | null | undefined,
): EffectiveModel {
  if (!isPlaceholder(selected)) {
    return splitModelId(selected!);
  }
  if (meta && !isPlaceholder(meta.effective_model)) {
    const split = splitModelId(meta.effective_model!);
    return split.provider || !meta.effective_provider
      ? split
      : { ...split, provider: meta.effective_provider };
  }
  if (meta && !isPlaceholder(meta.model)) {
    return splitModelId(meta.model!);
  }
  const preset = meta ? agents?.find((a) => a.name === meta.agent) : undefined;
  if (preset && !isPlaceholder(preset.model)) {
    return splitModelId(preset.model!);
  }
  if (!isPlaceholder(configDefault)) {
    return splitModelId(configDefault!);
  }
  return NO_MODEL;
}
