
import { Injectable, inject } from '@angular/core';

import { EngineClient } from './engine-client.service';

export const VIEWER_ROUTE = '/browser-view';
export const VIEWER_WIDTH = 1360;
export const VIEWER_HEIGHT = 980;

/** URL of the viewer page for a session, relative to the app origin. */
export function viewerPath(sessionId: string): string {
  return `${VIEWER_ROUTE}?session=${encodeURIComponent(sessionId)}`;
}

/** Stable per-session window name so re-opening focuses instead of duplicating. */
export function viewerWindowName(sessionId: string): string {
  return `bebok-browser-${sessionId.replace(/[^a-zA-Z0-9-]/g, '_')}`;
}

/** `window.open` feature string sized for a 1280x800 page plus toolbar. */
export function viewerWindowFeatures(
  screen: { availWidth?: number; availHeight?: number } = {},
): string {
  const width = Math.min(VIEWER_WIDTH, screen.availWidth ?? VIEWER_WIDTH);
  const height = Math.min(VIEWER_HEIGHT, screen.availHeight ?? VIEWER_HEIGHT);
  return `popup=yes,width=${width},height=${height},resizable=yes,scrollbars=no`;
}

@Injectable({ providedIn: 'root' })
export class BrowserViewerService {
  private readonly engine = inject(EngineClient);

  /**
   * Desktop: a real browser window (own page, toolbar) started at `url`.
   * Browser mode: the remote-control viewer popup (the page lives in the engine's Chromium).
   */
  async open(sessionId: string, url = ''): Promise<boolean> {
    if (this.engine.isTauri()) {
      try {
        const { invoke } = await import('@tauri-apps/api/core');
        await invoke('open_browser_window', { sessionId, url: url || null });
        return true;
      } catch (err) {
        console.error('open_browser_window failed; falling back to the viewer popup', err);
      }
    }
    return this.openPopup(sessionId);
  }

  private openPopup(sessionId: string): boolean {
    if (typeof window === 'undefined') {
      return false;
    }
    const url = new URL(viewerPath(sessionId), window.location.origin).toString();
    const popup = window.open(
      url,
      viewerWindowName(sessionId),
      viewerWindowFeatures(window.screen),
    );
    if (!popup) {
      return false;
    }
    try {
      popup.focus();
    } catch {
    }
    return true;
  }
}
