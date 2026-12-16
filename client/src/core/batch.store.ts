
import { DestroyRef, Injectable, Signal, computed, inject, signal } from '@angular/core';

import { EngineClient } from './engine-client.service';
import {
  BatchProgressEvent,
  BatchRecord,
  BatchSubmittedEvent,
  EngineEvent,
} from './engine.dtos';
import { EventsStore } from './events.store';

const TERMINAL_STATES = new Set(['Completed', 'Failed', 'Cancelled']);

export function batchIsTerminal(state: string): boolean {
  return TERMINAL_STATES.has(state);
}

export interface BatchProgress {
  done: number;
  total: number;
}

@Injectable({ providedIn: 'root' })
export class BatchStore {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);
  private readonly destroyRef = inject(DestroyRef);

  readonly sessionId = signal<string | null>(null);
  readonly directory = signal<string | null>(null);
  readonly batches = signal<BatchRecord[]>([]);
  readonly progress = signal<Record<string, BatchProgress>>({});
  readonly loading = signal(false);
  readonly error = signal<string | null>(null);

  readonly active = computed(() => this.batches().filter((b) => !batchIsTerminal(b.state)));
  readonly done = computed(() => this.batches().filter((b) => batchIsTerminal(b.state)));

  private unsubscribe: (() => void) | null = null;

  load(sessionId: string, directory: string): void {
    if (this.sessionId() === sessionId && this.directory() === directory) {
      return;
    }
    this.sessionId.set(sessionId);
    this.directory.set(directory);
    this.batches.set([]);
    this.progress.set({});
    this.subscribe();
    void this.reload();
  }

  clear(): void {
    this.sessionId.set(null);
    this.directory.set(null);
    this.batches.set([]);
    this.progress.set({});
    this.unsubscribe?.();
    this.unsubscribe = null;
  }

  async reload(): Promise<void> {
    const sessionId = this.sessionId();
    const directory = this.directory();
    if (!sessionId || !directory) {
      return;
    }
    this.loading.set(true);
    this.error.set(null);
    try {
      const rows = await this.engine.sessionBatches(sessionId, directory);
      this.batches.set([...rows].reverse());
    } catch (e) {
      this.error.set(e instanceof Error ? e.message : String(e));
    } finally {
      this.loading.set(false);
    }
  }

  async submit(model: string, items: { messages: unknown[] }[]): Promise<string> {
    const sessionId = this.sessionId();
    const directory = this.directory();
    if (!sessionId || !directory) {
      throw new Error('batch store is not loaded');
    }
    const { batchID } = await this.engine.submitBatch(sessionId, { directory, model, items });
    await this.reload();
    return batchID;
  }

  async cancel(id: string): Promise<void> {
    const directory = this.directory();
    if (!directory) {
      return;
    }
    await this.engine.cancelBatch(id, directory);
    await this.reload();
  }

  batchProgress(id: string): Signal<BatchProgress | null> {
    return computed(() => this.progress()[id] ?? null);
  }

  private subscribe(): void {
    this.unsubscribe?.();
    this.unsubscribe = this.events.onEvent((ev: EngineEvent) => this.ingest(ev));
    this.destroyRef.onDestroy(() => this.unsubscribe?.());
  }

  ingest(ev: EngineEvent): void {
    const sessionId = this.sessionId();
    if (!sessionId || (ev.sessionID && ev.sessionID !== sessionId)) {
      return;
    }
    switch (ev.type) {
      case 'batch.submitted': {
        const p = ev.properties as unknown as BatchSubmittedEvent;
        this.progress.update((m) => ({ ...m, [p.batchID]: { done: 0, total: p.count } }));
        void this.reload();
        break;
      }
      case 'batch.progress': {
        const p = ev.properties as unknown as BatchProgressEvent;
        this.progress.update((m) => ({ ...m, [p.batchID]: { done: p.done, total: p.total } }));
        break;
      }
      case 'batch.completed':
      case 'batch.failed': {
        const p = ev.properties as unknown as { batchID: string };
        void this.reloadSingle(p.batchID);
        break;
      }
      default:
        break;
    }
  }

  private async reloadSingle(id: string): Promise<void> {
    const directory = this.directory();
    if (!directory) {
      return;
    }
    try {
      const record = await this.engine.getBatch(id, directory);
      this.batches.update((rows) => {
        const i = rows.findIndex((r) => r.id === id);
        if (i < 0) {
          return [record, ...rows];
        }
        const next = [...rows];
        next[i] = record;
        return next;
      });
      this.progress.update((m) => {
        const next = { ...m };
        delete next[id];
        return next;
      });
    } catch {
      await this.reload();
    }
  }
}
