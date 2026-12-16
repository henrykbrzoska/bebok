
import { Injectable, inject, signal } from '@angular/core';
import { Router } from '@angular/router';

@Injectable({ providedIn: 'root' })
export class DeepLinkService {
  private readonly router = inject(Router);
  private started = false;

  readonly pendingJoinLink = signal<string | null>(null);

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

  handle(url: string): void {
    const join = parseJoinDeepLink(url);
    if (join) {
      this.pendingJoinLink.set(join);
      void this.router.navigate(['/join']);
    }
  }
}

/** `bebok://join/<encodeURIComponent(link)>` -> the decoded join link, or null */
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
