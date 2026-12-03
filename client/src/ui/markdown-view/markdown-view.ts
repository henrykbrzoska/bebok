/**
 * Shared markdown renderer (F6-10): headings, fenced code, tables and links,
 * rendered to HTML and bound with `[innerHTML]` - see `markdown-view.render.ts`
 * for why this is safe (the source is always escaped first; only structural
 * markup is ever emitted, so this never becomes a sink for a tool's raw
 * untrusted output).
 *
 * A relative link (no URI scheme) is intercepted on click and resolved against
 * `[basePath]` (the engine path of the document currently shown); the
 * resolved path is emitted via `(linkClick)` instead of letting the browser
 * navigate away. An absolute/external link (`http(s)://`, `mailto:`, ...) is
 * left alone and opens as a normal link.
 */

import {
  ChangeDetectionStrategy,
  Component,
  ViewEncapsulation,
  computed,
  inject,
  input,
  output,
} from '@angular/core';

import { I18nService } from '../../i18n/i18n.service';
import { ContextMenuService } from '../context-menu/context-menu.service';
import { renderMarkdownView } from './markdown-view.render';
import { splitLineRef } from '../../core/line-ref';
import { resolveRelativePath } from './relative-path';

/** A followed relative link, with the line it points at (`a.rs#L23`, `a.rs:23`). */
export interface MarkdownLinkTarget {
  path: string;
  line?: number;
  column?: number;
}

@Component({
  selector: 'app-markdown-view',
  changeDetection: ChangeDetectionStrategy.OnPush,
  // Rendered nodes come from innerHTML and do not receive Angular's scoped
  // attributes - scope the rules by the host element selector instead (matches
  // the pattern already used by `text-part.ts`'s `.md` block).
  encapsulation: ViewEncapsulation.None,
  template: `<div class="markdown-view" [innerHTML]="html()" (click)="onClick($event)"></div>`,
  styles: `
    app-markdown-view .markdown-view {
      font-size: 13px;
      line-height: 1.5;
      word-wrap: break-word;
    }
    app-markdown-view h1,
    app-markdown-view h2,
    app-markdown-view h3,
    app-markdown-view h4,
    app-markdown-view h5,
    app-markdown-view h6 {
      margin: 14px 0 6px;
      line-height: 1.3;
    }
    app-markdown-view h1:first-child,
    app-markdown-view h2:first-child,
    app-markdown-view h3:first-child {
      margin-top: 0;
    }
    app-markdown-view p {
      margin: 0 0 8px;
    }
    app-markdown-view pre {
      background: var(--terminal-bg);
      border: 1px solid var(--border);
      border-radius: var(--radius-panel);
      padding: 8px 10px;
      overflow-x: auto;
      margin: 8px 0;
      font-size: var(--fs-12-5);
      line-height: 1.5;
      color: var(--code-text-strong);
    }
    app-markdown-view code {
      background: rgba(255, 255, 255, 0.07);
      border-radius: 3px;
      padding: 1px 4px;
      font-size: 0.92em;
    }
    app-markdown-view img {
      max-width: 100%;
      height: auto;
      border-radius: var(--radius-panel);
      border: 1px solid var(--border);
      margin: 8px 0;
      display: block;
    }
    app-markdown-view pre code {
      background: none;
      padding: 0;
    }
    app-markdown-view ul,
    app-markdown-view ol {
      margin: 4px 0 8px;
      padding-left: 22px;
    }
    app-markdown-view a {
      color: var(--accent);
      cursor: pointer;
    }
    app-markdown-view blockquote {
      margin: 6px 0;
      padding: 1px 12px;
      border-left: 3px solid var(--border);
      color: var(--text-muted);
    }
    app-markdown-view table {
      border-collapse: collapse;
      margin: 8px 0;
      font-size: var(--fs-12-5);
      width: 100%;
    }
    app-markdown-view th,
    app-markdown-view td {
      border: 1px solid var(--border);
      padding: 4px 8px;
      text-align: left;
    }
    app-markdown-view th {
      background: var(--surface-2);
    }
  `,
})
export class MarkdownViewComponent {
  /** Raw markdown source (untrusted-content-safe - see file header). */
  readonly source = input.required<string>();
  /** Engine path of the document being rendered, for resolving relative links. */
  readonly basePath = input<string | null>(null);

  /** Emits the resolved engine path when a relative link is clicked. */
  readonly linkClick = output<string>();
  /** The same click as `linkClick`, plus the "go to line" part of the href. */
  readonly linkTarget = output<MarkdownLinkTarget>();

  readonly html = computed(() => renderMarkdownView(this.source()));

  private readonly i18n = inject(I18nService);
  private readonly menus = inject(ContextMenuService);
  readonly t = this.i18n.t.bind(this.i18n);

  onClick(event: MouseEvent): void {
    const target = event.target as HTMLElement | null;
    // A fenced code block carries a copy affordance (see
    // `ui/code-highlight`: `.code-block` + `.code-copy`); it wins over any
    // link the block might sit next to.
    const copy = target?.closest?.('.code-copy') as HTMLElement | null;
    if (copy) {
      event.preventDefault();
      const block = copy.closest('.code-block') ?? copy.parentElement;
      const code = block?.querySelector('pre code') ?? block?.querySelector('pre');
      const text = code?.textContent ?? '';
      if (!text.trim()) {
        return;
      }
      const glyph = copy.textContent ?? '⧉';
      const title = copy.getAttribute('title') ?? '';
      void this.menus.copyText(text).then((ok) => {
        if (!ok) {
          return;
        }
        copy.classList.add('copied');
        copy.setAttribute('title', this.t('chat.copied'));
        copy.setAttribute('aria-label', this.t('chat.copied'));
        copy.textContent = '✓';
        setTimeout(() => {
          copy.classList.remove('copied');
          copy.setAttribute('title', title);
          copy.setAttribute('aria-label', title);
          copy.textContent = glyph;
        }, 1500);
      });
      return;
    }
    const anchor = target?.closest?.('a.relative-link') as HTMLAnchorElement | null;
    if (!anchor) {
      return;
    }
    const href = anchor.getAttribute('href') ?? '';
    // `src/a.rs#L23` / `src/a.rs:23`: resolve the file part, keep the line.
    const ref = splitLineRef(href);
    const resolved = resolveRelativePath(this.basePath(), ref.line !== undefined ? ref.path : href);
    if (resolved === null) {
      return;
    }
    event.preventDefault();
    this.linkClick.emit(resolved);
    this.linkTarget.emit({ path: resolved, line: ref.line, column: ref.column });
  }
}
