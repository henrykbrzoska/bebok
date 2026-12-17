
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  afterRenderEffect,
  inject,
  signal,
  untracked,
} from '@angular/core';

import { RightDrawerPanelId } from '../../core/ui-prefs.store';
import { I18nService } from '../../i18n/i18n.service';
import { DebugPanel } from '../debug-panel/debug-panel';
import { ShellStore } from '../shell/shell.store';
import { AgentsPanel } from './panels/agents-panel';
import { BatchPanel } from './panels/batch-panel';
import { BrowserPanel } from './panels/browser-panel';
import { ChangesPanel } from './panels/changes-panel';
import { ExplorerPanel } from './panels/explorer-panel';
import { GitPanel } from './panels/git-panel';
import { PreviewPanel } from './panels/preview-panel';
import { ScreenPanel } from './panels/screen-panel';
import { SessionPanel } from './panels/session-panel';
import { TerminalPanel } from './panels/terminal-panel';
import { FleetIndicator, FleetStatusStore } from './fleet-status.store';

type PanelId = RightDrawerPanelId;

const REVEAL_STALE_MS = 3000;
const REVEAL_SETTLE_MS = 2000;

@Component({
  selector: 'app-right-drawer',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [
    SessionPanel,
    ExplorerPanel,
    TerminalPanel,
    AgentsPanel,
    ChangesPanel,
    PreviewPanel,
    BrowserPanel,
    ScreenPanel,
    BatchPanel,
    GitPanel,
    DebugPanel,
  ],
  templateUrl: './right-drawer.html',
  styleUrl: './right-drawer.css',
})
export class RightDrawer {
  readonly shell = inject(ShellStore);
  private readonly i18n = inject(I18nService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);

  readonly t = this.i18n.t.bind(this.i18n);
  readonly fleet = inject(FleetStatusStore);
  readonly panels = this.shell.rightDrawerPanels;
  readonly collapsed = this.shell.rightDrawerCollapsed;
  readonly width = this.shell.rightDrawerWidth;

  readonly pills: {
    id: PanelId;
    labelKey:
      | 'drawer.session'
      | 'drawer.explorer'
      | 'drawer.terminal'
      | 'drawer.agents'
      | 'drawer.changes'
      | 'drawer.preview'
      | 'drawer.browser'
      | 'drawer.screen'
      | 'drawer.batch'
      | 'drawer.git'
      | 'drawer.debug';
  }[] = [
    { id: 'session', labelKey: 'drawer.session' },
    { id: 'explorer', labelKey: 'drawer.explorer' },
    { id: 'terminal', labelKey: 'drawer.terminal' },
    { id: 'agents', labelKey: 'drawer.agents' },
    { id: 'changes', labelKey: 'drawer.changes' },
    { id: 'preview', labelKey: 'drawer.preview' },
    { id: 'browser', labelKey: 'drawer.browser' },
    { id: 'screen', labelKey: 'drawer.screen' },
    { id: 'batch', labelKey: 'drawer.batch' },
    { id: 'git', labelKey: 'drawer.git' },
    { id: 'debug', labelKey: 'drawer.debug' },
  ];

  readonly resizing = signal(false);

  private dragPointerId: number | null = null;
  private dragStartX = 0;
  private dragStartWidth = 0;

  private lastRevealNonce = 0;
  private revealObserver: ResizeObserver | null = null;

  constructor() {
    const initial = this.shell.rightDrawerReveal();
    if (initial && Date.now() - initial.at > REVEAL_STALE_MS) {
      this.lastRevealNonce = initial.nonce;
    }
    inject(DestroyRef).onDestroy(() => this.revealObserver?.disconnect());
    afterRenderEffect(() => {
      const req = this.shell.rightDrawerReveal();
      if (!req || req.nonce === this.lastRevealNonce) {
        return;
      }
      this.lastRevealNonce = req.nonce;
      untracked(() => this.scrollPanelIntoView(req.panel));
    });
  }

  fleetLabel(state: FleetIndicator): string {
    switch (state) {
      case 'ok':
        return this.t('fleet.indicator.ok');
      case 'warn':
        return this.t('fleet.indicator.warn');
      case 'down':
        return this.t('fleet.indicator.down');
      default:
        return this.t('fleet.indicator.off');
    }
  }

  isOpen(panel: PanelId): boolean {
    return this.panels()[panel];
  }

  isCollapsed(panel: PanelId): boolean {
    return this.collapsed()[panel];
  }

  toggle(panel: PanelId): void {
    this.shell.toggleRightDrawerPanel(panel);
  }

  toggleCollapsed(panel: PanelId): void {
    this.shell.toggleRightDrawerPanelCollapsed(panel);
  }

  close(panel: PanelId, event: Event): void {
    event.stopPropagation();
    this.toggle(panel);
  }

  onResizeStart(event: PointerEvent): void {
    event.preventDefault();
    const handle = event.target as HTMLElement;
    this.dragPointerId = event.pointerId;
    this.dragStartX = event.clientX;
    this.dragStartWidth = this.width();
    this.resizing.set(true);
    handle.setPointerCapture(event.pointerId);
  }

  onResizeMove(event: PointerEvent): void {
    if (this.dragPointerId !== event.pointerId) {
      return;
    }
    this.shell.setRightDrawerWidth(this.dragStartWidth - (event.clientX - this.dragStartX));
  }

  onResizeEnd(event: PointerEvent): void {
    if (this.dragPointerId !== event.pointerId) {
      return;
    }
    (event.target as HTMLElement).releasePointerCapture(event.pointerId);
    this.dragPointerId = null;
    this.resizing.set(false);
  }

  private scrollPanelIntoView(panel: PanelId): void {
    const root = this.host.nativeElement;
    const scroller = root.querySelector<HTMLElement>('.panels');
    const section = root.querySelector<HTMLElement>(`[data-panel="${panel}"]`);
    if (!scroller || !section) {
      return;
    }
    const settle = (): void => scroller.scrollTo({ top: section.offsetTop, behavior: 'smooth' });
    settle();
    this.revealObserver?.disconnect();
    if (typeof ResizeObserver === 'undefined') {
      return;
    }
    const observer = new ResizeObserver(() => settle());
    observer.observe(section);
    this.revealObserver = observer;
    window.setTimeout(() => {
      observer.disconnect();
      if (this.revealObserver === observer) {
        this.revealObserver = null;
      }
    }, REVEAL_SETTLE_MS);
  }
}
