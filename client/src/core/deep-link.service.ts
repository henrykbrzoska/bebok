/**
 * `bebok://` deep links (desktop shell only).
 *
 * The Tauri shell (`tauri-plugin-deep-link` + single-instance) queues every
 * URL the OS hands it - at cold start and while running - and emits
 * `deep-link://pending`. We drain the queue through the `deep_link_take`
 * command (so a link that arrived before the webview listened is not lost)
 * and route it:
 *
 * - `bebok://join/<url-encoded join link>` -> the Join screen with the link
 *   prefilled. The join link carries the secret invite token in its `#`
 *   fragment, so it is handed over in memory (`pendingJoinLink`), never put
 *   into the router URL.
 *
 * In the browser build `start()` is a no-op.
 */

import { Injectable, inject, signal } from '@angular/core';
import { Router } from '@angular/router';

@Injectable({ providedIn: 'root' })
export class DeepLinkService {
  private readonly router = inject(Router);
  private started = false;

  /** Join link waiting for the Join screen to pick it up (consumed once). */
  readonly pendingJoinLink = signal<string | null>(null);

  /** Hook up the shell queue; safe to call more than once. */
  async start(): Promise<void> {
    if (this.started || typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) {
      return;
    }
    this.started = true;
    try {
      const { listen } = await import('@tauri-apps/api/event');
      await listen('deep-link://pending', () => void this.drain());
      await this.drain();
    } catch (err) {
      console.warn('deep links unavailable', err);
    }
  }

  /** Take the join link handed over by a deep link (null when none). */
  takeJoinLink(): string | null {
    const link = this.pendingJoinLink();
    this.pendingJoinLink.set(null);
    return link;
  }

  private async drain(): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');
    const urls = await invoke<string[]>('deep_link_take');
    for (const url of urls) {
      this.handle(url);
    }
  }

  /** Route one `bebok://...` URL (unknown shapes are ignored). */
  handle(url: string): void {
    const join = parseJoinDeepLink(url);
    if (join) {
      this.pendingJoinLink.set(join);
      void this.router.navigate(['/join']);
    }
  }
}

/**
 * `bebok://join/<encodeURIComponent(link)>` -> the decoded join link, or null
 * when the URL is not a join deep link or carries no `#token`.
 */
export function parseJoinDeepLink(url: string): string | null {
  const m = /^bebok:\/\/join\/?(.*)$/i.exec(url.trim());
  if (!m) {
    return null;
  }
  let link: string;
  try {
    link = decodeURIComponent(m[1]);
  } catch {
    return null;
  }
  link = link.trim();
  return /^https?:\/\/.+\/j\/[^#]+#.+/i.test(link) ? link : null;
}
