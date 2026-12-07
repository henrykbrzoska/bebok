/**
 * F6-11: Explorer's "Open in preview" action. It should hand the currently
 * selected file to `ExplorerSelectionStore` (F6-10's Preview panel picks the
 * request up from there) and open the "preview" right-drawer panel if it
 * was closed - without touching Explorer's own tree/edit state.
 */

import { provideZonelessChangeDetection } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import { ActivatedRoute, convertToParamMap, provideRouter } from '@angular/router';
import { of } from 'rxjs';

import { EngineClient } from '../../core/engine-client.service';
import { ExplorerSelectionStore } from '../../core/explorer-selection.store';
import { preloadLanguage } from '../../ui/code-highlight/code-highlight';
import { ShellStore } from '../../ui/shell/shell.store';
import { ExplorerView, extractErrorMessage, isExtractedDocPath } from './explorer';

describe('ExplorerView "Open in preview" (F6-11)', () => {
  let fixture: ComponentFixture<ExplorerView>;
  let view: ExplorerView;
  let selection: ExplorerSelectionStore;
  let shell: ShellStore;

  beforeEach(() => {
    localStorage.clear();
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
      imports: [ExplorerView],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        {
          provide: ActivatedRoute,
          // `data`/`paramMap` are walked by ShellStore.refresh().
          useValue: {
            snapshot: {
              firstChild: null,
              data: {},
              paramMap: convertToParamMap({}),
              queryParamMap: convertToParamMap({}),
            },
            // The view watches `?directory=` as a stream, so a re-navigation
            // (sidebar "Open in Bebok Explorer") is picked up without a remount.
            queryParamMap: of(convertToParamMap({})),
          },
        },
      ],
    });
    // Component logic only - ngOnInit (network calls) is not exercised here,
    // so detectChanges() is deliberately not called.
    fixture = TestBed.createComponent(ExplorerView);
    view = fixture.componentInstance;
    selection = TestBed.inject(ExplorerSelectionStore);
    shell = TestBed.inject(ShellStore);
  });

  it('does nothing without a selected file', () => {
    view.openInPreview();
    expect(selection.selectedPath()).toBeNull();
  });

  it('points the Preview panel at the selected file and opens the panel', () => {
    view.directory.set('/proj');
    view.activePath.set('docs/a.md');

    expect(shell.rightDrawerPanels().preview).toBeFalse();

    view.openInPreview();

    expect(selection.directory()).toBe('/proj');
    expect(selection.selectedPath()).toBe('docs/a.md');
    expect(shell.rightDrawerPanels().preview).toBeTrue();
    expect(shell.rightDrawerOpen()).toBeTrue();
  });

  it('does not re-close the panel on a second open (toggle-off guard)', () => {
    view.directory.set('/proj');
    view.activePath.set('docs/a.md');
    view.openInPreview();
    expect(shell.rightDrawerPanels().preview).toBeTrue();

    view.activePath.set('docs/b.md');
    view.openInPreview();

    expect(shell.rightDrawerPanels().preview).toBeTrue();
    expect(selection.selectedPath()).toBe('docs/b.md');
  });
});

describe('ExplorerView content-pane syntax highlighting (F7-4)', () => {
  let fixture: ComponentFixture<ExplorerView>;
  let view: ExplorerView;

  beforeEach(() => {
    localStorage.clear();
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
      imports: [ExplorerView],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        {
          provide: ActivatedRoute,
          useValue: {
            snapshot: {
              firstChild: null,
              data: {},
              paramMap: convertToParamMap({}),
              queryParamMap: convertToParamMap({}),
            },
            // The view watches `?directory=` as a stream, so a re-navigation
            // (sidebar "Open in Bebok Explorer") is picked up without a remount.
            queryParamMap: of(convertToParamMap({})),
          },
        },
      ],
    });
    fixture = TestBed.createComponent(ExplorerView);
    view = fixture.componentInstance;
  });

  it('highlights the selected file by its extension', async () => {
    await preloadLanguage('rust');
    view.activePath.set('src/main.rs');
    view.fileContent.set('fn main() {}');

    const { html, language } = view.highlightedFileContent();
    expect(language).toBe('rust');
    expect(html).toContain('hljs-keyword');
    expect(html).toContain('main');
  });

  it('falls back to escaped, unhighlighted text for an unrecognized extension', () => {
    view.activePath.set('notes.txt');
    view.fileContent.set('<no-lang-for-this>');

    const { html, language } = view.highlightedFileContent();
    expect(language).toBeNull();
    expect(html).toBe('&lt;no-lang-for-this&gt;');
  });
});

/**
 * F7-3: clicking a file in the right-drawer Explorer panel navigates here
 * and points `ExplorerSelectionStore.openRequest()` at it; this view should
 * open that file (selection + content) exactly once, then clear the request
 * so a later, unrelated visit to `/explorer` doesn't replay it.
 */
describe('ExplorerView "open in Explorer" request (F7-3)', () => {
  let fixture: ComponentFixture<ExplorerView>;
  let view: ExplorerView;
  let selection: ExplorerSelectionStore;
  let fsFile: jasmine.Spy;

  function makeFixture(directoryQueryParam: string | null): void {
    TestBed.resetTestingModule();
    fsFile = jasmine.createSpy('fsFile').and.resolveTo({ path: 'a.ts', content: 'hello' });
    TestBed.configureTestingModule({
      imports: [ExplorerView],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        {
          provide: EngineClient,
          useValue: {
            connected: () => true,
            fsFile,
            fsTree: () => Promise.resolve({ entries: [] }),
            readLastDirectory: () => null,
          },
        },
        {
          provide: ActivatedRoute,
          useValue: {
            snapshot: {
              firstChild: null,
              data: {},
              paramMap: convertToParamMap({}),
              queryParamMap: convertToParamMap(
                directoryQueryParam ? { directory: directoryQueryParam } : {},
              ),
            },
            // The view watches `?directory=` as a stream, so a re-navigation
            // (sidebar "Open in Bebok Explorer") is picked up without a remount.
            queryParamMap: of(convertToParamMap({})),
          },
        },
      ],
    });
    fixture = TestBed.createComponent(ExplorerView);
    view = fixture.componentInstance;
    selection = TestBed.inject(ExplorerSelectionStore);
  }

  beforeEach(() => {
    localStorage.clear();
  });

  it('opens the requested file once ngOnInit resolves the matching directory', async () => {
    makeFixture('/proj');
    selection.openInExplorer('/proj', 'src/a.ts');

    await view.ngOnInit(); // sets `directory` from the query param, then loads the tree
    await fixture.whenStable();

    expect(fsFile).toHaveBeenCalledWith('/proj', 'src/a.ts');
    expect(view.selectedPath()).toBe('src/a.ts');
    expect(view.fileContent()).toBe('hello');
    expect(selection.openRequest()).toBeNull();
  });

  it('expands the tree down to the requested file (E2E R9)', async () => {
    makeFixture('/proj');
    const fsTree = jasmine.createSpy('fsTree').and.callFake((_dir: string, path?: string) => {
      const rel = path ?? '';
      const entries =
        rel === ''
          ? [{ name: 'apps', path: 'apps', is_dir: true }]
          : rel === 'apps'
            ? [{ name: 'web', path: 'apps/web', is_dir: true }]
            : rel === 'apps/web'
              ? [{ name: 'a.ts', path: 'apps/web/a.ts', is_dir: false }]
              : [];
      return Promise.resolve({ path: rel, entries });
    });
    (TestBed.inject(EngineClient) as unknown as { fsTree: unknown }).fsTree = fsTree;
    selection.openInExplorer('/proj', 'apps/web/a.ts');

    await view.ngOnInit();
    await fixture.whenStable();
    await view.revealPath('apps/web/a.ts');

    expect(fsTree).toHaveBeenCalledWith('/proj', 'apps');
    expect(fsTree).toHaveBeenCalledWith('/proj', 'apps/web');
    const paths = view.rows().map((r) => r.path);
    expect(paths).toEqual(['apps', 'apps/web', 'apps/web/a.ts']);
    expect(view.rows().filter((r) => r.is_dir).every((r) => r.expanded)).toBeTrue();
    expect(view.selectedPath()).toBe('apps/web/a.ts');
  });

  it('ignores a request for a different directory than the one being viewed', async () => {
    makeFixture('/other');
    selection.openInExplorer('/proj', 'src/a.ts');

    await view.ngOnInit();
    await fixture.whenStable();

    expect(fsFile).not.toHaveBeenCalled();
    expect(view.selectedPath()).toBeNull();
    // Left pending in case the user later switches to the matching directory.
    expect(selection.openRequest()).not.toBeNull();
  });

  it('does not replay an already-consumed request on a later mount of the same store', async () => {
    // Unlike `makeFixture` (which resets the whole TestBed module, so its
    // root-provided ExplorerSelectionStore is fresh every time), this test
    // keeps one module - and so one store instance - across two `ExplorerView`
    // mounts, mimicking a real "navigate away, then back without a fresh
    // drawer click" within the same app session.
    const queryParamMap = convertToParamMap({ directory: '/proj' });
    const routeStub = {
      provide: ActivatedRoute,
      useValue: {
        snapshot: { firstChild: null, data: {}, paramMap: convertToParamMap({}), queryParamMap },
        queryParamMap: of(queryParamMap),
      },
    };
    fsFile = jasmine.createSpy('fsFile').and.resolveTo({ path: 'a.ts', content: 'hello' });
    TestBed.configureTestingModule({
      imports: [ExplorerView],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        {
          provide: EngineClient,
          useValue: {
            connected: () => true,
            fsFile,
            fsTree: () => Promise.resolve({ entries: [] }),
            readLastDirectory: () => null,
          },
        },
        routeStub,
      ],
    });
    selection = TestBed.inject(ExplorerSelectionStore);
    selection.openInExplorer('/proj', 'src/a.ts');

    const first = TestBed.createComponent(ExplorerView);
    await first.componentInstance.ngOnInit();
    await first.whenStable();
    expect(fsFile).toHaveBeenCalledTimes(1);
    expect(selection.openRequest()).toBeNull();

    // A second ExplorerView instance mounts for the same directory (e.g. the
    // user navigated away and clicked "Explorer" in the sidebar again)
    // without a fresh drawer click - the request is already consumed.
    const second = TestBed.createComponent(ExplorerView);
    await second.componentInstance.ngOnInit();
    await second.whenStable();
    expect(fsFile).toHaveBeenCalledTimes(1);
    expect(second.componentInstance.selectedPath()).toBeNull();
  });
});

describe('ExplorerView editor tabs', () => {
  let view: ExplorerView;
  let engine: EngineClient;
  const storageKey = 'bebok.explorer.tabs:/proj';

  const node = (path: string) => ({ name: '', path, is_dir: false, depth: 0, expanded: false });
  const flush = () => (view as unknown as { flushTabs(): void }).flushTabs();
  const restore = () =>
    (view as unknown as { restoreTabs(dir: string): void }).restoreTabs('/proj');

  beforeEach(() => {
    localStorage.clear();
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
      imports: [ExplorerView],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        {
          provide: ActivatedRoute,
          useValue: {
            snapshot: {
              firstChild: null,
              data: {},
              paramMap: convertToParamMap({}),
              queryParamMap: convertToParamMap({}),
            },
            // The view watches `?directory=` as a stream, so a re-navigation
            // (sidebar "Open in Bebok Explorer") is picked up without a remount.
            queryParamMap: of(convertToParamMap({})),
          },
        },
      ],
    });
    const fixture: ComponentFixture<ExplorerView> = TestBed.createComponent(ExplorerView);
    view = fixture.componentInstance;
    engine = TestBed.inject(EngineClient);
    spyOn(engine, 'fsFile').and.callFake(
      async (_dir: string, path: string) => ({ content: `text of ${path}` }) as never,
    );
    spyOn(engine, 'fsTree').and.callFake(async () => ({ entries: [] }) as never);
    view.directory.set('/proj');
  });

  it('opens each file in its own tab', async () => {
    await view.openFile(node('a.ts'));
    await view.openFile(node('b.ts'));
    expect(view.openTabs().map((t) => t.path)).toEqual(['a.ts', 'b.ts']);
    expect(view.selectedPath()).toBe('b.ts');
  });

  it('keeps unsaved text when switching tabs', async () => {
    await view.openFile(node('a.ts'));
    view.onDraftChange('edited');
    await view.openFile(node('b.ts'));
    expect(view.isTabDirty('a.ts')).toBeTrue();

    view.activateTab('a.ts');
    expect(view.selectedPath()).toBe('a.ts');
    expect(view.draftContent()).toBe('edited');
    expect(view.dirty()).toBeTrue();
  });

  it('restores the saved tabs and active file on load', async () => {
    localStorage.setItem(storageKey, JSON.stringify({ tabs: ['a.ts', 'b.ts'], active: 'a.ts' }));
    restore();
    expect(view.openTabs().map((t) => t.path)).toEqual(['a.ts', 'b.ts']);
    expect(view.selectedPath()).toBe('a.ts');
    await Promise.resolve();
    expect(engine.fsFile).toHaveBeenCalledWith('/proj', 'a.ts');
  });

  it('persists the tab list when a tab is closed', async () => {
    await view.openFile(node('a.ts'));
    await view.openFile(node('b.ts'));
    view.closeTab('b.ts');
    flush();
    const saved = JSON.parse(localStorage.getItem(storageKey) ?? '{}') as { tabs: string[] };
    expect(saved.tabs).toEqual(['a.ts']);
  });

  it('asks before closing a tab with unsaved edits', async () => {
    await view.openFile(node('a.ts'));
    view.onDraftChange('edited');
    view.closeTab('a.ts');
    expect(view.pendingClose()).toBe('a.ts');
    expect(view.openTabs().length).toBe(1);
  });
});

describe('ExplorerView completion requests', () => {
  let view: ExplorerView;
  let fsComplete: jasmine.Spy;
  const signals: AbortSignal[] = [];
  const pending: ((v: unknown) => void)[] = [];

  beforeEach(async () => {
    localStorage.clear();
    signals.length = 0;
    pending.length = 0;
    TestBed.resetTestingModule();
    fsComplete = jasmine
      .createSpy('fsComplete')
      .and.callFake((_dir: string, _body: unknown, signal: AbortSignal) => {
        signals.push(signal);
        return new Promise((resolve) => pending.push(resolve));
      });
    TestBed.configureTestingModule({
      imports: [ExplorerView],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        {
          provide: EngineClient,
          useValue: {
            connected: () => true,
            fsFile: () => Promise.resolve({ path: 'a.ts', content: '' }),
            fsTree: () => Promise.resolve({ entries: [] }),
            fsComplete,
            readLastDirectory: () => null,
          },
        },
        {
          provide: ActivatedRoute,
          useValue: {
            snapshot: {
              firstChild: null,
              data: {},
              paramMap: convertToParamMap({}),
              queryParamMap: convertToParamMap({ directory: '/proj' }),
            },
            queryParamMap: of(convertToParamMap({})),
          },
        },
      ],
    });
    const fixture = TestBed.createComponent(ExplorerView);
    view = fixture.componentInstance;
    TestBed.inject(ExplorerSelectionStore).openInExplorer('/proj', 'a.ts');
    await view.ngOnInit();
    await fixture.whenStable();
  });

  function area(value: string): HTMLTextAreaElement {
    const el = document.createElement('textarea');
    el.value = value;
    el.setSelectionRange(value.length, value.length);
    return el;
  }

  it('aborts the in-flight request when a newer one starts', () => {
    const el = area('ge');
    void view.requestCompletion(el);
    void view.requestCompletion(el);
    expect(fsComplete).toHaveBeenCalledTimes(2);
    expect(signals[0].aborted).toBeTrue();
    expect(signals[1].aborted).toBeFalse();
  });

  it('re-ranks a late answer for the word typed meanwhile instead of dropping it', async () => {
    const el = area('ge');
    const done = view.requestCompletion(el);
    el.value = 'getU';
    el.setSelectionRange(4, 4);
    pending[0]({
      prefix: 'ge',
      items: [
        { label: 'getAll', kind: 'function', source: 'project' },
        { label: 'getUser', kind: 'function', source: 'project' },
      ],
    });
    await done;
    expect(view.completeItems().map((i) => i.label)).toEqual(['getUser']);
  });
});

/**
 * Document preview: DOCX/XLSX/PPTX/ODT/RTF/EPUB open as engine-extracted,
 * read-only text (`GET /fs/extract`); PDF keeps the plain `/fs/file` path.
 */
describe('ExplorerView document preview', () => {
  let fixture: ComponentFixture<ExplorerView>;
  let view: ExplorerView;
  let fsFile: jasmine.Spy;
  let fsExtract: jasmine.Spy;

  beforeEach(() => {
    localStorage.clear();
    TestBed.resetTestingModule();
    fsFile = jasmine.createSpy('fsFile').and.resolveTo({ path: 'x', content: 'raw' });
    fsExtract = jasmine.createSpy('fsExtract').and.resolveTo({
      path: 'docs/a.docx',
      kind: 'DOCX',
      media_type: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
      title: 'Report',
      units: 1,
      unit_name: 'section',
      has_text: true,
      text: 'Hello document',
      warnings: [],
    });
    TestBed.configureTestingModule({
      imports: [ExplorerView],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        {
          provide: EngineClient,
          useValue: {
            connected: () => true,
            fsFile,
            fsExtract,
            fsTree: () => Promise.resolve({ entries: [] }),
            readLastDirectory: () => null,
          },
        },
        {
          provide: ActivatedRoute,
          useValue: {
            snapshot: {
              firstChild: null,
              data: {},
              paramMap: convertToParamMap({}),
              queryParamMap: convertToParamMap({ directory: '/proj' }),
            },
            queryParamMap: of(convertToParamMap({})),
          },
        },
      ],
    });
    fixture = TestBed.createComponent(ExplorerView);
    view = fixture.componentInstance;
  });

  const node = (path: string) => ({ name: '', path, is_dir: false, depth: 0, expanded: false });

  it('matches office/ebook extensions but not PDF', () => {
    for (const p of ['a.docx', 'b.XLSX', 'c.pptx', 'd.odt', 'e.rtf', 'f.epub']) {
      expect(isExtractedDocPath(p)).withContext(p).toBeTrue();
    }
    expect(isExtractedDocPath('a.pdf')).toBeFalse();
    expect(isExtractedDocPath('a.ts')).toBeFalse();
    expect(isExtractedDocPath(null)).toBeFalse();
  });

  it('keeps the status and engine message of a failed request', () => {
    expect(
      extractErrorMessage('engine GET /fs/extract?directory=%2Fp&path=a.docx -> 422: document is password-protected'),
    ).toBe('422: document is password-protected');
  });

  it('opens a .docx as read-only extracted text', async () => {
    await view.ngOnInit();
    await view.openFile(node('docs/a.docx'));
    fixture.detectChanges();
    await fixture.whenStable();

    expect(fsExtract).toHaveBeenCalledWith('/proj', 'docs/a.docx');
    expect(fsFile).not.toHaveBeenCalled();
    expect(view.editing()).toBeFalse();
    const el: HTMLElement = fixture.nativeElement;
    const box = el.querySelector('[data-testid="explorer-doc-preview"]');
    expect(box).not.toBeNull();
    expect(box?.querySelector('[data-testid="explorer-doc-text"]')?.textContent).toContain('Hello document');
    expect(box?.textContent).toContain('Report');
    // The editor must not open on a document (saving would clobber it).
    view.startEdit();
    expect(view.editing()).toBeFalse();
  });

  it('shows the engine error instead of the editor', async () => {
    fsExtract.and.rejectWith(new Error('engine GET /fs/extract?x -> 422: document is corrupt or unreadable: zip'));
    await view.ngOnInit();
    await view.openFile(node('b.xlsx'));
    fixture.detectChanges();
    await fixture.whenStable();

    expect(view.docError()).toBe('422: document is corrupt or unreadable: zip');
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid="explorer-doc-error"]')?.textContent).toContain('document is corrupt');
  });

  it('leaves PDF on the existing /fs/file path', async () => {
    await view.ngOnInit();
    await view.openFile(node('a.pdf'));

    expect(fsFile).toHaveBeenCalledWith('/proj', 'a.pdf');
    expect(fsExtract).not.toHaveBeenCalled();
    expect(view.docPreview()).toBeNull();
  });
});
