
import { Injectable, computed, inject, signal } from '@angular/core';
import { ActivatedRoute, NavigationEnd, Router } from '@angular/router';

import { UiPrefsStore, type RightDrawerPanelId } from '../../core/ui-prefs.store';

export type Screen =
  | 'start'
  | 'connect'
  | 'chat'
  | 'explorer'
  | 'terminal'
  | 'debug'
  | 'stats'
  | 'schedules'
  | 'settings'
  | 'about'
  | 'updates'
  | 'join';

interface RouteSnapshot {
  screen: Screen;
  sessionId: string | null;
}

const FALLBACK: RouteSnapshot = { screen: 'start', sessionId: null };

@Injectable({ providedIn: 'root' })
export class ShellStore {
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly prefs = inject(UiPrefsStore);

  private readonly snapshot = signal<RouteSnapshot>(FALLBACK);

  readonly activeScreen = computed<Screen>(() => this.snapshot().screen);
  readonly currentSessionId = computed<string | null>(() => this.snapshot().sessionId);
  readonly isChat = computed(() => this.activeScreen() === 'chat');

  readonly sidebarExpanded = this.prefs.sidebarExpanded;
  readonly sidebarWidth = this.prefs.shellSidebarWidth;
  readonly rightDrawerOpen = this.prefs.rightDrawerOpen;
  readonly rightDrawerPanels = this.prefs.rightDrawerPanels;
  readonly rightDrawerWidth = this.prefs.rightDrawerWidth;
  readonly rightDrawerCollapsed = this.prefs.rightDrawerCollapsed;
  readonly rightDrawerReveal = this.prefs.rightDrawerReveal;

  readonly commandPaletteOpen = signal(false);
  readonly projectSwitcherOpen = signal(false);

  constructor() {
    this.refresh();
    this.router.events.subscribe((event) => {
      if (event instanceof NavigationEnd) {
        this.refresh();
      }
    });
  }

  openCommandPalette(): void {
    this.commandPaletteOpen.set(true);
  }

  closeCommandPalette(): void {
    this.commandPaletteOpen.set(false);
  }

  toggleCommandPalette(): void {
    this.commandPaletteOpen.update((open) => !open);
  }

  openProjectSwitcher(): void {
    this.projectSwitcherOpen.set(true);
  }

  closeProjectSwitcher(): void {
    this.projectSwitcherOpen.set(false);
  }

  toggleProjectSwitcher(): void {
    this.projectSwitcherOpen.update((open) => !open);
  }

  toggleSidebar(): void {
    this.prefs.toggleSidebarExpanded();
  }

  toggleRightDrawer(): void {
    this.prefs.toggleRightDrawer();
  }

  toggleRightDrawerPanel(panel: RightDrawerPanelId): void {
    this.prefs.toggleRightDrawerPanel(panel);
  }

  setRightDrawerWidth(px: number): void {
    this.prefs.setRightDrawerWidth(px);
  }

  setSidebarWidth(px: number): void {
    this.prefs.setShellSidebarWidth(px);
  }

  toggleRightDrawerPanelCollapsed(panel: RightDrawerPanelId): void {
    this.prefs.toggleRightDrawerPanelCollapsed(panel);
  }

  revealRightDrawerPanel(panel: RightDrawerPanelId, openDrawer = true): void {
    this.prefs.revealRightDrawerPanel(panel, openDrawer);
  }

  private refresh(): void {
    let route = this.route.snapshot;
    while (route.firstChild) {
      route = route.firstChild;
    }
    const screen = route.data['screen'];
    this.snapshot.set({
      screen: isScreen(screen) ? screen : FALLBACK.screen,
      sessionId: route.paramMap.get('sessionID'),
    });
  }
}

const SCREENS: readonly string[] = [
  'start',
  'connect',
  'chat',
  'explorer',
  'terminal',
  'debug',
  'stats',
  'schedules',
  'settings',
  'about',
  'updates',
  'join',
];

function isScreen(value: unknown): value is Screen {
  return typeof value === 'string' && SCREENS.includes(value);
}
