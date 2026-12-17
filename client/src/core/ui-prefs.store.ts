
import { Injectable, signal } from '@angular/core';

const KEY_SIDEBAR = 'bebok.ui.sidebarVisible';
const KEY_SIDEBAR_WIDTH = 'bebok.ui.sidebarWidth';
const KEY_SHELL_SIDEBAR_EXPANDED = 'bebok.ui.shell.sidebarExpanded';
const KEY_SHELL_SIDEBAR_WIDTH = 'bebok.ui.shell.sidebarWidth';
const KEY_RIGHT_DRAWER_OPEN = 'bebok.ui.shell.rightDrawerOpen';
const KEY_RIGHT_DRAWER_PANELS = 'bebok.ui.shell.rightDrawerPanels';
const KEY_RIGHT_DRAWER_WIDTH = 'bebok.ui.shell.rightDrawerWidth';
const KEY_RIGHT_DRAWER_COLLAPSED = 'bebok.ui.shell.rightDrawerCollapsed';
const KEY_EXPAND_TOOL_CALLS = 'bebok.ui.chat.expandToolCalls';

export const DEFAULT_SIDEBAR_WIDTH = 230;
export const MIN_SIDEBAR_WIDTH = 150;
export const MAX_SIDEBAR_WIDTH = 480;

/** Right drawer (redesign): 320px by default (F9-2, was 280), drag-resizable. */
export const DEFAULT_DRAWER_WIDTH = 320;
export const MIN_DRAWER_WIDTH = 280;
export const MAX_DRAWER_WIDTH = 560;

/** Shell left sidebar: 252px by default (matches `--sidebar-width`), drag-resizable. */
export const DEFAULT_SHELL_SIDEBAR_WIDTH = 252;
export const MIN_SHELL_SIDEBAR_WIDTH = 190;
export const MAX_SHELL_SIDEBAR_WIDTH = 560;

/** The stacked sections of the right drawer - independent, not tabs. */
export interface RightDrawerPanels {
  session: boolean;
  explorer: boolean;
  terminal: boolean;
  agents: boolean;
  changes: boolean;
  preview: boolean;
  browser: boolean;
  screen: boolean;
  batch: boolean;
  git: boolean;
  debug: boolean;
}

const DEFAULT_PANELS: RightDrawerPanels = {
  session: true,
  explorer: true,
  terminal: false,
  agents: false,
  changes: false,
  preview: false,
  browser: false,
  screen: false,
  batch: false,
  git: false,
  debug: false,
};

export type RightDrawerPanelId = keyof RightDrawerPanels;

export const RIGHT_DRAWER_PANEL_IDS: readonly RightDrawerPanelId[] = [
  'session',
  'explorer',
  'terminal',
  'agents',
  'changes',
  'preview',
  'browser',
  'screen',
  'batch',
  'git',
  'debug',
];

/** F9-2: collapsed (body hidden, header kept) state per stacked panel. */
export type RightDrawerCollapsed = Record<RightDrawerPanelId, boolean>;

const DEFAULT_COLLAPSED: RightDrawerCollapsed = {
  session: false,
  explorer: false,
  terminal: false,
  agents: false,
  changes: false,
  preview: false,
  browser: false,
  screen: false,
  batch: false,
  git: false,
  debug: false,
};

/** F9-2: one "open this panel and bring it into view" request. Consumers */
export interface RightDrawerReveal {
  panel: RightDrawerPanelId;
  nonce: number;
  at: number;
}

function readBool(key: string, fallback: boolean): boolean {
  try {
    const raw = localStorage.getItem(key);
    if (raw === null) {
      return fallback;
    }
    return raw === 'true';
  } catch {
    return fallback;
  }
}

function writeString(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
  }
}

function readNumber(key: string, fallback: number, min: number, max: number): number {
  try {
    const raw = localStorage.getItem(key);
    if (raw === null) {
      return fallback;
    }
    const value = Number(raw);
    if (!Number.isFinite(value)) {
      return fallback;
    }
    return Math.min(max, Math.max(min, value));
  } catch {
    return fallback;
  }
}

function readWidth(): number {
  return readNumber(KEY_SIDEBAR_WIDTH, DEFAULT_SIDEBAR_WIDTH, MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
}

function readPanels(): RightDrawerPanels {
  try {
    const raw = localStorage.getItem(KEY_RIGHT_DRAWER_PANELS);
    if (!raw) {
      return { ...DEFAULT_PANELS };
    }
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    return {
      session: typeof parsed['session'] === 'boolean' ? parsed['session'] : DEFAULT_PANELS.session,
      explorer:
        typeof parsed['explorer'] === 'boolean' ? parsed['explorer'] : DEFAULT_PANELS.explorer,
      terminal:
        typeof parsed['terminal'] === 'boolean' ? parsed['terminal'] : DEFAULT_PANELS.terminal,
      agents: typeof parsed['agents'] === 'boolean' ? parsed['agents'] : DEFAULT_PANELS.agents,
      changes:
        typeof parsed['changes'] === 'boolean' ? parsed['changes'] : DEFAULT_PANELS.changes,
      preview: typeof parsed['preview'] === 'boolean' ? parsed['preview'] : DEFAULT_PANELS.preview,
      browser:
        typeof parsed['browser'] === 'boolean' ? parsed['browser'] : DEFAULT_PANELS.browser,
      screen: typeof parsed['screen'] === 'boolean' ? parsed['screen'] : DEFAULT_PANELS.screen,
      batch: typeof parsed['batch'] === 'boolean' ? parsed['batch'] : DEFAULT_PANELS.batch,
      git: typeof parsed['git'] === 'boolean' ? parsed['git'] : DEFAULT_PANELS.git,
      debug: typeof parsed['debug'] === 'boolean' ? parsed['debug'] : DEFAULT_PANELS.debug,
    };
  } catch {
    return { ...DEFAULT_PANELS };
  }
}

function readCollapsed(): RightDrawerCollapsed {
  try {
    const raw = localStorage.getItem(KEY_RIGHT_DRAWER_COLLAPSED);
    if (!raw) {
      return { ...DEFAULT_COLLAPSED };
    }
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    const out = { ...DEFAULT_COLLAPSED };
    for (const id of RIGHT_DRAWER_PANEL_IDS) {
      if (typeof parsed[id] === 'boolean') {
        out[id] = parsed[id] as boolean;
      }
    }
    return out;
  } catch {
    return { ...DEFAULT_COLLAPSED };
  }
}

@Injectable({ providedIn: 'root' })
export class UiPrefsStore {
  readonly sidebarVisible = signal(readBool(KEY_SIDEBAR, true));
  readonly sidebarWidth = signal(readWidth());

  readonly sidebarExpanded = signal(readBool(KEY_SHELL_SIDEBAR_EXPANDED, true));
  readonly shellSidebarWidth = signal(
    readNumber(
      KEY_SHELL_SIDEBAR_WIDTH,
      DEFAULT_SHELL_SIDEBAR_WIDTH,
      MIN_SHELL_SIDEBAR_WIDTH,
      MAX_SHELL_SIDEBAR_WIDTH,
    ),
  );
  readonly rightDrawerOpen = signal(readBool(KEY_RIGHT_DRAWER_OPEN, true));
  readonly rightDrawerPanels = signal<RightDrawerPanels>(readPanels());
  readonly rightDrawerWidth = signal(
    readNumber(KEY_RIGHT_DRAWER_WIDTH, DEFAULT_DRAWER_WIDTH, MIN_DRAWER_WIDTH, MAX_DRAWER_WIDTH),
  );
  readonly rightDrawerCollapsed = signal<RightDrawerCollapsed>(readCollapsed());
  readonly rightDrawerReveal = signal<RightDrawerReveal | null>(null);
  private revealNonce = 0;
  readonly expandToolCallsByDefault = signal(readBool(KEY_EXPAND_TOOL_CALLS, false));

  toggleSidebar(): void {
    this.setSidebarVisible(!this.sidebarVisible());
  }

  setSidebarVisible(visible: boolean): void {
    this.sidebarVisible.set(visible);
    writeString(KEY_SIDEBAR, String(visible));
  }

  setSidebarWidth(px: number): void {
    const clamped = Math.min(MAX_SIDEBAR_WIDTH, Math.max(MIN_SIDEBAR_WIDTH, Math.round(px)));
    this.sidebarWidth.set(clamped);
    writeString(KEY_SIDEBAR_WIDTH, String(clamped));
  }

  toggleSidebarExpanded(): void {
    this.setSidebarExpanded(!this.sidebarExpanded());
  }

  setSidebarExpanded(expanded: boolean): void {
    this.sidebarExpanded.set(expanded);
    writeString(KEY_SHELL_SIDEBAR_EXPANDED, String(expanded));
  }

  setShellSidebarWidth(px: number): void {
    const clamped = Math.min(
      MAX_SHELL_SIDEBAR_WIDTH,
      Math.max(MIN_SHELL_SIDEBAR_WIDTH, Math.round(px)),
    );
    this.shellSidebarWidth.set(clamped);
    writeString(KEY_SHELL_SIDEBAR_WIDTH, String(clamped));
  }

  toggleRightDrawer(): void {
    this.setRightDrawerOpen(!this.rightDrawerOpen());
  }

  setRightDrawerOpen(open: boolean): void {
    this.rightDrawerOpen.set(open);
    writeString(KEY_RIGHT_DRAWER_OPEN, String(open));
  }

  toggleRightDrawerPanel(panel: keyof RightDrawerPanels): void {
    const next = { ...this.rightDrawerPanels(), [panel]: !this.rightDrawerPanels()[panel] };
    this.rightDrawerPanels.set(next);
    writeString(KEY_RIGHT_DRAWER_PANELS, JSON.stringify(next));
  }

  setRightDrawerPanel(panel: RightDrawerPanelId, open: boolean): void {
    if (this.rightDrawerPanels()[panel] === open) {
      return;
    }
    const next = { ...this.rightDrawerPanels(), [panel]: open };
    this.rightDrawerPanels.set(next);
    writeString(KEY_RIGHT_DRAWER_PANELS, JSON.stringify(next));
  }

  setRightDrawerWidth(px: number): void {
    const clamped = Math.min(MAX_DRAWER_WIDTH, Math.max(MIN_DRAWER_WIDTH, Math.round(px)));
    this.rightDrawerWidth.set(clamped);
    writeString(KEY_RIGHT_DRAWER_WIDTH, String(clamped));
  }

  toggleRightDrawerPanelCollapsed(panel: RightDrawerPanelId): void {
    this.setRightDrawerPanelCollapsed(panel, !this.rightDrawerCollapsed()[panel]);
  }

  setRightDrawerPanelCollapsed(panel: RightDrawerPanelId, collapsed: boolean): void {
    if (this.rightDrawerCollapsed()[panel] === collapsed) {
      return;
    }
    const next = { ...this.rightDrawerCollapsed(), [panel]: collapsed };
    this.rightDrawerCollapsed.set(next);
    writeString(KEY_RIGHT_DRAWER_COLLAPSED, JSON.stringify(next));
  }

  revealRightDrawerPanel(panel: RightDrawerPanelId, openDrawer = true): void {
    if (openDrawer) {
      this.setRightDrawerOpen(true);
    }
    this.setRightDrawerPanel(panel, true);
    this.setRightDrawerPanelCollapsed(panel, false);
    this.revealNonce += 1;
    this.rightDrawerReveal.set({ panel, nonce: this.revealNonce, at: Date.now() });
  }

  toggleExpandToolCallsByDefault(): void {
    this.setExpandToolCallsByDefault(!this.expandToolCallsByDefault());
  }

  setExpandToolCallsByDefault(expand: boolean): void {
    this.expandToolCallsByDefault.set(expand);
    writeString(KEY_EXPAND_TOOL_CALLS, String(expand));
  }
}
