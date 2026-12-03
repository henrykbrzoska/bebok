/**
 * File-path resolution for links rendered from model text (chat markdown,
 * Preview panel).
 *
 * A path mentioned in prose is only a *guess*: the model writes
 * `template/sf/kawy/listing.phtml` while the real file sits at
 * `app/design/frontend/base/default/template/sf/kawy/listing.phtml`, and the
 * old behaviour - blindly joining the mention with the project root and
 * calling `GET /fs/file` - produced dead links ("Cannot open
 * template/sf/kawy/listing.phtml", HTTP 400 "not a file").
 *
 * This store asks the engine instead (`POST /fs/resolve`), which checks the
 * exact path first and then falls back to a suffix match against the project
 * file list, so a link either points at a real file or stops being a link.
 *
 * Requests are batched (one round-trip per project directory per ~120 ms
 * burst), de-duplicated and cached briefly, because a single chat message can
 * carry a dozen path chips and the same mention repeats across turns.
 *
 * Graceful degradation: an engine that does not serve `/fs/resolve` (older
 * build, MCP-derived client) makes every entry come back as `unavailable`,
 * and callers keep the pre-existing behaviour instead of breaking the link.
 */

import { Injectable, inject } from '@angular/core';

import { EngineClient } from './engine-client.service';
import type { FsResolveResult, PathResolveStatus } from './engine.dtos';

/** How long a resolution stays cached (project files change under us). */
const CACHE_TTL_MS = 60_000;
/** Burst window: anchors rendered together share one request. */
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

  /** `stamp(directory) + input` → resolution. */
  private readonly cache = new Map<string, CacheEntry>();
  /** `stamp(directory) + input` → promise of a resolution in flight. */
  private readonly inflight = new Map<string, Promise<FsResolveResult>>();
  /** Pending batch per directory. */
  private readonly pending = new Map<string, Map<string, Deferred>>();
  private timer: ReturnType<typeof setTimeout> | null = null;

  /**
   * Resolve `inputs` (as they appear in the rendered text, e.g.
   * `src/main.rs:42`) against `directory`. Returns a map keyed by the *input
   * string exactly as passed*; a missing key means resolution was not
   * possible at all.
   */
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

  /** One input: cache → in-flight → queued in the next batch. */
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

  /** Drop every cached resolution (called when the project files change). */
  clear(): void {
    this.cache.clear();
  }
}

/** True when the resolution points at something clickable. */
export function isResolvedPath(status: PathResolveStatus): boolean {
  return status === 'exact' || status === 'suffix' || status === 'ambiguous';
}
