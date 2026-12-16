
import { FindOptions } from '../../core/find.store';

/** Default upper bound of matches collected for one scan. */
export const DEFAULT_MATCH_CAP = 500;

export interface FindRange {
  start: number;
  length: number;
}

export interface FindAllResult {
  ranges: FindRange[];
  limited: boolean;
}

/** `buildFindRegex` result: either a matcher or a "bad regex" marker. */
export type FindRegexResult = { regex: RegExp } | { error: 'regex' };

/** Quote regex metacharacters so a literal query matches literally. */
export function escapeRegExp(query: string): string {
  return query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** Turn a query into a global `RegExp`. */
export function buildFindRegex(query: string, options: FindOptions): FindRegexResult {
  const { matchCase, wholeWord, useRegex } = options;
  let source = useRegex ? query : escapeRegExp(query);
  if (wholeWord && source.length > 0) {
    source = `\\b(?:${source})\\b`;
  }
  const flags = matchCase ? 'g' : 'gi';
  try {
    return { regex: new RegExp(source, flags) };
  } catch {
    return { error: 'regex' };
  }
}

/** Collect up to `cap` match ranges of `regex` in `text`. */
export function findAll(
  text: string,
  regex: RegExp,
  cap: number = DEFAULT_MATCH_CAP,
): FindAllResult {
  const ranges: FindRange[] = [];
  if (!text || !regex || regex.source.length === 0 || regex.source === '(?:)') {
    return { ranges, limited: false };
  }
  const limit = Number.isFinite(cap) ? Math.max(0, Math.floor(cap)) : DEFAULT_MATCH_CAP;
  const flags = `${regex.flags.replace(/[gy]/g, '')}g`;
  const matcher = new RegExp(regex.source, flags);

  let limited = false;
  let match: RegExpExecArray | null = matcher.exec(text);
  while (match !== null) {
    if (ranges.length >= limit) {
      limited = true;
      break;
    }
    ranges.push({ start: match.index, length: match[0].length });
    if (match[0].length === 0) {
      matcher.lastIndex += 1;
    }
    match = matcher.exec(text);
  }
  return { ranges, limited };
}
