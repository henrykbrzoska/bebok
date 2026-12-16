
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
      i += 1;
      out.push({ kind: 'code', lang, code: code.join('\n') });
    } else {
      md.push(lines[i]);
      i += 1;
    }
  }
  flush();
  return out;
}

function hasUriScheme(href: string): boolean {
  return /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(href);
}

const BARE_MD_PATH = /(^|[\s([])((?:\.{1,2}\/)?[\w.-]+(?:\/[\w.-]+)*\.(?:md|markdown))\b/g;

const BARE_FILE_PATH =
  /(^|[\s([]|&quot;|&#39;)((?:\.{1,2}\/)?[\w.-]+(?:\/[\w.-]+)+\.[A-Za-z0-9]{1,10})\b((?::\d+(?::\d+)?)|(?:\(\d+(?:,\s?\d+)?\))|(?:#L\d+(?:C\d+)?))?/g;

const BARE_NAME =
  /(^|[\s([]|&quot;|&#39;)([\w-]+\.[A-Za-z0-9]{1,10})\b((?::\d+(?::\d+)?)|(?:\(\d+(?:,\s?\d+)?\))|(?:#L\d+(?:C\d+)?))?/g;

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

const PREVIEW_ANCHOR = /<a href="([^"]*)" class="preview-link[^"]*">[\s\S]*?<\/a>/g;

function decodeAttr(value: string): string {
  return value
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&amp;/g, '&');
}

function hrefWithLine(anchor: string, href: string, line: number, column?: number): string {
  const path = splitLineRef(decodeAttr(href)).path;
  const next = withLineRef(path, line, column).replace(/"/g, '&quot;');
  return anchor.replace(`href="${href}"`, () => `href="${next}"`);
}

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
  let html = value
    .replace(/`([^`\n]+)`/g, (_, code: string) => renderClassifiedInlineCode(code, { pathLinkClass: 'preview-link' }))
    .replace(/\*\*([^*]+)\*\*/g, (_, strong: string) => `<strong>${strong}</strong>`)
    .replace(/\[([^\]\n]+)\]\(([^)\s]+)\)/g, (_, label: string, href: string) =>
      renderSchemeLink(label, href, 'preview-link', hasUriScheme(href)),
    );
  html = linkifyBarePaths(html);
  html = attachLineRefs(html);
  html = linkifyOutsideTags(html);
  html = html.replace(/\n/g, '<br>');
  return html;
}

const HEADING = /^(#{1,6})\s+(.+)$/;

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
      const paragraphs = escapeHtml(block.text ?? '')
        .split(/\n{2,}/)
        .map((p) => p.trim())
        .filter((p) => p.length > 0);
      return paragraphs.map((p) => renderParagraph(p)).join('');
    })
    .join('');
}
