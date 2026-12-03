import { Component, computed, inject, input, signal } from '@angular/core';

import { Part, ThinkingPart } from '../../../core/engine.dtos';
import { renderMarkdown } from '../../../core/markdown';
import { I18nService } from '../../../i18n/i18n.service';
import { ContextMenuService } from '../../../ui/context-menu/context-menu.service';

/**
 * Reasoning block (F2-5): a bordered `--surface` card, clearly distinct from
 * ordinary assistant text - 11.5px italic muted body behind a "💭 Thinking"
 * header that collapses and expands. Collapsed to a one-line
 * "Thinking · N chars" row by default (F6-1b); never affected by the "Expand
 * tool calls by default" preference, which is about tool calls only.
 */
@Component({
  selector: 'app-thinking-part',
  template: `
    <div class="thinking" [class.open]="open()">
      <button
        type="button"
        class="toggle"
        (click)="open.set(!open())"
        [attr.aria-expanded]="open()"
      >
        <span class="emoji" aria-hidden="true">💭</span>
        <span class="head">{{ t('thinking.head') }}</span>
        <span class="sep" aria-hidden="true">·</span>
        <span class="preview">{{ preview() }}</span>
        <span class="chevron" aria-hidden="true">{{ open() ? '▾' : '▸' }}</span>
      </button>
      @if (open()) {
        <div class="body" [innerHTML]="html()" (click)="onClick($event)"></div>
      }
    </div>
  `,
  styles: `
    .thinking {
      border: 1px solid var(--border);
      border-radius: var(--radius-panel);
      background: var(--surface);
      overflow: hidden;
    }
    .toggle {
      display: flex;
      align-items: center;
      gap: var(--space-6);
      width: 100%;
      background: none;
      border: none;
      border-radius: 0;
      padding: var(--space-8) var(--space-12);
      color: var(--text-muted);
      font-size: var(--fs-11-5);
      cursor: pointer;
      text-align: left;
    }
    .toggle:hover {
      background: var(--surface-2);
    }
    .emoji {
      font-size: var(--fs-12);
      line-height: 1;
      flex: none;
    }
    .head {
      font-weight: 600;
      flex: none;
    }
    .sep {
      flex: none;
      color: var(--text-faint);
      font-style: normal;
    }
    .preview {
      flex: 1 1 auto;
      min-width: 0;
      font-style: italic;
      color: var(--text-faint);
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .chevron {
      flex: none;
      font-size: 10px;
      color: var(--text-faint);
    }
    .body {
      font-size: var(--fs-11-5);
      font-style: italic;
      color: var(--text-muted);
      line-height: 1.65;
      padding: 0 var(--space-12) var(--space-12);
      overflow-wrap: anywhere;
    }
    .body pre {
      background: var(--terminal-bg);
      border: 1px solid var(--border);
      border-radius: var(--radius-control-sm);
      padding: 8px 10px;
      overflow-x: auto;
      font-size: var(--fs-11-5);
      font-style: normal;
      color: var(--code-text);
    }
    .body p {
      margin: 0 0 6px;
    }
    .body p:last-child {
      margin-bottom: 0;
    }
  `,
})
export class ThinkingPartComponent {
  private readonly i18n = inject(I18nService);
  private readonly menus = inject(ContextMenuService);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly part = input.required<Part>();
  private readonly thinkingPart = computed(() => this.part() as ThinkingPart);
  readonly open = signal(false);
  readonly html = computed(() => renderMarkdown(this.thinkingPart().text));

  /**
   * Copy affordances inside the thinking text (`renderMarkdown` emits the
   * same `.code-copy` / `.ic-copy` spans as the answer body) - the reasonings
   * block has no link handling of its own, so only the copy path is wired.
   */
  onClick(event: MouseEvent): void {
    const target = event.target as HTMLElement | null;
    const button = target?.closest?.('.ic-copy, .code-copy') as HTMLElement | null;
    if (!button) {
      // A path chip in the reasoning text is not a navigable link here (there
      // is no session-scoped resolver in this component) - swallow the click
      // instead of letting the browser navigate to a relative URL.
      if (target?.closest?.('a.preview-link')) {
        event.preventDefault();
      }
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const scope = button.closest('.code-block') ?? button.parentElement;
    const body = button.classList.contains('ic-copy')
      ? (button.parentElement?.querySelector('.ic-body') ?? scope)
      : (scope?.querySelector('pre code') ?? scope?.querySelector('pre'));
    const text = body?.textContent ?? '';
    if (!text.trim()) {
      return;
    }
    const glyph = button.textContent ?? '\u29c9';
    const title = button.getAttribute('title') ?? '';
    void this.menus.copyText(text).then((ok) => {
      if (!ok) {
        return;
      }
      button.classList.add('copied');
      button.setAttribute('title', this.t('chat.copied'));
      button.setAttribute('aria-label', this.t('chat.copied'));
      button.textContent = '\u2713';
      setTimeout(() => {
        button.classList.remove('copied');
        button.setAttribute('title', title);
        button.setAttribute('aria-label', title);
        button.textContent = glyph;
      }, 1500);
    });
  }

  /** Character count shown next to the header while collapsed, e.g. "1234 chars". */
  readonly charCount = computed(() => this.thinkingPart().text.trim().length);
  readonly preview = computed(() => this.t('thinking.charCount', { n: this.charCount() }));
}
