/**
 * Sessions shared by ANOTHER Bebok that this engine has joined
 * (`GET /share/remote`). The topbar shows a "Shared sessions" chip while the
 * list is non-empty; the join view pushes its fresh list here after every
 * join / leave so the chip reacts at once, and a slow poll catches engine
 * restarts (joined sessions live in engine memory only).
 */

import { DestroyRef, Injectable, computed, inject, signal } from '@angular/core';

import { EngineClient } from './engine-client.service';
import type { RemoteShare } from './engine.dtos';

const POLL_MS = 60_000;

@Injectable({ providedIn: 'root' })
export class JoinedSharesStore {
  private readonly engine = inject(EngineClient);

  readonly shares = signal<RemoteShare[]>([]);
  readonly count = computed(() => this.shares().length);

  constructor() {
    void this.refresh();
    const timer = setInterval(() => void this.refresh(), POLL_MS);
    inject(DestroyRef).onDestroy(() => clearInterval(timer));
  }

  async refresh(): Promise<void> {
    try {
      this.shares.set(await this.engine.listRemoteShares());
    } catch {
      // Engine not reachable yet, or an older engine without `/share/remote`.
      this.shares.set([]);
    }
  }

  /** The join view already fetched the list - adopt it without a request. */
  set(shares: RemoteShare[]): void {
    this.shares.set(shares);
  }
}
