import {
  Component,
  ElementRef,
  ViewEncapsulation,
  afterRenderEffect,
  computed,
  inject,
  input,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { Router } from '@angular/router';

import { EngineClient } from '../../../core/engine-client.service';
import { splitLineRef } from '../../../core/line-ref';
import { PathResolveStore } from '../../../core/path-resolve.store';
import { FsResolveResult, Part, TextPart } from '../../../core/engine.dtos';
import { renderMarkdown } from '../../../core/markdown';
import { I18nService } from '../../../i18n/i18n.service';
import { ContextMenuService } from '../../../ui/context-menu/context-menu.service';
import { HtmlPreviewComponent } from '../../../ui/html-preview/html-preview';
import { ExplorerSelectionStore } from '../../../ui/right-drawer/panels/explorer-selection.store';
import { ShellStore } from '../../../ui/shell/shell.store';
import { ChatSessionStore } from '../chat-session.store';
import { CHAT_LINK_PROVIDER, linkUnder } from '../chat.menus';

function extractHtmlBlocks(source: string): string[] {
  const out: string[] = [];
  const lines = source.split('\n');
  let i = 0;
  while (i < lines.length) {
    const fence = /^```(html?|xhtml)\s*$/i.exec(lines[i] ?? '');
    if (fence) {
      const code: string[] = [];
      i += 1;
      while (i < lines.length && !/^```\s*$/.test(lines[i] ?? '')) {
        code.push(lines[i] ?? '');
        i += 1;
      }
      i += 1;
      out.push(code.join('\n'));
    } else {
      i += 1;
    }
  }
  return out;
}

@Component({
  selector: 'app-text-part',
  encapsulation: ViewEncapsulation.None,
  imports: [HtmlPreviewComponent],
  template: `
    <div
      #md
      class="md"
      [innerHTML]="html()"
      (contextmenu)="onContextMenu($event)"
      (click)="onClick($event)"
      (keydown)="onKeydown($event)"
      [title]="t('htmlPreview.rightClickHint')"
    ></div>
    @if (previewHtml() !== null) {
      <div class="preview-wrap">
        <app-html-preview
          [html]="previewHtml() ?? ''"
          [label]="t('htmlPreview.title')"
          (closed)="previewHtml.set(null)"
        />
      </div>
    }
  `,
  styles: `
    app-text-part .md {
      word-wrap: break-word;
      font-size: 13px;
      line-height: 1.45;
    }
    app-text-part .md p {
      margin: 0 0 4px;
    }
    app-text-part .md p:last-child {
      margin-bottom: 0;
    }
    app-text-part .md pre {
      background: var(--terminal-bg);
      border: 1px solid var(--border);
      border-radius: var(--radius-panel);
      padding: 8px 10px;
      overflow-x: auto;
      margin: 6px 0;
      font-size: var(--fs-12-5);
      line-height: 1.5;
      color: var(--code-text-strong);
    }
    app-text-part .md code {
      background: rgba(255, 255, 255, 0.07);
      border-radius: 3px;
      padding: 1px 4px;
      font-size: 0.92em;
    }
    app-text-part .md pre code {
      background: none;
      padding: 0;
    }
    app-text-part .md h2,
    app-text-part .md h3,
    app-text-part .md h4,
    app-text-part .md h5,
    app-text-part .md h6 {
      margin: 8px 0 4px;
      font-weight: 600;
      line-height: 1.3;
    }
    app-text-part .md h2 {
      font-size: 1.15em;
    }
    app-text-part .md h3 {
      font-size: 1.05em;
    }
    app-text-part .md h4,
    app-text-part .md h5,
    app-text-part .md h6 {
      font-size: 1em;
    }
    app-text-part .md ul,
    app-text-part .md ol {
      margin: 3px 0 6px;
      padding-left: 22px;
    }
    app-text-part .md a {
      color: var(--accent);
    }
    /* A path mention the engine could not map onto the project stops being a
       link (the resolver drops the preview-link class and the href): it keeps
       the code-chip look and swallows the click. */
    app-text-part .md a.link-missing {
      color: inherit;
      text-decoration: none;
      cursor: inherit;
      opacity: 0.75;
    }
    /* Several files match the mention: the link opens the best-ranked one,
       the dotted underline + tooltip say so. */
    app-text-part .md a.preview-link.link-ambiguous {
      text-decoration-style: dotted;
    }
    app-text-part .md a.preview-link.link-dir {
      text-decoration-style: dashed;
    }
    app-text-part .md blockquote {
      margin: 4px 0;
      padding: 1px 10px;
      border-left: 3px solid var(--border);
      color: var(--fg-muted);
    }
    app-text-part .preview-wrap {
      margin-top: 8px;
      border-top: 1px dashed var(--border);
      padding-top: 8px;
    }

    /* Keep links and code readable on the muted user bubble background. */
    .bubble app-text-part .md a {
      color: inherit;
      text-decoration: underline;
    }
    .bubble app-text-part .md code {
      background: rgba(0, 0, 0, 0.14);
      color: inherit;
    }
    .bubble app-text-part .md pre {
      background: rgba(0, 0, 0, 0.2);
      border-color: rgba(0, 0, 0, 0.18);
      color: inherit;
    }
    .bubble app-text-part .md blockquote {
      border-left-color: rgba(0, 0, 0, 0.25);
      color: inherit;
    }
  `,
})
export class TextPartComponent {
  private readonly i18n = inject(I18nService);
  private readonly session = inject(ChatSessionStore);
  private readonly selection = inject(ExplorerSelectionStore);
  private readonly shell = inject(ShellStore);
  private readonly paths = inject(PathResolveStore);
  private readonly engine = inject(EngineClient);
  private readonly menus = inject(ContextMenuService);
  private readonly router = inject(Router);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly part = input.required<Part>();
  private readonly textPart = computed(() => this.part() as TextPart);
  readonly html = computed(() => renderMarkdown(this.textPart().text));

  private readonly mdHost = viewChild<ElementRef<HTMLElement>>('md');

  readonly previewHtml = signal<string | null>(null);

  constructor() {
    this.menus.register(CHAT_LINK_PROVIDER);
    afterRenderEffect(() => {
      const host = this.mdHost()?.nativeElement;
      this.html();
      if (!host) {
        return;
      }
      untracked(() => this.resolveLinks(host));
    });
  }

  private resolveLinks(host: HTMLElement): void {
    const dir = this.session.directory();
    if (!dir) {
      return;
    }
    const anchors = Array.from(host.querySelectorAll<HTMLAnchorElement>('a.preview-link'));
    if (anchors.length === 0) {
      return;
    }
    const inputs = anchors
      .map((a) => a.getAttribute('href') ?? '')
      .filter((href) => href.length > 0);
    if (inputs.length === 0) {
      return;
    }
    void this.paths.resolve(dir, inputs).then((results) => {
      for (const anchor of anchors) {
        if (!anchor.isConnected) {
          continue;
        }
        const input = anchor.getAttribute('href') ?? '';
        const result = results.get(input);
        if (!result) {
          continue;
        }
        this.decorateAnchor(anchor, result);
      }
    });
  }

  private decorateAnchor(anchor: HTMLAnchorElement, result: FsResolveResult): void {
    const path = result.path ?? '';
    switch (result.status) {
      case 'exact':
      case 'suffix':
      case 'ambiguous':
        if (!path) {
          return;
        }
        anchor.dataset['bebokPath'] = path;
        if (result.line) {
          anchor.dataset['bebokLine'] = String(result.line);
        }
        anchor.classList.add('link-ok');
        if (result.status === 'ambiguous') {
          anchor.classList.add('link-ambiguous');
          anchor.title = `${path} — ${this.t('chat.linkAmbiguous')}`;
        } else {
          anchor.title = result.line ? `${path}:${result.line}` : path;
        }
        return;
      case 'dir':
        anchor.dataset['bebokPath'] = path;
        anchor.dataset['bebokDir'] = 'true';
        anchor.classList.add('link-dir');
        anchor.title = path;
        return;
      case 'none':
        anchor.removeAttribute('href');
        anchor.classList.remove('preview-link');
        anchor.classList.add('link-missing');
        anchor.title = this.t('chat.linkMissing');
        return;
      default:
        return;
    }
  }

  onContextMenu(event: MouseEvent): void {
    const link = linkUnder(event.target);
    if (link) {
      this.menus.open(CHAT_LINK_PROVIDER.id, event, {
        ...link,
        copy: (text: string) => void this.menus.copyText(text),
      });
      return;
    }
    const target = event.target as HTMLElement | null;
    const code = target?.closest?.('pre code');
    if (!code) {
      return;
    }
    const blocks = extractHtmlBlocks(this.textPart().text);
    if (blocks.length === 0) {
      return;
    }
    event.preventDefault();
    this.previewHtml.set(blocks[0] ?? null);
  }

  onClick(event: MouseEvent): void {
    const target = event.target as HTMLElement | null;
    if (!target) {
      return;
    }
    const chipCopy = target.closest?.('.ic-copy') as HTMLElement | null;
    if (chipCopy) {
      event.preventDefault();
      event.stopPropagation();
      const chip = chipCopy.parentElement;
      const body = chip?.querySelector('.ic-body') ?? chip;
      void this.copyInto(chipCopy, body?.textContent ?? '');
      return;
    }
    const codeCopy = target.closest?.('.code-copy') as HTMLElement | null;
    if (codeCopy) {
      event.preventDefault();
      const block = codeCopy.closest('.code-block') ?? codeCopy.parentElement;
      const code = block?.querySelector('pre code') ?? block?.querySelector('pre');
      void this.copyInto(codeCopy, code?.textContent ?? '');
      return;
    }

    const anchor = target.closest?.('a.preview-link') as HTMLAnchorElement | null;
    if (!anchor) {
      return;
    }
    const dir = this.session.directory();
    if (!dir) {
      return;
    }
    event.preventDefault();
    const resolved = anchor.dataset['bebokPath'];
    const href = anchor.getAttribute('href') ?? '';
    const ref = splitLineRef(href);
    const path = resolved ?? ref.path.replace(/^\.\//, '').replace(/^\/+/, '');
    if (!path) {
      return;
    }
    const line = Number(anchor.dataset['bebokLine']) || ref.line;
    const column = line === ref.line ? ref.column : undefined;
    if (anchor.dataset['bebokDir'] === 'true') {
      void this.engineReveal(dir, path);
      return;
    }
    if (event.ctrlKey || event.metaKey) {
      this.selection.openInExplorer(dir, path, line, column);
      void this.router.navigate(['/explorer'], { queryParams: { directory: dir } });
      return;
    }
    this.selection.openInPreview(dir, path, line, column);
    if (!this.shell.rightDrawerPanels().preview) {
      this.shell.toggleRightDrawerPanel('preview');
    }
    if (!this.shell.rightDrawerOpen()) {
      this.shell.toggleRightDrawer();
    }
  }

  onKeydown(event: KeyboardEvent): void {
    if (event.key !== 'Enter' && event.key !== ' ') {
      return;
    }
    const target = event.target as HTMLElement | null;
    const button = target?.closest?.('.ic-copy, .code-copy') as HTMLElement | null;
    if (!button) {
      return;
    }
    event.preventDefault();
    button.click();
  }

  private async copyInto(button: HTMLElement, text: string): Promise<void> {
    if (!text.trim()) {
      return;
    }
    const ok = await this.menus.copyText(text);
    if (!ok) {
      return;
    }
    const glyph = button.textContent ?? '⧉';
    const title = button.getAttribute('title') ?? '';
    button.classList.add('copied');
    button.setAttribute('title', this.t('chat.copied'));
    button.setAttribute('aria-label', this.t('chat.copied'));
    button.textContent = '✓';
    setTimeout(() => {
      button.classList.remove('copied');
      button.setAttribute('title', title);
      button.setAttribute('aria-label', title);
      button.textContent = glyph;
    }, 1500);
  }

  private async engineReveal(directory: string, path: string): Promise<void> {
    try {
      await this.engine.fsReveal(directory, path);
    } catch {
      this.selection.select(directory, null);
      void this.router.navigate(['/explorer']);
    }
  }
}
