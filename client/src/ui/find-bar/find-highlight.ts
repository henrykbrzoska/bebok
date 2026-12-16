
import { FindRange } from './find-matches';

/** Class carried by the fallback `<mark>` elements. */
export const FIND_HIT_CLASS = 'find-hit';

/** Add this to `.find-hit` to style the match the bar is currently on. */
export const FIND_HIT_ACTIVE_CLASS = 'find-hit-active';

/** True when the browser can highlight arbitrary ranges without DOM surgery. */
export function supportsHighlightApi(): boolean {
  try {
    const css = (globalThis as { CSS?: { highlights?: unknown } }).CSS;
    const highlight = (globalThis as { Highlight?: unknown }).Highlight;
    return !!css && typeof highlight === 'function' && typeof css.highlights !== 'undefined';
  } catch {
    return false;
  }
}

/** Wrap `[start, start+length)` of `textNode` in a `<mark class="find-hit">`. */
export function wrapRangeWithMark(textNode: Text, start: number, length: number): void {
  if (!textNode || textNode.nodeType !== Node.TEXT_NODE) {
    return;
  }
  if (!Number.isFinite(start) || !Number.isFinite(length) || length <= 0 || start < 0) {
    return;
  }
  const content = textNode.data;
  const from = Math.floor(start);
  const size = Math.floor(length);
  if (from + size > content.length) {
    return;
  }
  const parent = textNode.parentNode;
  if (!parent) {
    return;
  }
  let target = textNode;
  if (from > 0) {
    target = target.splitText(from);
  }
  if (size < target.data.length) {
    target.splitText(size);
  }
  const doc = target.ownerDocument ?? (globalThis.document as Document | undefined);
  if (!doc) {
    return;
  }
  const mark = doc.createElement('mark');
  mark.className = FIND_HIT_CLASS;
  parent.replaceChild(mark, target);
  mark.appendChild(target);
}

/** Replace every `mark.find-hit` under `root` with its text and merge the */
export function unwrapMarks(root: HTMLElement): void {
  if (!root || typeof root.querySelectorAll !== 'function') {
    return;
  }
  const marks = Array.from(root.querySelectorAll(`mark.${FIND_HIT_CLASS}`));
  if (typeof root.classList?.contains === 'function' && root.classList.contains(FIND_HIT_CLASS)) {
    marks.unshift(root);
  }
  for (const mark of marks) {
    const parent = mark.parentNode;
    if (!parent) {
      continue;
    }
    while (mark.firstChild) {
      parent.insertBefore(mark.firstChild, mark);
    }
    parent.removeChild(mark);
  }
  if (typeof root.normalize === 'function') {
    root.normalize();
  }
}

/** Convenience: wrap every range of a single text node. */
export function wrapRangesWithMarks(textNode: Text, ranges: readonly FindRange[]): void {
  for (let i = ranges.length - 1; i >= 0; i--) {
    const range = ranges[i];
    if (!range) {
      continue;
    }
    wrapRangeWithMark(textNode, range.start, range.length);
  }
}
