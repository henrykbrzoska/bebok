/**
 * F9-11: bare `http(s)://` URL linkification, shared by the chat markdown
 * renderer (`core/markdown.ts`), the Preview panel renderer
 * (`ui/markdown-view/markdown-view.render.ts`) and the tool-output rendering
 * helper (`ui/diff-view/diff-view.ts`) - anywhere assistant/user text or a
 * tool's result can mention a plain `https://…` in prose, not already
 * wrapped in `[label](url)` markdown syntax or a backtick code span (which,
 * for a bare URL, `core/inline-classify.ts` already turns into its own `<a
 * class="ic ic-url">` chip - that anchor is the "linkified" form there and
 * must never be wrapped again).
 *
 * Safety contract: every function below takes text that is already
 * HTML-escaped (the `escapeHtml` used by each of those call sites turns `&`,
 * `<`, `>`, `"` and `'` into entities first). This module only ever wraps an
 * already-safe substring in a new `<a href="…">…</a>` - it never introduces
 * an unescaped character, and the matcher only ever recognizes a literal
 * `http://`/`https://` prefix, so a `javascript:`/`data:`/etc. URI can never
 * be produced by the bare-URL path regardless of what the source text
 * contains. `renderSchemeLink` below additionally guards the *markdown*
 * `[label](url)` link path (which does accept an arbitrary URI scheme) by
 * refusing to ever emit a `javascript:` href.
 */

/** `target="_blank"` always pairs with this - `noopener` so the new tab */
export const LINK_REL = 'noopener noreferrer';

const BARE_URL_RE = /\bhttps?:\/\/(?:[^\s&]|&(?=amp;))+/gi;

function trimTrailingPunctuation(url: string): string {
  let end = url.length;
  while (end > 0) {
    const ch = url[end - 1];
    if (ch === ')') {
      const slice = url.slice(0, end);
      const opens = (slice.match(/\(/g) ?? []).length;
      const closes = (slice.match(/\)/g) ?? []).length;
      if (closes > opens) {
        end -= 1;
        continue;
      }
      break;
    }
    if (ch === '.' || ch === ',' || ch === ';') {
      end -= 1;
      continue;
    }
    break;
  }
  return url.slice(0, end);
}

function linkifyRun(text: string): string {
  return text.replace(BARE_URL_RE, (match) => {
    const url = trimTrailingPunctuation(match);
    if (!url) {
      return match;
    }
    const trailing = match.slice(url.length);
    return `<a href="${url}" target="_blank" rel="${LINK_REL}">${url}</a>${trailing}`;
  });
}

/** Run bare-URL linkification over `html`, skipping the text already inside */
export function linkifyOutsideTags(html: string, skipTags: readonly string[] = ['a', 'code']): string {
  const skip = new Set(skipTags.map((tag) => tag.toLowerCase()));
  const segments = html.split(/(<[^>]+>)/g);
  let depth = 0;
  return segments
    .map((segment) => {
      if (segment.startsWith('<')) {
        const match = /^<\/?([a-zA-Z][\w-]*)/.exec(segment);
        const tag = match?.[1]?.toLowerCase();
        if (tag && skip.has(tag)) {
          if (segment.startsWith('</')) {
            depth = Math.max(0, depth - 1);
          } else if (!/\/>\s*$/.test(segment)) {
            depth += 1;
          }
        }
        return segment;
      }
      return depth > 0 ? segment : linkifyRun(segment);
    })
    .join('');
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

/** Escape + linkify a plain-text (non-markdown) tool result, e.g. a failed */
export function escapeAndLinkify(value: string): string {
  return linkifyRun(escapeHtml(value));
}

const RAW_BARE_URL_RE = /\bhttps?:\/\/[^\s<>"']+/gi;

const PLACEHOLDER_OPEN = '';
const PLACEHOLDER_CLOSE = '';
const PLACEHOLDER_RE = new RegExp(`${PLACEHOLDER_OPEN}L(\\d+)${PLACEHOLDER_CLOSE}`, 'g');

export interface ProtectedUrls {
  text: string;
  restore: (html: string) => string;
}

/** F9-11: protect every bare `http(s)://` URL in raw, not-yet-escaped text */
export function protectUrls(rawText: string): ProtectedUrls {
  const urls: string[] = [];
  const text = rawText.replace(RAW_BARE_URL_RE, (match) => {
    const url = trimTrailingPunctuation(match);
    if (!url) {
      return match;
    }
    const trailing = match.slice(url.length);
    const index = urls.push(url) - 1;
    return `${PLACEHOLDER_OPEN}L${index}${PLACEHOLDER_CLOSE}${trailing}`;
  });
  return {
    text,
    restore: (html: string): string =>
      html.replace(PLACEHOLDER_RE, (_, idx: string) => {
        const url = urls[Number(idx)];
        if (url === undefined) {
          return _;
        }
        const escaped = escapeHtml(url);
        return `<a href="${escaped}" target="_blank" rel="${LINK_REL}">${escaped}</a>`;
      }),
  };
}

function isDangerousHref(href: string): boolean {
  return /^\s*javascript\s*:/i.test(href);
}

/** Render one markdown `[label](href)` link once its URI-scheme-ness is */
export function renderSchemeLink(label: string, href: string, relativeClass: string, hasScheme: boolean): string {
  if (!hasScheme) {
    return `<a href="${href}" class="${relativeClass}">${label}</a>`;
  }
  if (isDangerousHref(href)) {
    return label;
  }
  return `<a href="${href}" target="_blank" rel="${LINK_REL}">${label}</a>`;
}
