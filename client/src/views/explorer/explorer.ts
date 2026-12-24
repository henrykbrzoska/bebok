
import {
  Component,
  ElementRef,
  OnInit,
  computed,
  effect,
  inject,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { FormsModule } from '@angular/forms';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute } from '@angular/router';
import { map } from 'rxjs';

import { EngineClient } from '../../core/engine-client.service';
import {
  FsCompleteItem,
  FsDefinitionHit,
  FsEntry,
  FsExtractResponse,
  FileDiffHunk,
  GitFileStatus,
  GitLogEntry,
} from '../../core/engine.dtos';
import { ToastStore } from '../../ui/toast/toast.store';
import { ExplorerSelectionStore } from '../../core/explorer-selection.store';
import { ProjectSessionsStore } from '../../ui/shell/project-sessions.store';
import { I18nService } from '../../i18n/i18n.service';
import { CodeHighlightService } from '../../ui/code-highlight/code-highlight.service';
import { FindStore } from '../../core/find.store';
import { FindBarComponent } from '../../ui/find-bar/find-bar.component';
import { HtmlPreviewComponent } from '../../ui/html-preview/html-preview';
import { DiffViewComponent } from '../../ui/diff-view/diff-view';
import { PreviewPanel, isImagePath } from '../../ui/right-drawer/panels/preview-panel';
import { FindInFilesComponent, type FindInFilesTarget } from './find-in-files';
import { GotoDialogComponent, type GotoTab, type GotoTarget } from './goto-dialog';
import { ExplorerNavBarComponent } from './nav-bar';
import { ShellStore } from '../../ui/shell/shell.store';
import { EventsStore } from '../../core/events.store';
import { ProjectsStore } from '../../core/projects.store';
import { XdebugStore } from '../../core/xdebug.store';
import { DebugPanel } from '../../ui/debug-panel/debug-panel';
import { emptyChanges, hunksToLineChanges, type GitLineChanges } from './explorer-changes';
import { ContextMenuDirective } from '../../ui/context-menu/context-menu.directive';
import { ContextMenuService } from '../../ui/context-menu/context-menu.service';
import {
  EXPLORER_EDITOR_PROVIDER,
  EXPLORER_FILE_PROVIDER,
  EXPLORER_PANE_PROVIDER,
  EXPLORER_TREE_PROVIDER,
  type ExplorerEditorPayload,
  type ExplorerFilePayload,
  type ExplorerTreePayload,
  type ExplorerPanePayload,
} from './explorer.menus';
import { lineOf, offsetOf, supportsGoto, symbolAt } from './explorer-editor';
import { parseFileDiff, reverseApply, unifiedDiff } from './explorer-git';
import {
  caretBox,
  isPhpPath,
  kindGlyph,
  labelSegments,
  memberTriggerAt,
  popupPlacement,
  prefixAt,
  rankCompletions,
  reusablePrefix,
  utf8Offset,
  type CaretBox,
  type RankedCompleteItem,
} from './explorer-complete';

const COMPLETE_THROTTLE_MS = 80;
const COMPLETE_PAGE = 8;
const DOUBLE_SHIFT_MS = 400;
const RECENT_MAX = 30;
const RECENT_KEY = 'bebok.explorer.recent:';
const TABS_KEY = 'bebok.explorer.tabs:';
const TABS_MAX = 20;
const TABS_SAVE_DELAY_MS = 300;
const HISTORY_PAGE = 30;
const BLAME_COMMITS = 25;
const COMPARE_CHAIN_MAX = 10;

/** One line of the blame column (`hash` empty = not attributed by the history). */
export interface BlameLine {
  line: number;
  hash: string;
  short: string;
  author: string;
  subject: string;
  ts: number;
}

/** One open editor tab. `scrollTop` / `cursor` are reserved for restoring the view. */
export interface OpenTab {
  path: string;
  scrollTop?: number;
  cursor?: { line: number; column: number };
}
import { toMarkdownRows, type MarkdownRow } from './explorer-markdown';

interface FsNode {
  name: string;
  path: string;
  is_dir: boolean;
  depth: number;
  expanded: boolean;
}

interface EditorLocation {
  path: string;
  line?: number;
  column?: number;
}

interface DirState {
  entries: FsEntry[];
  loaded: boolean;
  expanded: boolean;
}

/** Files Xdebug can stop in (PHP sources and templates). */
export function isXdebugPath(path: string | null): boolean {
  return !!path && /\.(php\d?|phtml|inc|module|install|theme|profile|ctp)$/i.test(path);
}

/** Documents shown as engine-extracted text (`GET /fs/extract`) instead of the */
export function isExtractedDocPath(path: string | null): boolean {
  return !!path && /\.(docx|xlsx|pptx|odt|rtf|epub)$/i.test(path);
}

/** Strip the `engine GET /fs/extract?… -> 422: ` prefix, keeping status + engine message. */
export function extractErrorMessage(message: string): string {
  return message.replace(/^engine \S+ \S+ -> /, '').trim();
}

@Component({
  selector: 'app-explorer',
  imports: [
    FormsModule,
    HtmlPreviewComponent,
    FindBarComponent,
    ContextMenuDirective,
    FindInFilesComponent,
    GotoDialogComponent,
    ExplorerNavBarComponent,
    PreviewPanel,
    DiffViewComponent,
    DebugPanel,
  ],
  templateUrl: './explorer.html',
  styleUrls: ['./explorer.css', './explorer-debug.css'],
  host: {
    '(document:keydown)': 'onDocumentKeydown($event)',
    '(document:keyup)': 'onDocumentKeyup($event)',
    '(window:blur)': 'gotoArmed.set(false)',
  },
})
export class ExplorerView implements OnInit {
  private readonly engine = inject(EngineClient);
  private readonly route = inject(ActivatedRoute);
  private readonly routeDirectory = toSignal(
    this.route.queryParamMap.pipe(map((params) => params.get('directory'))),
    { initialValue: this.route.snapshot.queryParamMap.get('directory') },
  );
  private readonly i18n = inject(I18nService);
  private readonly selection = inject(ExplorerSelectionStore);
  private readonly project = inject(ProjectSessionsStore);
  private readonly projects = inject(ProjectsStore);
  private readonly events = inject(EventsStore);
  private readonly shell = inject(ShellStore);
  private readonly codeHighlight = inject(CodeHighlightService);
  private readonly menus = inject(ContextMenuService);
  private readonly toasts = inject(ToastStore);
  readonly find = inject(FindStore);
  readonly xdebug = inject(XdebugStore);

  readonly t = this.i18n.t.bind(this.i18n);

  private lastOpenNonce = 0;
  private projectDirSeen: string | null = null;

  constructor() {
    this.menus.register(EXPLORER_FILE_PROVIDER);
    this.menus.register(EXPLORER_PANE_PROVIDER);
    this.menus.register(EXPLORER_EDITOR_PROVIDER);
    this.menus.register(EXPLORER_TREE_PROVIDER);
    effect(() => {
      const dir = this.directory();
      if (dir) {
        untracked(() => this.xdebug.follow(dir));
      }
    });
    effect(() => {
      const s = this.xdebug.session();
      if (s && s.state !== 'stopped') {
        untracked(() => this.debugDockOpen.set(true));
      }
    });
    effect(() => {
      const path = this.activePath();
      untracked(() => {
        if (path && !this.treeSelection().has(path)) {
          this.treeSelection.set(new Set([path]));
          this.treeAnchor = path;
        }
      });
    });
    effect(() => {
      this.directory();
      untracked(() => {
        const path = this.activePath();
        this.treeSelection.set(path ? new Set([path]) : new Set());
        this.treeAnchor = path;
      });
    });
    effect(() => {
      const path = this.selectedPath();
      const dir = this.directory();
      if (this.sidePreview() && path && dir) {
        untracked(() => this.selection.openInPreview(dir, path));
      }
    });
    effect(
      () => {
        const req = this.selection.openRequest();
        const dir = this.directory();
        if (!req || req.nonce === this.lastOpenNonce || dir !== req.directory) {
          return;
        }
        this.lastOpenNonce = req.nonce;
        this.selection.clearOpenRequest();
        if (!req.path) {
          untracked(() => void this.loadRoot());
          return;
        }
        if (req.line !== undefined) {
          void untracked(() =>
            this.navigate({ path: req.path, line: req.line, column: req.column ?? 1 }),
          );
          return;
        }
        void this.openFile({ name: '', path: req.path, is_dir: false, depth: 0, expanded: false });
        void this.revealPath(req.path);
      },
      { allowSignalWrites: true },
    );
    effect(
      () => {
        const wanted = this.routeDirectory();
        if (!wanted || wanted === this.directory()) {
          return;
        }
        this.directory.set(wanted);
        this.resetState();
        void this.loadRoot();
      },
      { allowSignalWrites: true },
    );
    effect(
      () => {
        const dir = this.project.directory();
        if (!dir) {
          return;
        }
        if (this.projectDirSeen === null) {
          this.projectDirSeen = dir;
          return;
        }
        if (dir === this.projectDirSeen) {
          return;
        }
        this.projectDirSeen = dir;
        if (dir === this.directory()) {
          return;
        }
        this.directory.set(dir);
        this.resetState();
        void this.loadRoot();
      },
      { allowSignalWrites: true },
    );
    effect(() => {
      const text = this.editing() ? this.draftContent() : this.fileContent();
      void text;
      requestAnimationFrame(() => this.renderMinimap());
    });
  }

  readonly directory = signal<string | null>(null);
  readonly loading = signal(false);
  readonly error = signal<string | null>(null);
  readonly openTabs = signal<OpenTab[]>([]);
  readonly activePath = signal<string | null>(null);
  readonly selectedPath = computed(() => this.activePath());
  private readonly buffers = new Map<string, { saved: string; draft: string }>();
  readonly pendingClose = signal<string | null>(null);
  private tabsSave: { key: string; value: string } | null = null;
  private tabsSaveTimer: ReturnType<typeof setTimeout> | null = null;
  private restoredDir: string | null = null;
  readonly fileContent = signal<string>('');
  readonly fileLoading = signal(false);
  readonly editing = signal(false);
  readonly draftContent = signal('');
  readonly saving = signal(false);
  readonly dirty = signal(false);
  readonly htmlPreview = signal<string | null>(null);
  readonly inlineMode = signal<'file' | 'folder' | 'rename' | null>(null);
  readonly inlineParent = signal<string>('');
  readonly inlineTarget = signal<string | null>(null);
  readonly inlineName = signal('');
  readonly inlineError = signal<string | null>(null);
  readonly pendingDelete = signal<string | null>(null);
  readonly pendingDeleteIsDir = signal(false);
  readonly deleteRecursive = signal(false);
  readonly mdPreview = signal(false);
  readonly sidePreview = signal(false);
  readonly findInFilesOpen = signal(false);
  readonly findInFilesQuery = signal('');
  readonly findInFilesScopes = signal<string[]>([]);
  readonly treeSelection = signal<ReadonlySet<string>>(new Set());
  private treeAnchor: string | null = null;
  readonly gotoOpen = signal(false);
  readonly gotoTab = signal<GotoTab>('files');
  readonly gotoQuery = signal('');
  readonly recentFiles = signal<string[]>([]);
  private lastShiftAt = 0;
  readonly navBar = viewChild(ExplorerNavBarComponent);
  readonly gotoArmed = signal(false);
  readonly gotoBusy = signal(false);
  readonly gotoChoices = signal<FsDefinitionHit[] | null>(null);
  readonly gotoSymbol = signal('');
  readonly completeItems = signal<RankedCompleteItem[]>([]);
  readonly completeActive = computed(() => this.completeItems()[this.completeIndex()] ?? null);
  private completeSource: FsCompleteItem[] = [];
  readonly kindGlyph = kindGlyph;
  readonly labelSegments = labelSegments;
  readonly completeIndex = signal(0);
  readonly completePos = signal<{ left: number; top?: number; bottom?: number } | null>(null);
  private completeTimer: ReturnType<typeof setTimeout> | null = null;
  private completeSeq = 0;
  private completeAbort: AbortController | null = null;
  private completeSentAt = 0;
  private completeAccepting = false;
  readonly pendingNav = signal<EditorLocation | null>(null);
  private readonly navHistory: EditorLocation[] = [];
  private readonly navForward: EditorLocation[] = [];

  readonly historyOpen = signal(false);
  readonly blameOpen = signal(false);
  readonly fileHistory = signal<GitLogEntry[]>([]);
  readonly historyLoading = signal(false);
  readonly historyHasMore = signal(false);
  readonly fileBlame = signal<BlameLine[]>([]);
  readonly blameLoading = signal(false);
  readonly selectedCommit = signal<GitLogEntry | null>(null);
  readonly commitDiff = signal('');
  readonly commitLoading = signal(false);
  readonly comparing = signal(false);
  readonly workingDiff = signal('');

  readonly editorArea = viewChild<ElementRef<HTMLTextAreaElement>>('editorArea');
  readonly editorLayer = viewChild<ElementRef<HTMLElement>>('editorLayer');
  readonly canGoto = computed(() => supportsGoto(this.selectedPath()));

  private readonly dirs = signal<Record<string, DirState>>({});
  private readonly version = signal(0);

  private resetGitPanes(): void {
    this.historyOpen.set(false);
    this.blameOpen.set(false);
    this.fileHistory.set([]);
    this.historyHasMore.set(false);
    this.fileBlame.set([]);
    this.selectedCommit.set(null);
    this.commitDiff.set('');
    this.clearCompare();
  }

  private resetState(): void {
    this.flushTabs();
    this.changedFiles.set(null);
    if (this.sideMode() === 'changes') queueMicrotask(() => void this.reloadChangedFiles());
    this.restoredDir = null;
    this.openTabs.set([]);
    this.buffers.clear();
    this.pendingClose.set(null);
    this.dirs.set({});
    this.version.update((v) => v + 1);
    this.activePath.set(null);
    this.fileContent.set('');
    this.draftContent.set('');
    this.editing.set(false);
    this.dirty.set(false);
    this.htmlPreview.set(null);
    this.mdPreview.set(false);
    this.gotoChoices.set(null);
    this.pendingNav.set(null);
    this.navHistory.length = 0;
    this.imageData.set(null);
    this.imageMime.set(null);
    this.docPreview.set(null);
    this.docError.set(null);
    this.error.set(null);
    this.cancelInline();
    this.pendingDelete.set(null);
    this.resetGitPanes();
  }

  readonly rows = computed<FsNode[]>(() => {
    this.version();
    const dirs = this.dirs();
    const out: FsNode[] = [];
    this.flatten(dirs, '', 0, out);
    return out;
  });

  readonly selectedName = computed(() => {
    const p = this.selectedPath();
    return p ? p.split(/[\\/]/).pop() || p : null;
  });

  readonly isHtmlSelection = computed(() => {
    const p = this.selectedPath();
    return !!p && /\.html?$/i.test(p);
  });

  readonly isMarkdownSelection = computed(() => {
    const p = this.selectedPath();
    return !!p && /\.(md|markdown)$/i.test(p);
  });

  readonly imageData = signal<string | null>(null);
  readonly imageMime = signal<string | null>(null);
  readonly isImageSelection = computed(() => this.imageData() !== null);

  readonly docPreview = signal<FsExtractResponse | null>(null);
  readonly docError = signal<string | null>(null);
  readonly isDocSelection = computed(() => isExtractedDocPath(this.selectedPath()));
  readonly imageUrl = computed(() => {
    const data = this.imageData();
    const mime = this.imageMime();
    if (!data || !mime) {
      return '';
    }
    return `data:${mime};base64,${data}`;
  });

  readonly markdownRows = computed<MarkdownRow[]>(() =>
    this.isMarkdownSelection()
      ? toMarkdownRows(this.editing() ? this.draftContent() : this.fileContent())
      : [],
  );

  readonly highlightedFileContent = computed(() =>
    this.codeHighlight.highlight(this.fileContent(), { filename: this.selectedPath() }),
  );

  readonly highlightedDraft = computed(() => {
    const text = this.draftContent();
    const { html } = this.codeHighlight.highlight(text, { filename: this.selectedPath() });
    return text.endsWith('\n') || text === '' ? `${html} ` : html;
  });

  readonly draftLineNumbers = computed(() => lineNumbersFor(this.draftContent()));
  readonly fileLineNumbers = computed(() => lineNumbersFor(this.fileContent()));
  readonly gutterEl = viewChild<ElementRef<HTMLElement>>('gutterEl');

  readonly gitHunks = signal<GitLineChanges>(emptyChanges());
  readonly gitRawHunks = signal<FileDiffHunk[]>([]);
  readonly hunkDialog = signal<{
    line: number;
    kind: 'added' | 'removed' | 'modified';
    oldLines: string[];
    newLines: string[];
    pureAdd: boolean;
    loading: boolean;
  } | null>(null);
  readonly gutterOn = signal<boolean>(this.readGutterPref());
  private gitUnsub: (() => void) | null = null;
  private gitSeq = 0;

  readonly sideMode = signal<'project' | 'changes'>('project');
  readonly changedFiles = signal<GitFileStatus[] | null>(null);
  readonly changesLoading = signal(false);
  readonly changesNoRepo = signal(false);
  private changesSeq = 0;

  setSideMode(mode: 'project' | 'changes'): void {
    this.sideMode.set(mode);
    if (mode === 'changes') {
      void this.reloadChangedFiles();
    }
  }

  async reloadChangedFiles(): Promise<void> {
    const seq = ++this.changesSeq;
    const id = this.matchProjectId(this.directory());
    if (!id) {
      this.changesNoRepo.set(true);
      this.changedFiles.set([]);
      return;
    }
    this.changesNoRepo.set(false);
    this.changesLoading.set(true);
    try {
      const st = await this.engine.gitStatus(id);
      if (seq !== this.changesSeq) return;
      const seen = new Set<string>();
      this.changedFiles.set(
        st.files.filter((f) => (seen.has(f.path) ? false : (seen.add(f.path), true))),
      );
    } catch (err) {
      if (seq !== this.changesSeq) return;
      this.changedFiles.set([]);
      this.error.set(this.describe(err));
    } finally {
      if (seq === this.changesSeq) this.changesLoading.set(false);
    }
  }

  changeCode(f: GitFileStatus): string {
    if (f.untracked) return 'U';
    const c = (f.y && f.y !== ' ' ? f.y : f.x).trim();
    return c || 'M';
  }

  changeName(path: string): string {
    const i = path.lastIndexOf('/');
    return i >= 0 ? path.slice(i + 1) : path;
  }

  changeDir(path: string): string {
    const i = path.lastIndexOf('/');
    return i >= 0 ? path.slice(0, i) : '';
  }

  openChanged(f: GitFileStatus): void {
    if (f.x === 'D' || f.y === 'D') return;
    void this.requestOpen({ path: f.path });
  }

  async locateInTree(path: string): Promise<void> {
    this.sideMode.set('project');
    await this.revealPath(path);
    if (this.selectedPath() !== path) void this.requestOpen({ path });
    setTimeout(() => {
      const rows = document.querySelectorAll<HTMLElement>('.explorer .tree-row[data-path]');
      for (const el of Array.from(rows)) {
        if (el.dataset['path'] === path) {
          el.scrollIntoView({ block: 'center' });
          el.classList.add('is-located');
          setTimeout(() => el.classList.remove('is-located'), 1200);
          break;
        }
      }
    }, 0);
  }

  private readGutterPref(): boolean {
    try {
      return localStorage.getItem('bebok.explorer.gutter') !== 'off';
    } catch {
      return true;
    }
  }

  toggleGutter(): void {
    const next = !this.gutterOn();
    this.gutterOn.set(next);
    try {
      localStorage.setItem('bebok.explorer.gutter', next ? 'on' : 'off');
    } catch { }
  }

  gutterClass(line: number): string {
    if (!this.gutterOn()) return '';
    const ch = this.gitHunks();
    if (ch.added.has(line)) return 'gutter-add';
    if (ch.removed.has(line)) return 'gutter-del';
    if (ch.modified.has(line)) return 'gutter-mod';
    return '';
  }

  readonly debugDockOpen = signal<boolean>(this.readDockPref());
  readonly debugDockHeight = signal<number>(this.readDockHeight());
  private dockDrag: { id: number; y: number; h: number } | null = null;

  readonly fileBreakpoints = computed(() => this.xdebug.breakpointsFor(this.selectedPath()));
  readonly execLine = computed<number | null>(() => {
    const loc = this.xdebug.currentLocation();
    return loc && loc.file && loc.file === this.selectedPath() ? loc.line : null;
  });
  readonly breakpointsOn = computed(
    () => this.xdebug.enabled() && isXdebugPath(this.selectedPath()),
  );

  debugGutterClass(line: number): string {
    let cls = '';
    const bp = this.fileBreakpoints().get(line);
    if (bp) {
      cls += bp.enabled ? (bp.condition ? ' bp bp-cond' : ' bp') : ' bp bp-off';
    }
    if (this.execLine() === line) {
      cls += ' bp-exec';
    }
    if (this.breakpointsOn()) {
      cls += ' bp-zone';
    }
    return cls;
  }

  onGutterClick(event: MouseEvent, line: number): void {
    const path = this.selectedPath();
    if (this.breakpointsOn() && path && !event.altKey) {
      void this.xdebug.toggleBreakpoint(path, line);
      return;
    }
    void this.openHunkDialog(line);
  }

  gutterTitle(line: number): string | null {
    const bp = this.fileBreakpoints().get(line);
    if (bp?.condition) {
      return `${this.t('xdebug.condition')}: ${bp.condition}`;
    }
    return this.breakpointsOn() ? this.t('xdebug.gutterHint') : null;
  }

  toggleDebugDock(): void {
    const next = !this.debugDockOpen();
    this.debugDockOpen.set(next);
    try {
      localStorage.setItem('bebok.explorer.debugDock', next ? 'on' : 'off');
    } catch { }
  }

  private readDockPref(): boolean {
    try {
      return localStorage.getItem('bebok.explorer.debugDock') === 'on';
    } catch {
      return false;
    }
  }

  private readDockHeight(): number {
    try {
      const v = Number(localStorage.getItem('bebok.explorer.debugDockHeight'));
      return Number.isFinite(v) && v >= 120 ? Math.min(v, 900) : 280;
    } catch {
      return 280;
    }
  }

  onDockResizeStart(event: PointerEvent): void {
    event.preventDefault();
    (event.target as HTMLElement).setPointerCapture(event.pointerId);
    this.dockDrag = { id: event.pointerId, y: event.clientY, h: this.debugDockHeight() };
  }

  onDockResizeMove(event: PointerEvent): void {
    const d = this.dockDrag;
    if (!d || d.id !== event.pointerId) return;
    const max = Math.max(160, window.innerHeight - 160);
    this.debugDockHeight.set(Math.min(max, Math.max(120, d.h - (event.clientY - d.y))));
  }

  onDockResizeEnd(event: PointerEvent): void {
    const d = this.dockDrag;
    if (!d || d.id !== event.pointerId) return;
    (event.target as HTMLElement).releasePointerCapture(event.pointerId);
    this.dockDrag = null;
    try {
      localStorage.setItem('bebok.explorer.debugDockHeight', String(this.debugDockHeight()));
    } catch { }
  }

  private matchProjectId(directory: string | null): string | null {
    if (!directory) return null;
    const direct = this.projects.findByPath(directory);
    if (direct) return direct.id;
    const normalized = directory.replace(/\\/g, '/');
    const marker = '/.bebok/worktrees/';
    const idx = normalized.indexOf(marker);
    if (idx > 0) {
      return this.projects.findByPath(normalized.slice(0, idx))?.id ?? null;
    }
    return null;
  }

  async reloadChangedLines(): Promise<void> {
    const seq = ++this.gitSeq;
    if (!this.gutterOn()) {
      this.gitHunks.set(emptyChanges());
      this.gitRawHunks.set([]);
      return;
    }
    const dir = this.directory();
    const path = this.selectedPath();
    if (!dir || !path) {
      this.gitHunks.set(emptyChanges());
      this.gitRawHunks.set([]);
      return;
    }
    const id = this.matchProjectId(dir);
    if (!id) {
      this.gitHunks.set(emptyChanges());
      this.gitRawHunks.set([]);
      return;
    }
    try {
      const hunks = await this.engine.gitFileDiff(id, path);
      if (seq !== this.gitSeq) return;
      this.gitRawHunks.set(hunks);
      this.gitHunks.set(hunksToLineChanges(hunks));
    } catch {
      if (seq === this.gitSeq) {
        this.gitRawHunks.set([]);
        this.gitHunks.set(emptyChanges());
      }
    }
  }

  hunkForLine(line: number): FileDiffHunk | null {
    for (const h of this.gitRawHunks()) {
      const ns = h.newStart ?? h.new_start ?? 0;
      const nl = h.newLines ?? h.new_lines ?? 0;
      if (nl <= 0) {
        if (line === Math.max(1, ns)) return h;
      } else if (line >= ns && line < ns + nl) {
        return h;
      }
    }
    return null;
  }

  async openHunkDialog(line: number): Promise<void> {
    if (!this.gutterOn()) return;
    const hunk = this.hunkForLine(line);
    if (!hunk) return;
    const ch = this.gitHunks();
    const kind: 'added' | 'removed' | 'modified' = ch.added.has(line)
      ? 'added'
      : ch.removed.has(line)
        ? 'removed'
        : 'modified';
    const ol = hunk.oldLines ?? hunk.old_lines ?? 0;
    const nl = hunk.newLines ?? hunk.new_lines ?? 0;
    const pureAdd = ol <= 0;
    const current = (this.editing() ? this.draftContent() : this.fileContent()).split('\n');
    const newStart = hunk.newStart ?? hunk.new_start ?? 1;
    const newLines =
      nl <= 0
        ? []
        : current.slice(Math.max(0, newStart - 1), newStart - 1 + nl);
    this.hunkDialog.set({ line, kind, oldLines: [], newLines, pureAdd, loading: !pureAdd });
    if (pureAdd) return;
    const dir = this.directory();
    const path = this.selectedPath();
    const id = this.matchProjectId(dir);
    if (!dir || !path || !id) {
      this.hunkDialog.update((d) => (d ? { ...d, loading: false } : d));
      return;
    }
    try {
      const res = await this.engine.gitFileContent(id, path, 'HEAD');
      const head = (res.content ?? '').split('\n');
      const oldStart = hunk.oldStart ?? hunk.old_start ?? 1;
      const start = Math.max(0, oldStart - 1);
      const oldLines = head.slice(start, start + ol);
      this.hunkDialog.update((d) => (d && d.line === line ? { ...d, oldLines, loading: false } : d));
    } catch (err) {
      this.error.set(this.describe(err));
      this.hunkDialog.update((d) => (d && d.line === line ? { ...d, loading: false } : d));
    }
  }

  closeHunkDialog(): void {
    this.hunkDialog.set(null);
  }

  restoreHunkFragment(): void {
    const dlg = this.hunkDialog();
    if (!dlg || dlg.pureAdd || dlg.loading) return;
    const hunk = this.hunkForLine(dlg.line);
    if (!hunk) return;
    const nl = hunk.newLines ?? hunk.new_lines ?? 0;
    if (nl <= 0) return;
    const text = this.editing() ? this.draftContent() : this.fileContent();
    const lines = text.split('\n');
    const newStart = hunk.newStart ?? hunk.new_start ?? 1;
    const start = Math.max(0, newStart - 1);
    lines.splice(start, nl, ...dlg.oldLines);
    const next = lines.join('\n');
    if (this.editing()) {
      this.onDraftChange(next);
    } else {
      this.draftContent.set(next);
      this.fileContent.set(next);
      this.dirty.set(false);
      void this.saveEdit();
    }
    this.closeHunkDialog();
    void this.reloadChangedLines();
  }

  readonly minimapCanvas = viewChild<ElementRef<HTMLCanvasElement>>('minimapCanvas');
  readonly minimapCanvasRO = viewChild<ElementRef<HTMLCanvasElement>>('minimapCanvasRO');
  readonly minimapViewportTop = signal(0);
  readonly minimapViewportHeight = signal(20);
  private minimapDragging = false;

  async ngOnInit(): Promise<void> {
    this.directory.set(
      this.route.snapshot.queryParamMap.get('directory') ?? this.engine.readLastDirectory(),
    );
    // '' = no project picked yet, so the first pick counts as a change.
    this.projectDirSeen = this.project.directory() ?? '';
    if (!this.engine.connected()) {
      try {
        await this.engine.connect();
      } catch (err) {
        this.error.set(this.describe(err));
        return;
      }
    }
    await this.loadRoot();
    this.gitUnsub = this.events.onEvent((ev) => {
      if (ev.type === 'git.changed') {
        void this.reloadChangedLines();
        if (this.sideMode() === 'changes') void this.reloadChangedFiles();
      }
    });
    this.events.start();
    void this.reloadChangedLines();
  }

  async loadRoot(): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      this.error.set(this.i18n.t('explorer.noDirectory'));
      return;
    }
    this.loading.set(true);
    this.error.set(null);
    this.recentFiles.set(readRecent(dir));
    if (this.restoredDir !== dir) {
      this.restoredDir = dir;
      this.restoreTabs(dir);
    }
    try {
      const res = await this.engine.fsTree(dir);
      this.dirs.update((d) => ({
        ...d,
        '': { entries: res.entries, loaded: true, expanded: true },
      }));
      this.version.update((v) => v + 1);
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.loading.set(false);
    }
  }

  async toggle(node: FsNode): Promise<void> {
    if (!node.is_dir) {
      await this.requestOpen({ path: node.path });
      return;
    }
    const state = this.dirs()[node.path];
    const dir = this.directory();
    if (!dir) {
      return;
    }
    if (state?.loaded) {
      this.dirs.update((d) => ({
        ...d,
        [node.path]: { ...state, expanded: !state.expanded },
      }));
      this.version.update((v) => v + 1);
      return;
    }
    try {
      const res = await this.engine.fsTree(dir, node.path);
      this.dirs.update((d) => ({
        ...d,
        [node.path]: { entries: res.entries, loaded: true, expanded: true },
      }));
      this.version.update((v) => v + 1);
    } catch (err) {
      this.error.set(this.describe(err));
    }
  }

  async revealPath(path: string): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    const segments = path.split('/').filter((s) => s.length > 0);
    segments.pop();
    let ancestor = '';
    for (const segment of segments) {
      ancestor = ancestor ? `${ancestor}/${segment}` : segment;
      const state = this.dirs()[ancestor];
      if (state?.loaded) {
        if (!state.expanded) {
          this.dirs.update((d) => ({ ...d, [ancestor]: { ...state, expanded: true } }));
          this.version.update((v) => v + 1);
        }
        continue;
      }
      try {
        const res = await this.engine.fsTree(dir, ancestor);
        this.dirs.update((d) => ({
          ...d,
          [ancestor]: { entries: res.entries, loaded: true, expanded: true },
        }));
        this.version.update((v) => v + 1);
      } catch {
        return;
      }
    }
  }

  async openFile(node: FsNode): Promise<void> {
    const dir = this.directory();
    if (!dir || !node.path) {
      return;
    }
    this.stashActive();
    this.addTab(node.path);
    this.resetGitPanes();
    this.find.closeFind();
    this.htmlPreview.set(null);
    this.mdPreview.set(false);
    this.gotoChoices.set(null);
    this.error.set(null);
    this.docPreview.set(null);
    this.docError.set(null);
    const kept = this.buffers.get(node.path);
    this.buffers.delete(node.path);
    const isDoc = isExtractedDocPath(node.path);
    if (kept && kept.draft !== kept.saved && !isImagePath(node.path) && !isDoc) {
      this.fileContent.set(kept.saved);
      this.draftContent.set(kept.draft);
      this.imageData.set(null);
      this.imageMime.set(null);
      this.editing.set(true);
      this.dirty.set(true);
      return;
    }
    this.editing.set(false);
    this.dirty.set(false);
    this.fileLoading.set(true);
    if (isDoc) {
      this.fileContent.set('');
      this.draftContent.set('');
      this.imageData.set(null);
      this.imageMime.set(null);
      try {
        const res = await this.engine.fsExtract(dir, node.path);
        if (this.selectedPath() === node.path) {
          this.docPreview.set(res);
        }
        this.rememberRecent(node.path);
      } catch (err) {
        if (this.selectedPath() === node.path) {
          this.docError.set(extractErrorMessage(this.describe(err)));
        }
      } finally {
        this.fileLoading.set(false);
      }
      return;
    }
    try {
      if (isImagePath(node.path)) {
        const res = await this.engine.fsFileBinary(dir, node.path);
        this.imageData.set(res.content);
        this.imageMime.set(res.media_type ?? 'image/png');
        this.fileContent.set('');
        this.draftContent.set('');
      } else {
        const res = await this.engine.fsFile(dir, node.path);
        this.fileContent.set(res.content);
        this.draftContent.set(res.content);
        this.imageData.set(null);
        this.imageMime.set(null);
        this.editing.set(true);
      }
      this.rememberRecent(node.path);
    } catch (err) {
      this.fileContent.set('');
      this.imageData.set(null);
      this.imageMime.set(null);
      this.error.set(this.describe(err));
    } finally {
      this.fileLoading.set(false);
    }
    void this.reloadChangedLines();
  }

  onRowClick(event: MouseEvent, node: FsNode): void {
    if (event.shiftKey && this.treeAnchor) {
      const rows = this.rows();
      const a = rows.findIndex((r) => r.path === this.treeAnchor);
      const b = rows.findIndex((r) => r.path === node.path);
      if (a >= 0 && b >= 0) {
        const [from, to] = a <= b ? [a, b] : [b, a];
        const range = rows.slice(from, to + 1).map((r) => r.path);
        const base = event.ctrlKey || event.metaKey ? [...this.treeSelection()] : [];
        this.treeSelection.set(new Set([...base, ...range]));
        return;
      }
    }
    if (event.ctrlKey || event.metaKey) {
      const next = new Set(this.treeSelection());
      if (next.has(node.path)) {
        next.delete(node.path);
      } else {
        next.add(node.path);
      }
      this.treeSelection.set(next);
      this.treeAnchor = node.path;
      return;
    }
    this.treeSelection.set(new Set([node.path]));
    this.treeAnchor = node.path;
    if (!node.is_dir) {
      void this.requestOpen({ path: node.path });
    }
  }

  onTwistyClick(event: MouseEvent, node: FsNode): void {
    if (!node.is_dir) {
      return;
    }
    event.stopPropagation();
    void this.toggle(node);
  }

  onRowDblClick(node: FsNode): void {
    if (node.is_dir) {
      void this.toggle(node);
    }
  }

  treeSearchScopes(): string[] {
    const sel = [...this.treeSelection()];
    const dirs = new Set(this.rows().filter((r) => r.is_dir).map((r) => r.path));
    const isDir = (p: string): boolean => dirs.has(p) || this.dirs()[p] !== undefined;
    const picked = sel.filter((p) => isDir(p) || sel.length > 1);
    return picked
      .filter((p) => !picked.some((q) => q !== p && p.startsWith(`${q}/`)))
      .sort();
  }

  onRowContextMenu(event: MouseEvent, node: FsNode): void {
    if (node.is_dir || !/\.html?$/i.test(node.path)) {
      return;
    }
    event.preventDefault();
    void this.openFile(node).then(() => {
      if (this.selectedPath() === node.path) {
        this.htmlPreview.set(this.fileContent());
      }
    });
  }

  fileMenuData(node: FsNode): ExplorerFilePayload {
    return {
      path: node.path,
      name: node.name,
      isDir: node.is_dir,
      expanded: node.expanded,
      actions: {
        open: () => void this.toggle(node),
        toggleExpand: () => void this.toggle(node),
        openInPreview: () => {
          if (node.is_dir) {
            return;
          }
          void this.openFile(node).then(() => this.openInPreview());
        },
        startEdit: () => {
          if (node.is_dir) {
            return;
          }
          if (this.selectedPath() !== node.path) {
            void this.openFile(node).then(() => this.startEdit());
          } else {
            this.startEdit();
          }
        },
        copyPath: () => void this.menus.copyText(node.path),
        copyName: () => void this.menus.copyText(node.name),
        copyRelativePath: () => void this.menus.copyText(node.path),
        newFile: () => this.beginInline('file', node.is_dir ? node.path : parentOf(node.path)),
        newFolder: () => this.beginInline('folder', node.is_dir ? node.path : parentOf(node.path)),
        startRename: () => this.beginInline('rename', parentOf(node.path), node.path),
        requestDelete: () => this.requestDelete(node),
        findInPath: node.is_dir
          ? () => {
              const scopes = this.treeSelection().has(node.path)
                ? this.treeSearchScopes()
                : [node.path];
              this.openFindInFiles(undefined, scopes);
            }
          : undefined,
      },
    };
  }

  paneMenuData(): ExplorerPanePayload {
    return {
      path: this.selectedPath(),
      isHtml: this.isHtmlSelection(),
      actions: {
        openInPreview: () => this.openInPreview(),
        startEdit: () => this.startEdit(),
        copyPath: () => void this.menus.copyText(this.selectedPath() ?? ''),
        copyContent: () => void this.menus.copyText(this.fileContent()),
        copyRelativePath: () => void this.menus.copyText(this.selectedPath() ?? ''),
        revealInTree: () => {
          const p = this.selectedPath();
          if (p) {
            void this.revealPath(p);
          }
        },
      },
    };
  }

  treeMenuData(): ExplorerTreePayload {
    return {
      actions: {
        newFile: () => this.beginInline('file', ''),
        newFolder: () => this.beginInline('folder', ''),
        refresh: () => void this.loadRoot(),
        expandAll: () => void this.expandAll(),
        collapseAll: () => this.collapseAll(),
        findInFiles: () => this.openFindInFiles(),
      },
    };
  }

  private async expandAll(): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    if (!this.dirs()['']?.loaded) {
      await this.loadRoot();
    }
    const queue = Object.keys(this.dirs()).filter((p) => !this.dirs()[p]?.loaded);
    const seen = new Set<string>(queue);
    let guard = 0;
    while (queue.length > 0 && guard++ < 500) {
      const path = queue.shift()!;
      try {
        const res = await this.engine.fsTree(dir, path || undefined);
        this.dirs.update((d) => ({
          ...d,
          [path]: { entries: res.entries, loaded: true, expanded: true },
        }));
        for (const child of res.entries) {
          if (child.is_dir && !seen.has(child.path)) {
            seen.add(child.path);
            queue.push(child.path);
          }
        }
      } catch {
      }
    }
    this.dirs.update((d) =>
      Object.fromEntries(Object.entries(d).map(([k, v]) => [k, { ...v, expanded: true }])),
    );
    this.version.update((v) => v + 1);
  }

  private collapseAll(): void {
    this.dirs.update((d) =>
      Object.fromEntries(
        Object.entries(d).map(([k, v]) => [k, { ...v, expanded: k === '' }]),
      ),
    );
    this.version.update((v) => v + 1);
  }

  onPreviewContextMenu(event: MouseEvent): void {
    if (!this.isHtmlSelection() || this.fileLoading()) {
      return;
    }
    event.preventDefault();
    this.htmlPreview.set(this.htmlPreview() === null ? this.draftContent() : null);
  }

  openInPreview(): void {
    const dir = this.directory();
    const path = this.selectedPath();
    if (!dir || !path) {
      return;
    }
    if (!this.shell.rightDrawerPanels().preview) {
      this.shell.toggleRightDrawerPanel('preview');
    }
    this.selection.openInPreview(dir, path);
    if (!this.sidePreview()) {
      this.sidePreview.set(true);
    }
  }

  setViewMode(mode: 'code' | 'history' | 'blame'): void {
    this.historyOpen.set(mode === 'history');
    this.blameOpen.set(mode === 'blame');
    const path = this.selectedPath();
    if (!path) {
      return;
    }
    if (mode === 'history') {
      this.selectedCommit.set(null);
      this.commitDiff.set('');
      this.clearCompare();
      void this.loadFileHistory(path);
    } else if (mode === 'blame') {
      void this.loadFileBlame(path);
    }
  }

  async loadFileHistory(path: string): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    const id = this.matchProjectId(dir);
    if (!id) {
      this.fileHistory.set([]);
      this.historyHasMore.set(false);
      return;
    }
    this.historyLoading.set(true);
    this.error.set(null);
    try {
      const res = await this.engine.gitLog(id, HISTORY_PAGE, 0, path);
      if (this.selectedPath() !== path) {
        return;
      }
      this.fileHistory.set(res.entries);
      this.historyHasMore.set(res.has_more);
    } catch (err) {
      this.fileHistory.set([]);
      this.historyHasMore.set(false);
      this.error.set(this.describe(err));
    } finally {
      this.historyLoading.set(false);
    }
  }

  async loadMoreHistory(): Promise<void> {
    const dir = this.directory();
    const path = this.selectedPath();
    if (!dir || !path || this.historyLoading() || !this.historyHasMore()) {
      return;
    }
    const id = this.matchProjectId(dir);
    if (!id) {
      return;
    }
    this.historyLoading.set(true);
    try {
      const res = await this.engine.gitLog(id, HISTORY_PAGE, this.fileHistory().length, path);
      if (this.selectedPath() !== path) {
        return;
      }
      this.fileHistory.update((rows) => [...rows, ...res.entries]);
      this.historyHasMore.set(res.has_more);
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.historyLoading.set(false);
    }
  }

  async showCommit(entry: GitLogEntry): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    const id = this.matchProjectId(dir);
    if (!id) {
      return;
    }
    this.selectedCommit.set(entry);
    this.clearCompare();
    this.commitLoading.set(true);
    this.commitDiff.set('');
    try {
      const show = await this.engine.gitShow(id, entry.hash, this.selectedPath());
      if (this.selectedCommit()?.hash !== entry.hash) {
        return;
      }
      this.commitDiff.set(show.diff);
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.commitLoading.set(false);
    }
  }

  async compareWithWorking(): Promise<void> {
    const dir = this.directory();
    const path = this.selectedPath();
    const entry = this.selectedCommit();
    if (!dir || !path || !entry) {
      return;
    }
    this.commitLoading.set(true);
    this.workingDiff.set('');
    this.comparing.set(true);
    try {
      const working = this.editing() ? this.draftContent() : this.fileContent();
      const label = `@${entry.hash.slice(0, 7)}`;
      const id = this.matchProjectId(dir);
      let done = false;
      if (id) {
        try {
          const hunks = await this.engine.gitFileDiff(id, path, entry.hash);
          if (this.selectedPath() !== path || this.selectedCommit()?.hash !== entry.hash) {
            return;
          }
          if (hunks.length === 0) {
            this.workingDiff.set('');
            done = true;
          } else if (hunks.every((h) => ((h.oldLines ?? h.old_lines ?? 0) === 0))) {
            const drop = new Set<number>();
            for (const h of hunks) {
              const hs = (h.newStart ?? h.new_start ?? 1);
              for (let i = 0; i < (h.newLines ?? h.new_lines ?? 0); i++) {
                drop.add(hs + i);
              }
            }
            const before = working
              .split('\n')
              .filter((_, i) => !drop.has(i + 1))
              .join('\n');
            this.workingDiff.set(unifiedDiff(before, working, label, path, 3));
            done = true;
          }
        } catch {
        }
      }
      if (!done) {
        const rows = this.fileHistory();
        const idx = rows.findIndex((row) => row.hash === entry.hash);
        const chain = [...(idx > 0 ? rows.slice(0, idx) : []), entry].slice(0, COMPARE_CHAIN_MAX);
        let content = working;
        const cid = this.matchProjectId(dir);
        if (!cid) {
          this.error.set(this.describe(new Error('explorer.noProject')));
          return;
        }
        for (const commit of chain) {
          const show = await this.engine.gitShow(cid, commit.hash, path);
          content = reverseApply(content, parseFileDiff(show.diff, path).hunks);
        }
        const caretLabel = `@${entry.hash.slice(0, 7)}^`;
        this.workingDiff.set(unifiedDiff(content, working, caretLabel, path, 3));
      }
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.commitLoading.set(false);
    }
  }

  async loadFileBlame(path: string): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    this.blameLoading.set(true);
    this.error.set(null);
    try {
      const id = this.matchProjectId(dir);
      if (id) {
        try {
          const rows = await this.engine.gitFileBlame(id, path);
          if (this.selectedPath() !== path) {
            return;
          }
          this.fileBlame.set(
            rows.map((row) => {
              const uncommitted = !row.hash || /^0+$/.test(row.hash);
              return {
                line: row.line,
                hash: uncommitted ? '' : row.hash,
                short: uncommitted ? '' : row.hash.slice(0, 7),
                author: row.author ?? '',
                subject: row.summary ?? '',
                ts: row.ts ?? 0,
              };
            }),
          );
          return;
        } catch {
        }
      }
      await this.loadFileBlameBestEffort(path);
    } finally {
      this.blameLoading.set(false);
    }
  }

  private async loadFileBlameBestEffort(path: string): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    const id = this.matchProjectId(dir);
    if (!id) {
      return;
    }
    try {
      const total = Math.max(1, (this.fileContent() || this.draftContent()).split('\n').length);
      const log = await this.engine.gitLog(id, BLAME_COMMITS, 0, path);
      const owners: (GitLogEntry | null)[] = new Array<GitLogEntry | null>(total).fill(null);
      let remaining = total;
      for (const entry of log.entries) {
        if (remaining <= 0 || this.selectedPath() !== path) {
          break;
        }
        const show = await this.engine.gitShow(id, entry.hash, path);
        for (const line of parseFileDiff(show.diff, path).added) {
          if (line >= 1 && line <= total && !owners[line - 1]) {
            owners[line - 1] = entry;
            remaining--;
          }
        }
      }
      if (this.selectedPath() !== path) {
        return;
      }
      this.fileBlame.set(
        owners.map((owner, i) => ({
          line: i + 1,
          hash: owner?.hash ?? '',
          short: owner ? owner.hash.slice(0, 7) : '',
          author: owner?.author ?? '',
          subject: owner?.subject ?? '',
          ts: owner?.ts ?? 0,
        })),
      );
    } catch (err) {
      this.fileBlame.set([]);
      this.error.set(this.describe(err));
    } finally {
      this.blameLoading.set(false);
    }
  }

  clearCompare(): void {
    this.comparing.set(false);
    this.workingDiff.set('');
  }

  readonly blameText = computed(() => {
    const rows = this.fileBlame();
    const total = this.fileLineNumbers().split('\n').length;
    const out: string[] = [];
    for (let i = 0; i < total; i++) {
      out.push(this.blameLabel(rows[i]));
    }
    return out.join('\n');
  });

  blameLabel(row: BlameLine | undefined): string {
    if (!row || !row.hash) {
      return this.i18n.t('explorer.blameUnknown');
    }
    return `${row.short} ${row.author}`;
  }

  formatCommitDate(ts: number): string {
    if (!ts) {
      return '';
    }
    return new Date(ts * 1000).toLocaleString(this.i18n.lang(), {
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
    });
  }

  openGoto(tab: GotoTab): void {
    if (!this.directory()) {
      return;
    }
    if (!this.gotoOpen()) {
      const area = this.editorArea()?.nativeElement;
      let prefill = '';
      if (area && area.selectionEnd > area.selectionStart) {
        prefill = area.value.slice(area.selectionStart, area.selectionEnd);
      }
      this.gotoQuery.set(prefill.includes('\n') ? '' : prefill.trim().slice(0, 200));
      this.findInFilesOpen.set(false);
    }
    this.gotoTab.set(tab);
    this.gotoOpen.set(true);
  }

  async onGotoOpen(target: GotoTarget): Promise<void> {
    this.gotoOpen.set(false);
    if (target.line !== undefined) {
      await this.jumpTo({
        path: target.path,
        line: target.line,
        column: target.column ?? 1,
        kind: '',
        snippet: '',
      });
      return;
    }
    const from = this.currentLocation();
    if (from && target.path !== from.path) {
      this.navHistory.push(from);
      if (this.navHistory.length > 50) {
        this.navHistory.shift();
      }
    }
    await this.requestOpen({ path: target.path });
  }

  async onNavOpen(path: string): Promise<void> {
    await this.onGotoOpen({ path });
  }

  onNavReveal(path: string): void {
    if (path) {
      void this.revealPath(this.selectedPath() === path ? path : `${path}/_`);
    }
  }

  private rememberRecent(path: string): void {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    const next = [path, ...this.recentFiles().filter((p) => p !== path)].slice(0, RECENT_MAX);
    this.recentFiles.set(next);
    try {
      localStorage.setItem(RECENT_KEY + dir, JSON.stringify(next));
    } catch {
    }
  }

  openFindInFiles(query?: string, scopes: string[] = this.treeSearchScopes()): void {
    if (!this.directory()) {
      return;
    }
    this.findInFilesScopes.set(scopes);
    const area = this.editorArea()?.nativeElement;
    let prefill = '';
    if (query) {
      prefill = query;
    } else if (area && area.selectionEnd > area.selectionStart) {
      prefill = area.value.slice(area.selectionStart, area.selectionEnd);
    } else if (area && this.editing()) {
      prefill = symbolAt(area.value, area.selectionStart ?? 0) ?? '';
    }
    this.findInFilesQuery.set(prefill.includes('\n') ? '' : prefill.slice(0, 200));
    this.findInFilesOpen.set(true);
  }

  async onFindInFilesOpen(target: FindInFilesTarget): Promise<void> {
    this.findInFilesOpen.set(false);
    await this.jumpTo({ ...target, kind: '', snippet: '' });
  }

  startEdit(): void {
    if (this.isImageSelection() || this.isDocSelection()) {
      return;
    }
    if (!this.editing()) {
      this.draftContent.set(this.fileContent());
      this.dirty.set(false);
      this.editing.set(true);
    }
    this.htmlPreview.set(null);
    this.mdPreview.set(false);
    setTimeout(() => this.editorArea()?.nativeElement.focus());
  }

  cancelEdit(): void {
    this.draftContent.set(this.fileContent());
    this.dirty.set(false);
  }

  onDraftChange(value: string): void {
    this.draftContent.set(value);
    this.dirty.set(value !== this.fileContent());
  }

  async saveEdit(): Promise<void> {
    const dir = this.directory();
    const path = this.selectedPath();
    if (!dir || !path || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.error.set(null);
    try {
      await this.engine.fsFileWrite(dir, path, this.draftContent());
      this.fileContent.set(this.draftContent());
      this.dirty.set(false);
      void this.reloadChangedLines();
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  async requestOpen(loc: EditorLocation): Promise<void> {
    await this.navigate(loc);
  }

  async saveAndContinue(): Promise<void> {
    const closing = this.pendingClose();
    if (closing) {
      await this.saveAndClose(closing);
      return;
    }
    const loc = this.pendingNav();
    await this.saveEdit();
    if (this.dirty()) {
      return;
    }
    this.pendingNav.set(null);
    if (loc) {
      await this.navigate(loc);
    }
  }

  async discardAndContinue(): Promise<void> {
    const closing = this.pendingClose();
    if (closing) {
      this.pendingClose.set(null);
      this.dropTabs((p) => p === closing);
      return;
    }
    const loc = this.pendingNav();
    this.pendingNav.set(null);
    this.cancelEdit();
    if (loc) {
      await this.navigate(loc);
    }
  }

  cancelNav(): void {
    this.pendingNav.set(null);
    this.pendingClose.set(null);
  }

  private fileNode(path: string): FsNode {
    return { name: '', path, is_dir: false, depth: 0, expanded: false };
  }

  tabName(path: string): string {
    return path.slice(path.lastIndexOf('/') + 1);
  }

  isTabDirty(path: string): boolean {
    if (path === this.activePath()) {
      return this.dirty();
    }
    const buf = this.buffers.get(path);
    return !!buf && buf.draft !== buf.saved;
  }

  private stashActive(): void {
    const path = this.activePath();
    if (!path || this.fileLoading() || this.imageData() !== null) {
      return;
    }
    this.buffers.set(path, { saved: this.fileContent(), draft: this.draftContent() });
  }

  private addTab(path: string): void {
    let tabs = this.openTabs();
    if (!tabs.some((t) => t.path === path)) {
      if (tabs.length >= TABS_MAX) {
        const victim = tabs.find((t) => !this.isTabDirty(t.path));
        if (victim) {
          tabs = tabs.filter((t) => t !== victim);
          this.buffers.delete(victim.path);
        }
      }
      this.openTabs.set([...tabs, { path }]);
    }
    this.activePath.set(path);
    this.persistTabs();
  }

  activateTab(path: string): void {
    if (path !== this.activePath()) {
      void this.openFile(this.fileNode(path));
    }
  }

  closeTab(path: string): void {
    if (this.isTabDirty(path)) {
      this.pendingClose.set(path);
      return;
    }
    this.dropTabs((p) => p === path);
  }

  onTabAux(event: MouseEvent, path: string): void {
    if (event.button === 1) {
      event.preventDefault();
      this.closeTab(path);
    }
  }

  private dropTabs(match: (path: string) => boolean): void {
    const tabs = this.openTabs();
    if (!tabs.some((t) => match(t.path))) {
      return;
    }
    const idx = tabs.findIndex((t) => t.path === this.activePath());
    const activeGone = idx >= 0 && match(tabs[idx].path);
    const remaining = tabs.filter((t) => !match(t.path));
    this.openTabs.set(remaining);
    for (const t of tabs) {
      if (match(t.path)) {
        this.buffers.delete(t.path);
      }
    }
    if (activeGone) {
      this.clearViewer();
      const next = remaining[Math.min(idx, remaining.length - 1)];
      if (next) {
        void this.openFile(this.fileNode(next.path));
      }
    }
    this.persistTabs();
  }

  private clearViewer(): void {
    this.activePath.set(null);
    this.fileContent.set('');
    this.draftContent.set('');
    this.editing.set(false);
    this.dirty.set(false);
    this.htmlPreview.set(null);
    this.mdPreview.set(false);
    this.gotoChoices.set(null);
    this.imageData.set(null);
    this.imageMime.set(null);
    this.docPreview.set(null);
    this.docError.set(null);
  }

  private renameTabs(from: string, to: string): void {
    const map = (p: string): string =>
      p === from ? to : p.startsWith(from + '/') ? to + p.slice(from.length) : p;
    this.openTabs.update((tabs) => tabs.map((t) => ({ ...t, path: map(t.path) })));
    for (const [p, buf] of [...this.buffers]) {
      if (map(p) !== p) {
        this.buffers.delete(p);
        this.buffers.set(map(p), buf);
      }
    }
    const active = this.activePath();
    if (active) {
      this.activePath.set(map(active));
    }
    this.persistTabs();
  }

  private async saveAndClose(path: string): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    if (path === this.activePath()) {
      await this.saveEdit();
      if (this.dirty()) {
        return;
      }
    } else {
      const buf = this.buffers.get(path);
      if (buf && buf.draft !== buf.saved) {
        try {
          await this.engine.fsFileWrite(dir, path, buf.draft);
        } catch (err) {
          this.error.set(this.describe(err));
          return;
        }
      }
    }
    this.pendingClose.set(null);
    this.dropTabs((p) => p === path);
  }

  private handleTabKeys(event: KeyboardEvent, mod: boolean): boolean {
    if (!mod || this.pendingClose() || this.pendingNav() || this.openTabs().length === 0) {
      return false;
    }
    if (event.key.toLowerCase() === 'w' && !event.shiftKey && !event.altKey) {
      const active = this.activePath();
      if (!active) {
        return false;
      }
      event.preventDefault();
      this.closeTab(active);
      return true;
    }
    if (event.key === 'Tab') {
      const tabs = this.openTabs();
      if (tabs.length < 2) {
        return false;
      }
      event.preventDefault();
      const idx = tabs.findIndex((t) => t.path === this.activePath());
      const step = event.shiftKey ? -1 : 1;
      this.activateTab(tabs[(idx + step + tabs.length) % tabs.length].path);
      return true;
    }
    return false;
  }

  private persistTabs(): void {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    const key = TABS_KEY + dir;
    if (this.tabsSave && this.tabsSave.key !== key) {
      this.flushTabs();
    }
    this.tabsSave = {
      key,
      value: JSON.stringify({
        tabs: this.openTabs().map((t) => t.path),
        active: this.activePath(),
      }),
    };
    if (this.tabsSaveTimer) {
      clearTimeout(this.tabsSaveTimer);
    }
    this.tabsSaveTimer = setTimeout(() => this.flushTabs(), TABS_SAVE_DELAY_MS);
  }

  private flushTabs(): void {
    if (this.tabsSaveTimer) {
      clearTimeout(this.tabsSaveTimer);
      this.tabsSaveTimer = null;
    }
    const pending = this.tabsSave;
    this.tabsSave = null;
    if (!pending) {
      return;
    }
    try {
      localStorage.setItem(pending.key, pending.value);
    } catch {
    }
  }

  private restoreTabs(dir: string): void {
    let raw: string | null = null;
    try {
      raw = localStorage.getItem(TABS_KEY + dir);
    } catch {
      return;
    }
    if (!raw) {
      return;
    }
    let saved: { tabs?: unknown; active?: unknown } | null = null;
    try {
      saved = JSON.parse(raw) as { tabs?: unknown; active?: unknown } | null;
    } catch {
      return;
    }
    const stored = Array.isArray(saved?.tabs)
      ? (saved?.tabs as unknown[]).filter((p): p is string => typeof p === 'string')
      : [];
    const paths = stored.slice(0, TABS_MAX);
    if (paths.length === 0) {
      return;
    }
    const merged = [...new Set([...paths, ...this.openTabs().map((t) => t.path)])];
    this.openTabs.set(merged.map((path) => ({ path })));
    if (this.activePath()) {
      this.persistTabs();
      return;
    }
    const active =
      typeof saved?.active === 'string' && paths.includes(saved.active)
        ? saved.active
        : paths[paths.length - 1];
    void this.openFile(this.fileNode(active));
    void this.revealPath(active);
  }

  private async navigate(loc: EditorLocation): Promise<void> {
    if (loc.path !== this.selectedPath() || this.fileLoading()) {
      await this.openFile({ name: '', path: loc.path, is_dir: false, depth: 0, expanded: false });
      void this.revealPath(loc.path);
    }
    if (loc.line !== undefined && this.selectedPath() === loc.path) {
      if (!this.editing()) {
        this.startEdit();
      }
      this.htmlPreview.set(null);
      this.mdPreview.set(false);
      setTimeout(() => this.revealLocation(loc.line ?? 1, loc.column ?? 1));
    }
  }

  private revealLocation(line: number, column: number): void {
    const area = this.editorArea()?.nativeElement;
    if (!area) {
      return;
    }
    const offset = offsetOf(area.value, line, column);
    area.focus();
    area.setSelectionRange(offset, offset);
    const lh = parseFloat(getComputedStyle(area).lineHeight) || 20;
    area.scrollTop = Math.max(0, (line - 1) * lh - area.clientHeight / 3);
    this.syncLayer(area);
  }

  onEditorClick(event: MouseEvent, area: HTMLTextAreaElement): void {
    if (!(event.ctrlKey || event.metaKey) || !this.canGoto()) {
      return;
    }
    event.preventDefault();
    void this.gotoDefinitionAt(area.selectionStart ?? 0);
  }

  async gotoDefinitionAt(offset: number): Promise<void> {
    const dir = this.directory();
    const path = this.selectedPath();
    const text = this.draftContent();
    const symbol = symbolAt(text, offset);
    if (!dir || !path || !symbol || this.gotoBusy()) {
      return;
    }
    this.gotoBusy.set(true);
    this.gotoChoices.set(null);
    try {
      const res = await this.engine.fsDefinitionAt(dir, {
        path,
        symbol,
        text,
        offset: utf8Offset(text, offset),
      });
      if (res.on_declaration) {
        this.openFindInFiles(symbol, []);
        return;
      }
      const here = lineOf(text, offset);
      const hits = res.results.filter((h) => !(h.path === path && h.line === here));
      if (hits.length === 0) {
        this.toasts.show(this.i18n.t('explorer.gotoNotFound', { symbol }), { kind: 'info' });
      } else if (hits.length === 1) {
        await this.jumpTo(hits[0]);
      } else {
        this.gotoSymbol.set(symbol);
        this.gotoChoices.set(hits);
      }
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.gotoBusy.set(false);
    }
  }

  async jumpTo(hit: FsDefinitionHit): Promise<void> {
    this.gotoChoices.set(null);
    const from = this.currentLocation();
    if (from) {
      this.navHistory.push(from);
      if (this.navHistory.length > 50) {
        this.navHistory.shift();
      }
    }
    this.navForward.length = 0;
    await this.requestOpen({ path: hit.path, line: hit.line, column: hit.column });
  }

  async goBack(): Promise<void> {
    const loc = this.navHistory.pop();
    if (loc) {
      const here = this.currentLocation();
      if (here) {
        this.navForward.push(here);
      }
      await this.requestOpen(loc);
    }
  }

  async goForward(): Promise<void> {
    const loc = this.navForward.pop();
    if (loc) {
      const here = this.currentLocation();
      if (here) {
        this.navHistory.push(here);
      }
      await this.requestOpen(loc);
    }
  }

  private currentLocation(): EditorLocation | null {
    const path = this.selectedPath();
    if (!path) {
      return null;
    }
    const area = this.editorArea()?.nativeElement;
    if (!area) {
      return { path };
    }
    const offset = area.selectionStart ?? 0;
    const line = lineOf(area.value, offset);
    const lineStart = area.value.lastIndexOf('\n', offset - 1) + 1;
    return { path, line, column: offset - lineStart + 1 };
  }

  syncLayer(area: HTMLTextAreaElement): void {
    const layer = this.editorLayer()?.nativeElement;
    if (layer) {
      const code = layer.firstElementChild as HTMLElement | null;
      const target = code ?? layer;
      target.style.transform = `translate(${-area.scrollLeft}px, ${-area.scrollTop}px)`;
    }
    const gutter = this.gutterEl()?.nativeElement;
    if (gutter) {
      gutter.scrollTop = area.scrollTop;
    }
  }

  syncArea(layer: HTMLElement): void {
    const area = this.editorArea()?.nativeElement;
    if (area && (area.scrollTop !== layer.scrollTop || area.scrollLeft !== layer.scrollLeft)) {
      area.scrollTop = layer.scrollTop;
      area.scrollLeft = layer.scrollLeft;
      this.syncLayer(area);
    }
  }

  renderMinimap(): void {
    const text = this.editing() ? this.draftContent() : this.fileContent();
    const canvas = (this.editing() ? this.minimapCanvas() : this.minimapCanvasRO())?.nativeElement
      ?? this.minimapCanvas()?.nativeElement
      ?? this.minimapCanvasRO()?.nativeElement;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    const w = 64 * dpr;
    const h = Math.max(100, rect.height * dpr);
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.scale(dpr, dpr);
    const cssW = 64;
    const cssH = h / dpr;
    ctx.clearRect(0, 0, cssW, cssH);
    ctx.fillStyle = getComputedStyle(document.documentElement).getPropertyValue('--surface-1').trim() || '#1c1e24';
    ctx.fillRect(0, 0, cssW, cssH);
    const lines = text.split('\n');
    const totalLines = lines.length || 1;
    const lineH = cssH / totalLines;
    for (let i = 0; i < lines.length; i++) {
      const len = lines[i].length;
      if (len === 0) continue;
      const barW = Math.min(cssW - 4, Math.max(2, (len / 120) * (cssW - 4)));
      const trimmed = lines[i].trim();
      if (trimmed.startsWith('//') || trimmed.startsWith('#') || trimmed.startsWith('/*') || trimmed.startsWith('*')) {
        ctx.fillStyle = 'rgba(107,114,128,0.6)';
      } else if (trimmed.startsWith('import') || trimmed.startsWith('export') || trimmed.startsWith('from')) {
        ctx.fillStyle = 'rgba(232,147,90,0.5)';
      } else if (trimmed === '' || trimmed === '{' || trimmed === '}') {
        ctx.fillStyle = 'rgba(107,114,128,0.25)';
      } else {
        ctx.fillStyle = 'rgba(199,203,211,0.55)';
      }
      const y = i * lineH;
      const bh = Math.max(1, lineH * 0.7);
      ctx.fillRect(2, y, barW, bh);
    }
    this.updateMinimapViewport();
  }

  updateMinimapViewport(): void {
    const area = this.editing() ? this.editorArea()?.nativeElement : null;
    const wrap = !this.editing() ? document.querySelector('.file-content-wrap') as HTMLElement | null : null;
    const scrollEl = area ?? wrap;
    if (!scrollEl) return;
    const canvas = (this.editing() ? this.minimapCanvas() : this.minimapCanvasRO())?.nativeElement
      ?? this.minimapCanvas()?.nativeElement
      ?? this.minimapCanvasRO()?.nativeElement;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const cssH = rect.height || 400;
    const text = this.editing() ? this.draftContent() : this.fileContent();
    const totalLines = (text.split('\n').length) || 1;
    const scrollHeight = scrollEl.scrollHeight;
    const clientHeight = scrollEl.clientHeight;
    const scrollTop = scrollEl.scrollTop;
    if (scrollHeight <= clientHeight) {
      this.minimapViewportTop.set(0);
      this.minimapViewportHeight.set(cssH);
      return;
    }
    const ratio = cssH / scrollHeight;
    const top = (scrollTop / scrollHeight) * cssH;
    const height = (clientHeight / scrollHeight) * cssH;
    this.minimapViewportTop.set(top);
    this.minimapViewportHeight.set(Math.max(12, height));
    void totalLines;
  }

  onMinimapClick(event: MouseEvent): void {
    const canvas = (event.currentTarget as HTMLElement).querySelector('canvas') ?? event.currentTarget as HTMLElement;
    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
    const y = event.clientY - rect.top;
    const ratio = y / rect.height;
    const area = this.editing() ? this.editorArea()?.nativeElement : null;
    const wrap = !this.editing() ? document.querySelector('.file-content-wrap') as HTMLElement | null : null;
    const scrollEl = area ?? wrap;
    if (!scrollEl) return;
    scrollEl.scrollTop = ratio * scrollEl.scrollHeight - scrollEl.clientHeight / 2;
    if (area) this.syncLayer(area);
    this.updateMinimapViewport();
  }

  onMinimapDragStart(event: MouseEvent): void {
    this.minimapDragging = true;
    const onMove = (e: MouseEvent) => {
      if (!this.minimapDragging) return;
      const target = event.currentTarget as HTMLElement;
      const rect = target.getBoundingClientRect();
      const y = e.clientY - rect.top;
      const ratio = Math.max(0, Math.min(1, y / rect.height));
      const area = this.editing() ? this.editorArea()?.nativeElement : null;
      const wrap = !this.editing() ? document.querySelector('.file-content-wrap') as HTMLElement | null : null;
      const scrollEl = area ?? wrap;
      if (!scrollEl) return;
      scrollEl.scrollTop = ratio * scrollEl.scrollHeight - scrollEl.clientHeight / 2;
      if (area) this.syncLayer(area);
      this.updateMinimapViewport();
    };
    const onUp = () => {
      this.minimapDragging = false;
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    event.preventDefault();
  }

  onEditorKeydown(event: KeyboardEvent, area: HTMLTextAreaElement): void {
    const gotoKey =
      (event.key === 'F12' && !event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey) ||
      ((event.ctrlKey || event.metaKey) && !event.shiftKey && !event.altKey && event.code === 'KeyB');
    if (gotoKey && this.canGoto()) {
      event.preventDefault();
      void this.gotoDefinitionAt(area.selectionStart ?? 0);
      return;
    }
    if ((event.ctrlKey || event.metaKey) && event.key === ' ') {
      event.preventDefault();
      void this.requestCompletion(area);
      return;
    }
    if (this.completeItems().length > 0 && this.handleCompleteKey(event, area)) {
      return;
    }
    if (event.key === 'Tab' && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      this.insertText(area, '  ');
    }
  }

  private handleCompleteKey(event: KeyboardEvent, area: HTMLTextAreaElement): boolean {
    const n = this.completeItems().length;
    const move = (delta: number) => {
      const cur = this.completeIndex();
      const next =
        Math.abs(delta) === 1 ? (cur + delta + n) % n : Math.max(0, Math.min(n - 1, cur + delta));
      this.completeIndex.set(next);
      event.preventDefault();
      this.scrollActiveCompletion();
      return true;
    };
    if (event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey) {
      if (event.code === 'KeyN') return move(1);
      if (event.code === 'KeyP') return move(-1);
    }
    switch (event.key) {
      case 'ArrowLeft':
      case 'ArrowRight':
      case 'Home':
      case 'End':
        this.closeCompletion();
        return false;
      case 'ArrowDown':
        return move(1);
      case 'ArrowUp':
        return move(-1);
      case 'PageDown':
        return move(COMPLETE_PAGE);
      case 'PageUp':
        return move(-COMPLETE_PAGE);
      case 'Enter':
      case 'Tab': {
        if (event.ctrlKey || event.metaKey || event.altKey) {
          return false;
        }
        event.preventDefault();
        this.acceptCompletion(area, this.completeItems()[this.completeIndex()]);
        return true;
      }
      case 'Escape':
        event.preventDefault();
        this.closeCompletion();
        return true;
      default:
        return false;
    }
  }

  onEditorInput(area: HTMLTextAreaElement): void {
    if (this.completeAccepting) {
      return;
    }
    if (!this.canComplete()) {
      this.closeCompletion();
      return;
    }
    const php = isPhpPath(this.selectedPath());
    const caret = area.selectionStart ?? 0;
    const prefix = prefixAt(area.value, caret, php);
    const trigger = memberTriggerAt(area.value, caret - prefix.length);
    if ((!prefix && !trigger) || area.selectionStart !== area.selectionEnd) {
      this.closeCompletion();
      return;
    }
    if (this.completePos() && this.completeSource.length > 0) {
      const ranked = rankCompletions(this.completeSource, prefix);
      this.completeItems.set(ranked);
      this.completeIndex.set(0);
      if (ranked.length === 0) {
        this.completePos.set(null);
      }
    }
    const wait = this.completePos() ? COMPLETE_THROTTLE_MS - (Date.now() - this.completeSentAt) : 0;
    if (wait <= 0) {
      if (this.completeTimer !== null) {
        clearTimeout(this.completeTimer);
        this.completeTimer = null;
      }
      void this.requestCompletion(area);
    } else if (this.completeTimer === null) {
      this.completeTimer = setTimeout(() => {
        this.completeTimer = null;
        void this.requestCompletion(area);
      }, wait);
    }
  }

  async requestCompletion(area: HTMLTextAreaElement): Promise<void> {
    const dir = this.directory();
    const path = this.selectedPath();
    if (!dir || !path || !this.canComplete()) {
      return;
    }
    const seq = ++this.completeSeq;
    this.completeAbort?.abort();
    const abort = new AbortController();
    this.completeAbort = abort;
    this.completeSentAt = Date.now();
    const text = area.value;
    const offset = area.selectionStart ?? 0;
    const php = isPhpPath(path);
    try {
      const res = await this.engine.fsComplete(
        dir,
        { path, text, offset: utf8Offset(text, offset), limit: 100 },
        abort.signal,
      );
      if (seq !== this.completeSeq || this.selectedPath() !== path) {
        return;
      }
      const caretNow = area.selectionStart ?? 0;
      const prefix = reusablePrefix(text, offset, area.value, caretNow, php);
      if (prefix === null) {
        return;
      }
      const ranked = rankCompletions(res.items, prefix);
      if (ranked.length === 0) {
        this.closeCompletion();
        return;
      }
      const caret: CaretBox = caretBox(area, caretNow - prefix.length);
      const box = { width: area.clientWidth, height: area.clientHeight };
      const keep = this.completeActive()?.label;
      this.completeSource = res.items;
      this.completeItems.set(ranked);
      const kept = keep ? ranked.findIndex((i) => i.label === keep) : -1;
      this.completeIndex.set(kept > 0 && this.completePos() ? kept : 0);
      this.completePos.set(popupPlacement(caret, box, 520, 260));
      this.scrollActiveCompletion();
    } catch {
      if (!abort.signal.aborted && seq === this.completeSeq) {
        this.closeCompletion();
      }
    } finally {
      if (this.completeAbort === abort) {
        this.completeAbort = null;
      }
    }
  }

  acceptCompletion(area: HTMLTextAreaElement, item: FsCompleteItem | undefined): void {
    if (!item) {
      return;
    }
    const caret = area.selectionStart ?? 0;
    const prefix = prefixAt(area.value, caret, isPhpPath(this.selectedPath()));
    const label =
      memberTriggerAt(area.value, caret - prefix.length) === '->' ? item.label.replace(/^\$/, '') : item.label;
    this.closeCompletion();
    area.setSelectionRange(caret - prefix.length, caret);
    this.completeAccepting = true;
    try {
      this.insertText(area, label);
    } finally {
      this.completeAccepting = false;
    }
  }

  onCompletePick(event: MouseEvent, index: number, area: HTMLTextAreaElement): void {
    event.preventDefault();
    this.acceptCompletion(area, this.completeItems()[index]);
  }

  closeCompletion(): void {
    this.completeSeq++;
    this.completeAbort?.abort();
    this.completeAbort = null;
    if (this.completeTimer !== null) {
      clearTimeout(this.completeTimer);
      this.completeTimer = null;
    }
    if (this.completeItems().length > 0) {
      this.completeItems.set([]);
    }
    this.completeSource = [];
    this.completePos.set(null);
  }

  private scrollActiveCompletion(): void {
    requestAnimationFrame(() => {
      document
        .querySelector<HTMLElement>('[data-testid="explorer-complete"] .complete-item.active')
        ?.scrollIntoView({ block: 'nearest' });
    });
  }

  canComplete(): boolean {
    return this.canGoto();
  }

  private insertText(area: HTMLTextAreaElement, text: string): void {
    area.focus();
    if (!document.execCommand?.('insertText', false, text)) {
      area.setRangeText(text, area.selectionStart, area.selectionEnd, 'end');
      this.onDraftChange(area.value);
    }
  }

  editorMenuData(area: HTMLTextAreaElement): ExplorerEditorPayload {
    const selected = () => area.value.slice(area.selectionStart, area.selectionEnd);
    return {
      state: () => ({
        hasSelection: area.selectionEnd > area.selectionStart,
        symbol: this.canGoto() ? symbolAt(area.value, area.selectionStart) : null,
        dirty: this.dirty(),
      }),
      actions: {
        gotoDefinition: () => void this.gotoDefinitionAt(area.selectionStart),
        cut: () => {
          const text = selected();
          if (!text) {
            return;
          }
          void this.menus.copyText(text);
          this.insertText(area, '');
        },
        copy: () => void this.menus.copyText(selected()),
        paste: () =>
          void this.menus.readText().then((text) => {
            if (text) {
              this.insertText(area, text);
            }
          }),
        selectAll: () => {
          area.focus();
          area.select();
        },
        save: () => void this.saveEdit(),
        find: () => this.find.openFind('explorer'),
      },
    };
  }

  private beginInline(mode: 'file' | 'folder' | 'rename', parent: string, target?: string): void {
    this.inlineMode.set(mode);
    this.inlineParent.set(parent);
    this.inlineTarget.set(target ?? null);
    this.inlineName.set(mode === 'rename' && target ? baseName(target) : '');
    this.inlineError.set(null);
  }

  cancelInline(): void {
    this.inlineMode.set(null);
    this.inlineParent.set('');
    this.inlineTarget.set(null);
    this.inlineName.set('');
    this.inlineError.set(null);
  }

  async commitInline(): Promise<void> {
    const dir = this.directory();
    const mode = this.inlineMode();
    const name = this.inlineName().trim();
    if (!dir || !mode) {
      return;
    }
    if (!name || name.includes('/') || name.includes('\\')) {
      this.inlineError.set(this.i18n.t('explorer.invalidName'));
      return;
    }
    this.inlineError.set(null);
    try {
      if (mode === 'rename') {
        const from = this.inlineTarget();
        if (!from) {
          return;
        }
        const to = this.inlineParent() ? `${this.inlineParent()}/${name}` : name;
        if (to === from) {
          this.cancelInline();
          return;
        }
        await this.engine.fsRename(dir, from, to);
        this.renameTabs(from, to);
        await this.refreshDir(this.inlineParent());
      } else {
        const rel = this.inlineParent() ? `${this.inlineParent()}/${name}` : name;
        if (mode === 'file') {
          await this.engine.fsFileCreate(dir, rel);
        } else {
          await this.engine.fsDirCreate(dir, rel);
        }
        await this.refreshDir(this.inlineParent());
        if (mode === 'folder') {
          await this.ensureExpanded(rel);
        }
      }
      this.cancelInline();
    } catch (err) {
      this.inlineError.set(this.describe(err));
    }
  }

  requestDelete(node: FsNode): void {
    this.pendingDelete.set(node.path);
    this.pendingDeleteIsDir.set(node.is_dir);
    this.deleteRecursive.set(false);
  }

  cancelDelete(): void {
    this.pendingDelete.set(null);
    this.deleteRecursive.set(false);
  }

  async confirmDelete(): Promise<void> {
    const dir = this.directory();
    const path = this.pendingDelete();
    if (!dir || !path) {
      return;
    }
    try {
      await this.engine.fsPathDelete(dir, path, this.deleteRecursive());
      this.dropTabs((p) => p === path || p.startsWith(path + '/'));
      await this.refreshDir(parentOf(path));
      this.cancelDelete();
    } catch (err) {
      this.error.set(this.describe(err));
      this.cancelDelete();
    }
  }

  private async refreshDir(path: string): Promise<void> {
    const dir = this.directory();
    if (!dir) {
      return;
    }
    try {
      const res = await this.engine.fsTree(dir, path || undefined);
      this.dirs.update((d) => ({
        ...d,
        [path]: { entries: res.entries, loaded: true, expanded: true },
      }));
      this.version.update((v) => v + 1);
    } catch (err) {
      this.error.set(this.describe(err));
    }
  }

  private async ensureExpanded(path: string): Promise<void> {
    const state = this.dirs()[path];
    if (state?.expanded) {
      return;
    }
    await this.refreshDir(path);
  }

  private flatten(dirs: Record<string, DirState>, path: string, depth: number, out: FsNode[]): void {
    const state = dirs[path];
    if (!state || !state.expanded) {
      return;
    }
    for (const child of state.entries) {
      out.push({
        name: child.name,
        path: child.path,
        is_dir: child.is_dir,
        depth,
        expanded: child.is_dir ? dirs[child.path]?.expanded === true : false,
      });
      if (child.is_dir && dirs[child.path]?.expanded) {
        this.flatten(dirs, child.path, depth + 1, out);
      }
    }
  }

  describe(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  onDocumentKeydown(event: KeyboardEvent): void {
    if (event.key === 'Control' || event.key === 'Meta') {
      this.gotoArmed.set(this.canGoto());
    }
    if (this.handleGotoKeys(event)) {
      return;
    }
    if (event.key === 'Escape' && this.gotoChoices()) {
      this.gotoChoices.set(null);
      return;
    }
    if (event.altKey && event.key === 'ArrowLeft' && this.navHistory.length > 0) {
      event.preventDefault();
      void this.goBack();
      return;
    }
    if (event.altKey && event.key === 'ArrowRight' && this.navForward.length > 0) {
      event.preventDefault();
      void this.goForward();
      return;
    }
    const mod = event.ctrlKey || event.metaKey;
    if (this.findInFilesOpen() || this.gotoOpen()) {
      return;
    }
    if (this.handleTabKeys(event, mod)) {
      return;
    }
    if (event.altKey && !mod && event.key === 'Home') {
      event.preventDefault();
      this.navBar()?.openAt(-1);
      return;
    }
    if (mod && event.shiftKey && event.key.toLowerCase() === 'f') {
      event.preventDefault();
      this.openFindInFiles();
      return;
    }
    if (mod && event.key.toLowerCase() === 's' && this.editing()) {
      event.preventDefault();
      void this.saveEdit();
      return;
    }
    if (!mod || event.key.toLowerCase() !== 'f') {
      return;
    }
    if (
      !this.selectedPath() ||
      this.fileLoading() ||
      this.isImageSelection() ||
      this.isDocSelection()
    ) {
      return;
    }
    if (this.htmlPreview() !== null || this.mdPreview()) {
      return;
    }
    if (!this.editing() && (this.isHtmlSelection() || this.isMarkdownSelection())) {
      return;
    }
    event.preventDefault();
    this.find.openFind('explorer');
  }

  private handleGotoKeys(event: KeyboardEvent): boolean {
    const mod = event.ctrlKey || event.metaKey;
    if (event.key === 'Shift') {
      if (event.repeat || mod || event.altKey) {
        this.lastShiftAt = 0;
        return false;
      }
      const now = Date.now();
      if (now - this.lastShiftAt < DOUBLE_SHIFT_MS) {
        this.lastShiftAt = 0;
        if (!this.findInFilesOpen() && !this.pendingNav() && !this.pendingDelete()) {
          if (this.gotoOpen()) {
            this.gotoTab.set('all');
          } else {
            this.openGoto('all');
          }
          return true;
        }
        return false;
      }
      this.lastShiftAt = now;
      return false;
    }
    this.lastShiftAt = 0;
    if (!mod || event.code !== 'KeyN' || this.findInFilesOpen()) {
      return false;
    }
    event.preventDefault();
    if (event.shiftKey && event.altKey) {
      this.openGoto('symbols');
    } else if (event.shiftKey) {
      this.openGoto('files');
    } else {
      this.openGoto('classes');
    }
    return true;
  }

  onDocumentKeyup(event: KeyboardEvent): void {
    if (event.key === 'Control' || event.key === 'Meta') {
      this.gotoArmed.set(false);
    }
  }

  findContainer(): HTMLElement | null {
    return this.editing()
      ? document.querySelector('.explorer .code-editor .editor-layer code')
      : document.querySelector('.explorer .file-body.file-content code');
  }
}

function readRecent(dir: string): string[] {
  try {
    const raw = localStorage.getItem(RECENT_KEY + dir);
    const list: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(list) ? list.filter((p): p is string => typeof p === 'string') : [];
  } catch {
    return [];
  }
}

function parentOf(path: string): string {
  const idx = path.lastIndexOf('/');
  return idx < 0 ? '' : path.slice(0, idx);
}

function baseName(path: string): string {
  const idx = path.lastIndexOf('/');
  return idx < 0 ? path : path.slice(idx + 1);
}

function lineNumbersFor(text: string): string {
  if (!text) {
    return '1';
  }
  const n = text.split('\n').length;
  let out = '';
  for (let i = 1; i <= n; i++) {
    out += i + (i < n ? '\n' : '');
  }
  return out;
}
