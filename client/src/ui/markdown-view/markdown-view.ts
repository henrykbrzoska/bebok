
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
  readonly source = input.required<string>();
  readonly basePath = input<string | null>(null);

  readonly linkClick = output<string>();
  readonly linkTarget = output<MarkdownLinkTarget>();

  readonly html = computed(() => renderMarkdownView(this.source()));

  private readonly i18n = inject(I18nService);
  private readonly menus = inject(ContextMenuService);
  readonly t = this.i18n.t.bind(this.i18n);

  onClick(event: MouseEvent): void {
    const target = event.target as HTMLElement | null;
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
