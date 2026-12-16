
import { Injectable, inject } from '@angular/core';

import { EngineClient } from './engine-client.service';
import type { FsResolveResult, PathResolveStatus } from './engine.dtos';

const CACHE_TTL_MS = 60_000;
const BATCH_DELAY_MS = 120;

interface CacheEntry {
  at: number;
  result: FsResolveResult;
}

interface Deferred {
  inputs: Map<string, (result: FsResolveResult) => void>;
}

@Injectable({ providedIn: 'root' })
export class PathResolveStore {
  private readonly engine = inject(EngineClient);

  private readonly cache = new Map<string, CacheEntry>();
  private readonly inflight = new Map<string, Promise<FsResolveResult>>();
  private readonly pending = new Map<string, Map<string, Deferred>>();
  private timer: ReturnType<typeof setTimeout> | null = null;

  async resolve(
    directory: string,
    inputs: readonly string[],
  ): Promise<Map<string, FsResolveResult>> {
    const out = new Map<string, FsResolveResult>();
    if (!directory || inputs.length === 0) {
      return out;
    }
    const unique = [...new Set(inputs.filter((i) => !!i && i.trim().length > 0))];
    const results = await Promise.all(unique.map((input) => this.one(directory, input)));
    unique.forEach((input, index) => {
      const result = results[index];
      if (result) {
        out.set(input, result);
      }
    });
    return out;
  }

  private one(directory: string, input: string): Promise<FsResolveResult> {
    const key = `${directory}\u0000${input}`;
    const cached = this.cache.get(key);
    if (cached && Date.now() - cached.at < CACHE_TTL_MS) {
      return Promise.resolve(cached.result);
    }
    const running = this.inflight.get(key);
    if (running) {
      return running;
    }
    const promise = new Promise<FsResolveResult>((resolve) => {
      let bucket = this.pending.get(directory);
      if (!bucket) {
        bucket = new Map<string, Deferred>();
        this.pending.set(directory, bucket);
      }
      let deferred = bucket.get(input);
      if (!deferred) {
        deferred = { inputs: new Map() };
        bucket.set(input, deferred);
      }
      deferred.inputs.set(key, resolve);
      this.scheduleFlush();
    }).then((result) => {
      this.cache.set(key, { at: Date.now(), result });
      this.inflight.delete(key);
      return result;
    });
    this.inflight.set(key, promise);
    return promise;
  }

  private scheduleFlush(): void {
    if (this.timer !== null) {
      return;
    }
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.flush();
    }, BATCH_DELAY_MS);
  }

  private async flush(): Promise<void> {
    const batches = [...this.pending.entries()];
    this.pending.clear();
    for (const [directory, bucket] of batches) {
      const inputs = [...bucket.keys()];
      let results: FsResolveResult[];
      try {
        results = await this.engine.fsResolve(directory, inputs);
      } catch {
        results = [];
      }
      const byInput = new Map(results.map((r) => [r.input, r]));
      for (const [input, deferred] of bucket) {
        const result = byInput.get(input) ?? { input, status: 'unavailable' as const };
        for (const done of deferred.inputs.values()) {
          done(result);
        }
      }
    }
  }

  clear(): void {
    this.cache.clear();
  }
}

/** True when the resolution points at something clickable. */
export function isResolvedPath(status: PathResolveStatus): boolean {
  return status === 'exact' || status === 'suffix' || status === 'ambiguous';
}
