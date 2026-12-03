/**
 * Minimal, dependency-free markdown renderer for assistant text parts.
 *
 * The input is first HTML-escaped, then structural markup is applied from the
 * escaped text. Raw HTML is never passed through, so this stays safe to inject
 * with `[innerHTML]`. Scope is intentionally small (M3): paragraphs, fenced
 * code blocks, headings, inline code/bold/links and simple lists.
 *
 * F7-4: fenced code blocks are additionally run through
 * `ui/code-highlight` for syntax highlighting (language resolved from the
 * fence hint). That module escapes/tokenizes safely on its own, so this file
 * still never binds raw text.
 *
 * F8-3: inline (single-backtick) code spans are further classified by
 * `core/inline-classify.ts` so a file path, a shell command, an HTTP route,
 * etc. each get a distinct chip instead of one generic gray one. That
 * module only ever wraps the already-escaped span text, so it introduces
 * no new way for raw model text to reach the DOM.
 *
 * F9-11: a bare `http(s)://` URL mentioned in plain prose (not already part
 * of `[label](url)` syntax or a backtick span) is linkified too, via
 * `core/linkify.ts` - shared with the Preview panel renderer
 * (`markdown-view.render.ts`) and the tool-output rendering helper
 * (`diff-view.ts`).
 */

import { hasKnownFileExtension, renderClassifiedInlineCode } from './inline-classify';
import { matchLineRefAfter, matchLineRefBefore, splitLineRef, withLineRef } from './line-ref';
import { highlightBlockHtml } from '../ui/code-highlight/code-highlight';
import { linkifyOutsideTags, renderSchemeLink } from './linkify';

interface Block {
  kind: 'code' | 'md';
  lang?: string;
  code?: string;
  text?: string;
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

/** Tokenize into fenced code blocks and plain text blocks. */
function tokenize(text: string): Block[] {
  const lines = text.split('\n');
  const out: Block[] = [];
  let md: string[] = [];

  const flush = (): void => {
    if (md.length > 0) {
      out.push({ kind: 'md', text: md.join('\n') });
      md = [];
    }
  };

  let i = 0;
  while (i < lines.length) {
    const fence = /^```([\w+-]*)\s*$/.exec(lines[i]);
    if (fence) {
      flush();
      const lang = fence[1] ?? '';
      const code: string[] = [];
      i += 1;
      while (i < lines.length && !/^```\s*$/.test(lines[i])) {
        code.push(lines[i]);
        i += 1;
      }
      i += 1; // skip the closing fence
      out.push({ kind: 'code', lang, code: code.join('\n') });
    } else {
      md.push(lines[i]);
      i += 1;
    }
  }
  flush();
  return out;
}

/** True for an absolute URL (`http:`, `mailto:`, ...) - anything with a scheme. */
function hasUriScheme(href: string): boolean {
  return /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(href);
}

/**
 * F6-11: a bare `docs/plan.md`-looking token in plain text (not already part
 * of `[label](url)` syntax) is linkified too, so a relative path an assistant
 * just mentions in prose is still clickable. Matched only outside any tag
 * already produced by `renderInline` (skipping `<a>…</a>` and `<code>…</code>`
 * spans) so an already-linked or code-quoted path is never double-wrapped.
 */
const BARE_MD_PATH = /(^|[\s([])((?:\.{1,2}\/)?[\w.-]+(?:\/[\w.-]+)*\.(?:md|markdown))\b/g;

/**
 * The same idea for any other path-like mention with a file extension, as
 * long as it carries at least one `/` (`app/design/.../listing.phtml`). The
 * slash is what keeps version strings (`v1.2.3`), dotted identifiers and
 * sentence-ending abbreviations out of it.
 *
 * These links are only *candidates*: `views/chat/parts/text-part.ts` asks the
 * engine (`PathResolveStore` → `POST /fs/resolve`) where each one really
 * lives and unlinks the ones that match nothing, so a generous matcher here
 * cannot produce a dead link.
 */
const BARE_FILE_PATH =
  /(^|[\s([]|&quot;|&#39;)((?:\.{1,2}\/)?[\w.-]+(?:\/[\w.-]+)+\.[A-Za-z0-9]{1,10})\b((?::\d+(?::\d+)?)|(?:\(\d+(?:,\s?\d+)?\))|(?:#L\d+(?:C\d+)?))?/g;

/**
 * A slash-less file name (`question_tool.rs`, `Foo.java`) is too ambiguous to
 * link on its own - unless a line reference sits right next to it
 * (`question_tool.rs:23`, `Foo.java:12)`, `x.py", line 3`, `a.php on line 9`):
 * that pairing only ever means a source location. The extension must be a
 * known one (`inline-classify`'s list), so `v1.2:3` never qualifies.
 */
const BARE_NAME =
  /(^|[\s([]|&quot;|&#39;)([\w-]+\.[A-Za-z0-9]{1,10})\b((?::\d+(?::\d+)?)|(?:\(\d+(?:,\s?\d+)?\))|(?:#L\d+(?:C\d+)?))?/g;

/** Anchor for a bare path; a compact suffix (`:23`, `(23,5)`, `#L23`) joins the link. */
function barePathLink(pre: string, path: string, suffix: string | undefined): string {
  const ref = suffix ? splitLineRef(path + suffix) : { path, line: undefined, column: undefined };
  const href = withLineRef(ref.path, ref.line, ref.column);
  return `${pre}<a href="${href}" class="preview-link">${path}${suffix ?? ''}</a>`;
}

function linkifyBarePaths(html: string): string {
  const segments = html.split(/(<[^>]+>)/g);
  let skipDepth = 0;
  return segments
    .map((segment) => {
      if (segment.startsWith('<')) {
        const lower = segment.toLowerCase();
        if (/^<(a|code)\b/.test(lower)) {
          skipDepth += 1;
        } else if (/^<\/(a|code)>/.test(lower)) {
          skipDepth = Math.max(0, skipDepth - 1);
        }
        return segment;
      }
      if (skipDepth > 0) {
        return segment;
      }
      return segment
        .replace(
          BARE_MD_PATH,
          (_, pre: string, path: string) => `${pre}<a href="${path}" class="preview-link">${path}</a>`,
        )
        .replace(BARE_FILE_PATH, (_, pre: string, path: string, suffix: string | undefined) =>
          barePathLink(pre, path, suffix),
        )
        .replace(
          BARE_NAME,
          (match: string, pre: string, name: string, suffix: string | undefined, offset: number, all: string) => {
            if (!hasKnownFileExtension(name)) {
              return match;
            }
            if (!suffix && !matchLineRefAfter(all.slice(offset + match.length))) {
              return match;
            }
            return barePathLink(pre, name, suffix);
          },
        );
    })
    .join('');
}

/** One path link: `<a href="HREF" class="preview-link...">...</a>`. */
const PREVIEW_ANCHOR = /<a href="([^"]*)" class="preview-link[^"]*">[\s\S]*?<\/a>/g;

function decodeAttr(value: string): string {
  return value
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&amp;/g, '&');
}

/** Same `href`, now pointing at `line`/`column` (`path:line[:col]`). */
function hrefWithLine(anchor: string, href: string, line: number, column?: number): string {
  const path = splitLineRef(decodeAttr(href)).path;
  const next = withLineRef(path, line, column).replace(/"/g, '&quot;');
  return anchor.replace(`href="${href}"`, () => `href="${next}"`);
}

/**
 * Give every path link the line it points at, in whatever form the text used:
 *
 * - inside the href already (`[x](src/a.rs#L23)`, a `a.rs(23,5)` chip):
 *   rewritten to the canonical `path:line[:col]`;
 * - right after the link (`` `a.rs` line 23 ``, `a.py", line 3`,
 *   `a.php on line 9`, `a.rs (line 23)`);
 * - right before it (`line 23 in a.rs`, `linia 23 w pliku a.rs`).
 *
 * Only the href changes; the visible text stays exactly as written.
 */
function attachLineRefs(html: string): string {
  return html.replace(PREVIEW_ANCHOR, (anchor: string, href: string, offset: number, all: string) => {
    const own = splitLineRef(decodeAttr(href));
    if (own.line !== undefined) {
      return hrefWithLine(anchor, href, own.line, own.column);
    }
    const tail = all.slice(offset + anchor.length);
    const after = matchLineRefAfter(tail.slice(0, Math.max(0, tail.search(/<|$/))));
    if (after) {
      return hrefWithLine(anchor, href, after.line, after.column);
    }
    const head = all.slice(0, offset);
    const before = matchLineRefBefore(head.slice(head.lastIndexOf('>') + 1));
    if (before) {
      return hrefWithLine(anchor, href, before.line, before.column);
    }
    return anchor;
  });
}

function renderInline(value: string): string {
  // `value` is already HTML-escaped by `renderMarkdown` (see `escapeHtml`), so
  // model text such as `<main>` or `Array<string>` arrives as `&lt;main&gt;`
  // and only the markup produced here is real HTML.
  let html = value
    .replace(/`([^`\n]+)`/g, (_, code: string) => renderClassifiedInlineCode(code, { pathLinkClass: 'preview-link' }))
    .replace(/\*\*([^*]+)\*\*/g, (_, strong: string) => `<strong>${strong}</strong>`)
    .replace(/\[([^\]\n]+)\]\(([^)\s]+)\)/g, (_, label: string, href: string) =>
      renderSchemeLink(label, href, 'preview-link', hasUriScheme(href)),
    );
  // F6-11: a plain-looking relative `.md` path gets the same treatment.
  html = linkifyBarePaths(html);
  // "Go to line": fold a nearby line reference into each path link's href.
  html = attachLineRefs(html);
  // F9-11: a bare http(s) URL mentioned in prose becomes a clickable link
  // too - run last, and skipping `<a>`/`<code>` spans, so it never touches a
  // URL already linked above (markdown syntax, the `.md`-path pass) or a
  // still-plain-code backtick span.
  html = linkifyOutsideTags(html);
  // <br> inside block paragraphs from escaped newlines.
  html = html.replace(/\n/g, '<br>');
  return html;
}

/** ATX heading line: `#`..`######`, a space, then the text (`#hashtag` is not one). */
const HEADING = /^(#{1,6})\s+(.+)$/;

/**
 * Render a paragraph: heading lines become `<h2>`..`<h6>` (clamped to h2+ so
 * model output never competes with the view's own title); the runs of lines
 * between them go through `renderLines`.
 */
function renderParagraph(value: string): string {
  const out: string[] = [];
  let run: string[] = [];
  const flush = (): void => {
    if (run.length > 0) {
      out.push(renderLines(run));
      run = [];
    }
  };
  for (const line of value.split('\n')) {
    const heading = HEADING.exec(line);
    if (!heading) {
      run.push(line);
      continue;
    }
    flush();
    const level = Math.min(6, Math.max(2, heading[1].length));
    out.push(`<h${level}>${renderInline(heading[2].trim())}</h${level}>`);
  }
  flush();
  return out.join('');
}

/** Render a run of lines; simple all-bullet / all-numbered runs become lists. */
function renderLines(lines: string[]): string {
  const bullets = /^[-*+]\s+/;
  const numbers = /^\d+[.)]\s+/;
  if (lines.length > 0 && lines.every((l) => bullets.test(l))) {
    const items = lines
      .map((l) => `<li>${renderInline(l.replace(bullets, ''))}</li>`)
      .join('');
    return `<ul>${items}</ul>`;
  }
  if (lines.length > 0 && lines.every((l) => numbers.test(l))) {
    const items = lines
      .map((l) => `<li>${renderInline(l.replace(numbers, ''))}</li>`)
      .join('');
    return `<ol>${items}</ol>`;
  }
  return `<p>${renderInline(lines.join('\n'))}</p>`;
}

export function renderMarkdown(source: string): string {
  const blocks = tokenize(source);
  return blocks
    .map((block) => {
      if (block.kind === 'code') {
        return highlightBlockHtml(block.code ?? '', { language: block.lang || null });
      }
      // Escape once, up front: every transform below only ever sees
      // entity-encoded text, so raw `<tag>`s from the model can never reach
      // the DOM. Fenced code is escaped by `highlightBlockHtml` itself.
      const paragraphs = escapeHtml(block.text ?? '')
        .split(/\n{2,}/)
        .map((p) => p.trim())
        .filter((p) => p.length > 0);
      return paragraphs.map((p) => renderParagraph(p)).join('');
    })
    .join('');
}
