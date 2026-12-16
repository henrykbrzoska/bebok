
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
      this.shares.set([]);
    }
  }

  set(shares: RemoteShare[]): void {
    this.shares.set(shares);
  }
}
