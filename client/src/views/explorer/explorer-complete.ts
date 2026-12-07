/**
 * Pure helpers for the Explorer editor's completion popup (Step 3 of
 * `docs/editor-completion.md`): identifier prefix at the caret, member
 * triggers, byte offset for `POST /fs/complete`, Lapce-style fuzzy ranking
 * between requests, popup placement and caret measurement in the
 * transparent `<textarea>`.
 */

import type { FsCompleteItem } from '../../core/engine.dtos';

const IDENT = /[\p{L}\p{N}_]/u;

/** Identifier that ends at `offset` (PHP keeps a leading `$`). */
export function prefixAt(text: string, offset: number, php: boolean): string {
  const end = Math.max(0, Math.min(offset, text.length));
  let start = end;
  while (start > 0) {
    const ch = text[start - 1];
    if (IDENT.test(ch) || (php && ch === '$')) {
      start -= 1;
    } else {
      break;
    }
  }
  return text.slice(start, end);
}

/** UTF-8 byte offset of a UTF-16 index (`POST /fs/complete` uses bytes). */
export function utf8Offset(text: string, index: number): number {
  return new TextEncoder().encode(text.slice(0, Math.max(0, index))).length;
}

/**
 * Can an answer requested for `(reqText, reqCaret)` still be shown now that
 * the buffer is `(curText, curCaret)`? Yes when the caret is still in the
 * same word: same word start and unchanged text before it (typing or
 * Backspace inside the word). Returns the current prefix to re-rank the
 * answer with, or `null` when the answer is stale.
 */
export function reusablePrefix(
  reqText: string,
  reqCaret: number,
  curText: string,
  curCaret: number,
  php: boolean,
): string | null {
  const start = reqCaret - prefixAt(reqText, reqCaret, php).length;
  const prefix = prefixAt(curText, curCaret, php);
  if (curCaret - prefix.length !== start) {
    return null;
  }
  if (curText !== reqText && curText.slice(0, start) !== reqText.slice(0, start)) {
    return null;
  }
  return prefix;
}

/** True for a PHP source path (variables carry a `$` in completion labels). */
export function isPhpPath(path: string | null | undefined): boolean {
  return !!path && /\.php$/i.test(path);
}

/** Member access operator right before `start` (`.`, `->`, `::`), as in the
 *  engine's `member_trigger`: opens the popup with an empty prefix. */
export function memberTriggerAt(text: string, start: number): '.' | '->' | '::' | null {
  const head = text.slice(0, Math.max(0, start));
  if (head.endsWith('->')) return '->';
  if (head.endsWith('::')) return '::';
  if (!head.endsWith('.') || head.endsWith('..')) return null;
  const before = head.slice(0, -1);
  const last = before.slice(-1);
  if (!last || !(IDENT.test(last) || ')]$'.includes(last))) return null;
  const word = /[\p{L}\p{N}_]*$/u.exec(before)?.[0] ?? '';
  return word && /^\d+$/.test(word) ? null : '.';
}

function isBoundary(prev: string, cur: string): boolean {
  const alnum = /[\p{L}\p{N}]/u;
  if (!alnum.test(prev)) return true;
  const lower = (c: string) => c !== c.toUpperCase() && c === c.toLowerCase();
  const upper = (c: string) => c !== c.toLowerCase() && c === c.toUpperCase();
  return (lower(prev) && upper(cur)) || (/\p{L}/u.test(prev) && /\p{N}/u.test(cur));
}

/** Fuzzy match result: score (higher is better) and matched UTF-16 indices
 *  into the original label. */
export interface FuzzyMatch {
  score: number;
  indices: number[];
}

/**
 * Lapce / fzf style subsequence match of `query` against `label`: the start,
 * word boundaries (`snake_case`, `camelCase`) and runs score more, gaps cost.
 * Same weights as the engine's `fuzzy_score`. A leading `$` is ignored on both
 * sides (PHP variables). `null` when `query` is not a subsequence.
 */
export function fuzzyMatch(query: string, label: string): FuzzyMatch | null {
  const q = Array.from(query.replace(/^\$/, '').toLowerCase());
  const shift = label.startsWith('$') ? 1 : 0;
  const chars = Array.from(label.slice(shift));
  const n = q.length;
  const m = chars.length;
  if (n === 0) return { score: 0, indices: [] };
  if (n > m) return null;
  const lower = chars.map((c) => c.toLowerCase());
  const bonus = (j: number) => (j === 0 ? 10 : isBoundary(chars[j - 1], chars[j]) ? 8 : 0);
  // dp[i][j]: best score with query[i] matched at label[j]; from[i][j]: previous j.
  const dp: (number | null)[][] = [];
  const from: number[][] = [];
  dp.push(lower.map((c, j) => (c === q[0] ? 16 + bonus(j) - Math.min(j, 5) : null)));
  from.push(new Array(m).fill(-1));
  for (let i = 1; i < n; i++) {
    const row: (number | null)[] = new Array(m).fill(null);
    const back: number[] = new Array(m).fill(-1);
    for (let j = 1; j < m; j++) {
      if (lower[j] !== q[i]) continue;
      for (let k = 0; k < j; k++) {
        const base = dp[i - 1][k];
        if (base === null) continue;
        const step = k + 1 === j ? 16 + Math.max(bonus(j), 6) : 16 + bonus(j) - 2 - Math.min(j - k - 1, 8);
        if (row[j] === null || base + step > (row[j] as number)) {
          row[j] = base + step;
          back[j] = k;
        }
      }
    }
    dp.push(row);
    from.push(back);
  }
  let end = -1;
  let best = -Infinity;
  dp[n - 1].forEach((s, j) => {
    if (s !== null && s > best) {
      best = s;
      end = j;
    }
  });
  if (end < 0) return null;
  const points: number[] = [];
  for (let i = n - 1, j = end; i >= 0; i--) {
    points.unshift(j);
    j = from[i][j];
  }
  // Code point positions -> UTF-16 indices in the original label.
  const offsets: number[] = [];
  let acc = shift;
  for (const c of chars) {
    offsets.push(acc);
    acc += c.length;
  }
  return { score: n === m ? best + 20 : best, indices: points.map((p) => offsets[p]) };
}

/** A completion item with the label positions matched by the current prefix. */
export interface RankedCompleteItem extends FsCompleteItem {
  hits: number[];
}

const SOURCE_RANK: Record<string, number> = { local: 0, file: 1, project: 2, keyword: 3 };

/** Fuzzy-filter and rank items for `prefix`: score, then source (local first),
 *  then shorter labels. Used to narrow the open list while typing. */
export function rankCompletions(items: FsCompleteItem[], prefix: string): RankedCompleteItem[] {
  const out: { score: number; item: RankedCompleteItem }[] = [];
  for (const item of items) {
    const m = fuzzyMatch(prefix, item.label);
    if (m) {
      out.push({ score: m.score, item: { ...item, hits: m.indices } });
    }
  }
  out.sort(
    (a, b) =>
      b.score - a.score ||
      (SOURCE_RANK[a.item.source] ?? 9) - (SOURCE_RANK[b.item.source] ?? 9) ||
      a.item.label.length - b.item.label.length ||
      a.item.label.localeCompare(b.item.label),
  );
  return out.map((o) => o.item);
}

/** Label split into runs of matched / unmatched characters for highlighting. */
export function labelSegments(label: string, hits: readonly number[]): { text: string; hit: boolean }[] {
  const set = new Set(hits);
  const out: { text: string; hit: boolean }[] = [];
  for (let i = 0; i < label.length; i++) {
    const hit = set.has(i);
    const last = out[out.length - 1];
    if (last && last.hit === hit) {
      last.text += label[i];
    } else {
      out.push({ text: label[i], hit });
    }
  }
  return out;
}

/** Short glyph shown in the coloured kind badge (Lapce / VS Code symbol icons). */
export function kindGlyph(kind: string): string {
  const map: Record<string, string> = {
    function: 'ƒ',
    class: 'C',
    interface: 'I',
    enum: 'E',
    type: 'T',
    constant: 'K',
    property: 'P',
    variable: 'v',
    parameter: 'a',
    module: 'M',
    keyword: 'k',
  };
  return map[kind] ?? 'S';
}

/** Caret position relative to the textarea's content box, plus line height. */
export interface CaretBox {
  top: number;
  left: number;
  lineHeight: number;
}

const MIRROR_PROPS = [
  'boxSizing',
  'width',
  'fontFamily',
  'fontSize',
  'fontWeight',
  'fontStyle',
  'letterSpacing',
  'lineHeight',
  'tabSize',
  'paddingTop',
  'paddingRight',
  'paddingBottom',
  'paddingLeft',
  'borderTopWidth',
  'borderLeftWidth',
] as const;

/**
 * Measure where the caret at `offset` (UTF-16 index) is drawn. A hidden
 * mirror `<div>` with the textarea's typography holds the text before the
 * caret, and a marker span reports its offset. Scroll is subtracted so the
 * result is relative to the visible area.
 */
export function caretBox(area: HTMLTextAreaElement, offset: number): CaretBox {
  const style = getComputedStyle(area);
  const mirror = document.createElement('div');
  for (const prop of MIRROR_PROPS) {
    mirror.style[prop] = style[prop];
  }
  mirror.style.position = 'absolute';
  mirror.style.top = '0';
  mirror.style.left = '-99999px';
  mirror.style.visibility = 'hidden';
  mirror.style.whiteSpace = 'pre';
  mirror.style.overflow = 'hidden';
  mirror.textContent = area.value.slice(0, offset);
  const marker = document.createElement('span');
  marker.textContent = '​';
  mirror.appendChild(marker);
  document.body.appendChild(mirror);
  const top = marker.offsetTop - area.scrollTop;
  const left = marker.offsetLeft - area.scrollLeft;
  const lineHeight = parseFloat(style.lineHeight) || 20;
  mirror.remove();
  return { top, left, lineHeight };
}

/** Popup placement inside the editor box: below the caret, or above it when
 *  there is no room, clamped horizontally to the box. */
export function popupPlacement(
  caret: CaretBox,
  box: { width: number; height: number },
  popupWidth = 320,
  popupHeight = 240,
): { left: number; top?: number; bottom?: number } {
  const left = Math.max(0, Math.min(caret.left, box.width - popupWidth));
  if (caret.top + caret.lineHeight + popupHeight > box.height && caret.top > popupHeight) {
    return { left, bottom: box.height - caret.top };
  }
  return { left, top: caret.top + caret.lineHeight };
}
