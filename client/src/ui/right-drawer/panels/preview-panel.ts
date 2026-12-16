
import {
  ChangeDetectionStrategy,
  Component,
  afterRenderEffect,
  DestroyRef,
  ElementRef,
  computed,
  effect,
  inject,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { Router } from '@angular/router';

import { EngineClient } from '../../../core/engine-client.service';
import { ExplorerSelectionStore, PreviewRequest } from '../../../core/explorer-selection.store';
import { splitLineRef } from '../../../core/line-ref';
import { I18nService } from '../../../i18n/i18n.service';
import { MarkdownViewComponent, type MarkdownLinkTarget } from '../../markdown-view/markdown-view';

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Text extensions the panel can show via `/fs/file` (plain content). */
export const PREVIEWABLE_EXTENSIONS: readonly string[] = [
  'md',
  'markdown',
  'txt',
  'json',
  'jsonc',
  'yaml',
  'yml',
  'toml',
  'csv',
  'xml',
  'html',
  'htm',
  'rst',
  'log',
];

/** Binary image extensions renderable through the preview panel. */
export const IMAGE_EXTENSIONS: readonly string[] = [
  'png',
  'jpg',
  'jpeg',
  'gif',
  'webp',
  'svg',
  'ico',
  'bmp',
];

export function isPreviewablePath(path: string): boolean {
  const dot = path.lastIndexOf('.');
  if (dot < 0) {
    return false;
  }
  const ext = path.slice(dot + 1).toLowerCase();
  return PREVIEWABLE_EXTENSIONS.includes(ext) || IMAGE_EXTENSIONS.includes(ext);
}

export function isImagePath(path: string): boolean {
  const dot = path.lastIndexOf('.');
  if (dot < 0) {
    return false;
  }
  return IMAGE_EXTENSIONS.includes(path.slice(dot + 1).toLowerCase());
}

const SKIP_DIRS: ReadonlySet<string> = new Set([
  '.git',
  'node_modules',
  'dist',
  'target',
  '.angular',
  '.bebok',
  '.next',
  '.cache',
]);

const PICKER_MAX_FILES = 1500;
const PICKER_MAX_DEPTH = 8;
const PICKER_MAX_RESULTS = 40;
const PICKER_CACHE_MS = 30_000;
/** "Modified on disk" poll period (visible panel with a loaded file only). */
export const POLL_MS = 5_000;

@Component({
  selector: 'app-preview-panel',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [MarkdownViewComponent],
  templateUrl: './preview-panel.html',
  styleUrl: './preview-panel.css',
})
export class PreviewPanel {
  private readonly i18n = inject(I18nService);
  private readonly engine = inject(EngineClient);
  private readonly selection = inject(ExplorerSelectionStore);
  private readonly router = inject(Router);
  private readonly destroyRef = inject(DestroyRef);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);

  readonly t = this.i18n.t.bind(this.i18n);

  private readonly activeDirectory = signal<string | null>(null);
  private readonly history = signal<string[]>([]);
  private readonly historyIndex = signal(-1);

  readonly content = signal('');
  readonly imageData = signal<string | null>(null);
  readonly imageMime = signal<string | null>(null);
  readonly loading = signal(false);
  readonly error = signal<string | null>(null);

  readonly pinned = signal(false);
  readonly blockedRequest = signal<PreviewRequest | null>(null);
  readonly modified = signal(false);

  readonly pickerOpen = signal(false);
  readonly pickerQuery = signal('');
  readonly pickerLoading = signal(false);
  readonly pickerError = signal<string | null>(null);
  readonly pickerIndex = signal(0);
  private readonly pickerFiles = signal<string[]>([]);
  private pickerLoadedAt = 0;
  private pickerLoadedFor: string | null = null;
  private readonly pickerInput = viewChild<ElementRef<HTMLInputElement>>('pickerInput');

  readonly currentPath = computed<string | null>(() => this.history()[this.historyIndex()] ?? null);

  readonly targetLine = signal<number | null>(null);
  private targetColumn: number | undefined;
  private scrollToTarget = false;
  readonly rawParts = computed<{ before: string; hit: string; after: string } | null>(() => {
    const line = this.targetLine();
    const text = this.content();
    if (!line || !text) {
      return null;
    }
    let start = 0;
    for (let n = 1; n < line; n += 1) {
      const nl = text.indexOf('\n', start);
      if (nl < 0) {
        return null;
      }
      start = nl + 1;
    }
    const end = text.indexOf('\n', start);
    const stop = end < 0 ? text.length : end;
    return { before: text.slice(0, start), hit: text.slice(start, stop), after: text.slice(stop) };
  });
  readonly showRendered = computed(() => this.isMarkdown() && this.targetLine() === null);
  readonly currentName = computed(() => {
    const p = this.currentPath();
    if (!p) {
      return '';
    }
    const idx = Math.max(p.lastIndexOf('/'), p.lastIndexOf('\\'));
    return idx >= 0 ? p.slice(idx + 1) : p;
  });
  readonly canBack = computed(() => this.historyIndex() > 0);
  readonly canForward = computed(() => this.historyIndex() < this.history().length - 1);
  readonly isMarkdown = computed(() => {
    const p = this.currentPath();
    return !!p && /\.(md|markdown)$/i.test(p);
  });
  readonly isImagePreview = computed(() => this.imageData() !== null);
  readonly imageUrl = computed(() => {
    const data = this.imageData();
    const mime = this.imageMime();
    if (!data || !mime) {
      return '';
    }
    return `data:${mime};base64,${data}`;
  });
  readonly directory = computed(
    () => this.activeDirectory() ?? this.selection.directory() ?? this.engine.readLastDirectory(),
  );

  readonly pickerResults = computed<string[]>(() => {
    const q = splitLineRef(this.pickerQuery()).path.toLowerCase();
    const files = this.pickerFiles();
    const list = q ? files.filter((f) => fuzzyMatch(f.toLowerCase(), q)) : files;
    return list.slice(0, PICKER_MAX_RESULTS);
  });

  private lastNonce = 0;
  private pollTimer: number | undefined;

  constructor() {
    effect(() => {
      const req = this.selection.previewRequest();
      if (!req || req.nonce === this.lastNonce) {
        return;
      }
      this.lastNonce = req.nonce;
      untracked(() => {
        if (this.pinned() && this.currentPath() && req.path !== this.currentPath()) {
          this.blockedRequest.set(req);
          return;
        }
        this.openRequest(req);
      });
    });
    afterRenderEffect(() => {
      if (!this.rawParts()) {
        return;
      }
      untracked(() => {
        if (!this.scrollToTarget) {
          return;
        }
        const hit = this.host.nativeElement.querySelector<HTMLElement>('.line-hit');
        if (hit) {
          this.scrollToTarget = false;
          hit.scrollIntoView({ block: 'center', inline: 'nearest' });
        }
      });
    });
    this.pollTimer = window.setInterval(() => void this.checkModified(), POLL_MS);
    this.destroyRef.onDestroy(() => window.clearInterval(this.pollTimer));
  }

  navigate(link: string | MarkdownLinkTarget): Promise<void> {
    const { path, line, column } = typeof link === 'string' ? { path: link } : link;
    const dir = this.activeDirectory();
    if (!dir) {
      return Promise.resolve();
    }
    if (this.pinned() && this.currentPath() && path !== this.currentPath()) {
      this.blockedRequest.set({ directory: dir, path, nonce: -1, line, column });
      return Promise.resolve();
    }
    this.setTarget(line, column);
    const trimmed = this.history().slice(0, this.historyIndex() + 1);
    trimmed.push(path);
    this.history.set(trimmed);
    this.historyIndex.set(trimmed.length - 1);
    return this.load(dir, path);
  }

  back(): Promise<void> {
    if (!this.canBack()) {
      return Promise.resolve();
    }
    this.historyIndex.update((i) => i - 1);
    this.setTarget(undefined);
    return this.reload();
  }

  forward(): Promise<void> {
    if (!this.canForward()) {
      return Promise.resolve();
    }
    this.historyIndex.update((i) => i + 1);
    this.setTarget(undefined);
    return this.reload();
  }

  refresh(): Promise<void> {
    return this.reload();
  }

  togglePin(): void {
    this.pinned.update((p) => !p);
    if (!this.pinned()) {
      this.blockedRequest.set(null);
    }
  }

  openBlocked(): void {
    const req = this.blockedRequest();
    if (!req) {
      return;
    }
    this.pinned.set(false);
    this.blockedRequest.set(null);
    if (req.nonce === -1) {
      void this.navigate({ path: req.path, line: req.line, column: req.column });
      return;
    }
    this.openRequest(req);
  }

  dismissBlocked(): void {
    this.blockedRequest.set(null);
  }

  async openInExplorer(): Promise<void> {
    const dir = this.activeDirectory();
    const path = this.currentPath();
    if (!dir || !path) {
      return;
    }
    this.selection.openInExplorer(dir, path, this.targetLine() ?? undefined, this.targetColumn);
    await this.router.navigate(['/explorer'], { queryParams: { directory: dir } });
  }

  openPicker(): void {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    this.pickerOpen.set(true);
    this.pickerQuery.set('');
    this.pickerIndex.set(0);
    this.pickerError.set(null);
    const stale = Date.now() - this.pickerLoadedAt > PICKER_CACHE_MS;
    if (this.pickerLoadedFor !== dir || stale) {
      void this.loadPickerFiles(dir);
    }
    window.setTimeout(() => this.pickerInput()?.nativeElement.focus(), 0);
  }

  closePicker(): void {
    this.pickerOpen.set(false);
  }

  onPickerQuery(value: string): void {
    this.pickerQuery.set(value);
    this.pickerIndex.set(0);
  }

  onPickerKey(event: KeyboardEvent): void {
    const results = this.pickerResults();
    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault();
        this.pickerIndex.set(Math.min(results.length - 1, this.pickerIndex() + 1));
        break;
      case 'ArrowUp':
        event.preventDefault();
        this.pickerIndex.set(Math.max(0, this.pickerIndex() - 1));
        break;
      case 'Enter': {
        event.preventDefault();
        const pick = results[this.pickerIndex()];
        if (pick) {
          this.pickFile(pick);
        }
        break;
      }
      case 'Escape':
        event.preventDefault();
        this.closePicker();
        break;
      default:
        break;
    }
  }

  pickFile(path: string): void {
    const dir = this.directory();
    this.closePicker();
    if (!dir) {
      return;
    }
    this.pinned.set(false);
    this.blockedRequest.set(null);
    const { line, column } = splitLineRef(this.pickerQuery());
    this.selection.openInPreview(dir, path, line, column);
  }

  async loadPickerFiles(dir: string): Promise<void> {
    this.pickerLoading.set(true);
    this.pickerError.set(null);
    const files: string[] = [];
    try {
      let frontier: { path: string; depth: number }[] = [{ path: '', depth: 0 }];
      while (frontier.length > 0 && files.length < PICKER_MAX_FILES) {
        const next: { path: string; depth: number }[] = [];
        for (const node of frontier) {
          if (files.length >= PICKER_MAX_FILES) {
            break;
          }
          const res = await this.engine.fsTree(dir, node.path || undefined);
          if (this.directory() !== dir) {
            return;
          }
          for (const entry of res.entries) {
            if (entry.is_dir) {
              if (!SKIP_DIRS.has(entry.name) && node.depth + 1 <= PICKER_MAX_DEPTH) {
                next.push({ path: entry.path, depth: node.depth + 1 });
              }
            } else if (isPreviewablePath(entry.path)) {
              files.push(entry.path);
            }
          }
        }
        frontier = next;
      }
      files.sort(byDepthThenName);
      this.pickerFiles.set(files);
      this.pickerLoadedFor = dir;
      this.pickerLoadedAt = Date.now();
    } catch (err) {
      this.pickerError.set(describe(err));
    } finally {
      this.pickerLoading.set(false);
    }
  }

  private openRequest(req: PreviewRequest): void {
    this.blockedRequest.set(null);
    this.setTarget(req.line, req.column);
    this.activeDirectory.set(req.directory);
    this.history.set([req.path]);
    this.historyIndex.set(0);
    void this.load(req.directory, req.path);
  }

  private setTarget(line: number | undefined, column?: number): void {
    this.targetLine.set(line && line > 0 ? line : null);
    this.targetColumn = line ? column : undefined;
    this.scrollToTarget = !!line;
  }

  private reload(): Promise<void> {
    const dir = this.activeDirectory();
    const path = this.currentPath();
    return dir && path ? this.load(dir, path) : Promise.resolve();
  }

  private async load(directory: string, path: string): Promise<void> {
    this.loading.set(true);
    this.error.set(null);
    this.modified.set(false);
    try {
      if (isImagePath(path)) {
        const res = await this.engine.fsFileBinary(directory, path);
        this.imageData.set(res.content);
        this.imageMime.set(res.media_type ?? 'image/png');
        this.content.set('');
      } else {
        const res = await this.engine.fsFile(directory, path);
        this.content.set(res.content);
        this.imageData.set(null);
        this.imageMime.set(null);
      }
    } catch (err) {
      this.content.set('');
      this.imageData.set(null);
      this.imageMime.set(null);
      this.error.set(describe(err));
    } finally {
      this.loading.set(false);
    }
  }

  async checkModified(force = false): Promise<void> {
    const dir = this.activeDirectory();
    const path = this.currentPath();
    if (!dir || !path || this.loading() || this.error() || this.modified()) {
      return;
    }
    if (!force && (document.hidden || this.host.nativeElement.getClientRects().length === 0)) {
      return;
    }
    try {
      if (isImagePath(path)) {
        const res = await this.engine.fsFileBinary(dir, path);
        if (this.currentPath() === path && res.content !== this.imageData()) {
          this.modified.set(true);
        }
      } else {
        const res = await this.engine.fsFile(dir, path);
        if (this.currentPath() === path && res.content !== this.content()) {
          this.modified.set(true);
        }
      }
    } catch {
    }
  }
}

function fuzzyMatch(haystack: string, query: string): boolean {
  if (haystack.includes(query)) {
    return true;
  }
  let i = 0;
  for (const ch of haystack) {
    if (ch === query[i]) {
      i += 1;
      if (i === query.length) {
        return true;
      }
    }
  }
  return false;
}

function byDepthThenName(a: string, b: string): number {
  const da = a.split('/').length;
  const db = b.split('/').length;
  return da - db || a.localeCompare(b);
}
