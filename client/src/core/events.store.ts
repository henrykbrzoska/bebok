
import { Injectable, inject, signal } from '@angular/core';

import { authFetch } from './auth.interceptor';
import { EngineClient } from './engine-client.service';
import { EngineEvent } from './engine.dtos';
import { isCapacitorShell } from './transport.strategy';

/** `error` (F0-1) is the explicit "we tried and could not reach the engine" */
export type SseState = 'idle' | 'connecting' | 'live' | 'reconnecting' | 'error' | 'unauthorized';

const BASE_RECONNECT_DELAY_MS = 1_500;
const MAX_RECONNECT_DELAY_MS = 30_000;

type Listener = (event: EngineEvent) => void;

/**
 * Event families the phone never renders: the agent browser frame stream and
 * the terminal (PTY). Dropped before fan-out in the Capacitor shell so the
 * chat does not wake up for them (they are desktop-only screens).
 */
function isDesktopOnlyEvent(type: string): boolean {
  return (
    type === 'browser.frame' ||
    type === 'browser.closed' ||
    type.startsWith('pty.') ||
    type === 'computer.frame'
  );
}

@Injectable({ providedIn: 'root' })
export class EventsStore {
  private readonly engine = inject(EngineClient);

  readonly state = signal<SseState>('idle');
  readonly reconnectVersion = signal(0);

  private listeners = new Set<Listener>();
  /** Fixed for the page lifetime; drops desktop-only families on mobile. */
  private readonly mobileShell = isCapacitorShell();
  private started = false;
  private stopped = false;
  private running = false;
  private controller: AbortController | null = null;
  private everLive = false;
  private currentDelay = BASE_RECONNECT_DELAY_MS;
  /** Resolves the current backoff sleep early (see `retryNow`). */
  private wake: (() => void) | null = null;
  /**
   * Tab became visible: retry at once. While the loop is sleeping in backoff it
   * is "running", so the sleep itself is cut short instead of starting a second loop.
   */
  private readonly onVisibilityChange = (): void => {
    if (this.stopped || document.visibilityState !== 'visible') {
      return;
    }
    if (this.running) {
      this.retryNow();
    } else {
      this.started = true;
      this.running = true;
      void this.run();
    }
  };

  onEvent(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /**
   * Fan out an event synthesised on the client (WP-3: a notification action
   * resolved a permission while the SSE frame may not have arrived yet). Same
   * delivery path as a real SSE event, so views update immediately.
   */
  publishLocal(event: EngineEvent): void {
    for (const listener of [...this.listeners]) {
      try {
        listener(event);
      } catch (err) {
        console.error('events.store listener failed', err);
      }
    }
  }

  /** Ensure the event stream is open (idempotent across views). */
  start(): void {
    if (this.started || this.running) {
      return;
    }
    this.started = true;
    this.stopped = false;
    this.running = true;
    this.registerVisibilityListener();
    void this.run();
  }

  stop(): void {
    this.stopped = true;
    this.running = false;
    this.controller?.abort();
    this.controller = null;
    this.currentDelay = BASE_RECONNECT_DELAY_MS;
    this.wake?.();
    this.state.set('idle');
    this.unregisterVisibilityListener();
  }

  /**
   * Skip the rest of the backoff and try again now (banner "Retry now", tab
   * became visible). Resets the delay so a failing engine is not hammered later.
   */
  retryNow(): void {
    this.currentDelay = BASE_RECONNECT_DELAY_MS;
    this.wake?.();
  }

  /** Reconnect after a config change: stop, drop credentials, start fresh. */
  restart(): void {
    this.stop();
    this.started = false;
    this.everLive = false;
    this.start();
  }

  private async run(): Promise<void> {
    while (!this.stopped) {
      let connection = this.engine.connection();
      if (!connection) {
        this.state.set('connecting');
        try {
          connection = await this.engine.connect();
        } catch {
          // The user disconnected on purpose: stay down until they reconnect.
          if (this.engine.isDisconnected()) {
            this.state.set('idle');
            this.started = false;
            break;
          }
          // Never reached the engine at all -> surface an error, keep retrying.
          this.state.set(this.everLive ? 'reconnecting' : 'error');
          await this.backoffSleep();
          continue;
        }
      }

      const controller = new AbortController();
      this.controller = controller;
      this.state.set('connecting');

      try {
        const res = await authFetch(`${connection.baseUrl}/event`, {
          method: 'GET',
          headers: { Accept: 'text/event-stream' },
          signal: controller.signal,
        });
        if (res.status === 401) {
          this.state.set('unauthorized');
          this.started = false;
          break;
        }
        if (!res.ok || !res.body) {
          throw new Error(`SSE /event -> ${res.status}`);
        }

        this.currentDelay = BASE_RECONNECT_DELAY_MS;
        this.state.set('live');
        this.everLive = true;
        this.reconnectVersion.update((v) => v + 1);
        await this.readStream(res.body, controller.signal);

        // Stream ended cleanly (server restarted/closed) -> reconnect.
        if (!this.stopped) {
          this.engine.forgetConnection();
          this.state.set('reconnecting');
        }
      } catch (err) {
        if (this.stopped || controller.signal.aborted) {
          break;
        }
        // Re-resolve the engine on the next attempt (embedded engine relaunch,
        // address changed in another tab).
        this.engine.forgetConnection();
        this.state.set(this.everLive ? 'reconnecting' : 'error');
      } finally {
        this.controller = null;
      }

      if (!this.stopped) {
        await this.backoffSleep();
      }
    }
    this.running = false;
  }

  private async readStream(body: ReadableStream<Uint8Array>, signal: AbortSignal): Promise<void> {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    let buffer = '';
    try {
      for (;;) {
        if (signal.aborted) {
          return;
        }
        const { done, value } = await reader.read();
        if (done) {
          return;
        }
        buffer += decoder.decode(value, { stream: true }).replace(/\r\n/g, '\n');
        let sep: number;
        while ((sep = buffer.indexOf('\n\n')) >= 0) {
          const block = buffer.slice(0, sep);
          buffer = buffer.slice(sep + 2);
          this.dispatch(block);
        }
      }
    } finally {
      reader.releaseLock();
    }
  }

  private dispatch(block: string): void {
    let data: string | null = null;
    for (const line of block.split('\n')) {
      if (line.startsWith(':')) {
        continue;
      }
      if (line.startsWith('data:')) {
        const value = line.slice(5).trimStart();
        data = data === null ? value : `${data}\n${value}`;
      }
    }
    if (data === null || data === '') {
      return;
    }
    let event: EngineEvent;
    try {
      event = JSON.parse(data) as EngineEvent;
    } catch {
      return;
    }
    if (this.mobileShell && isDesktopOnlyEvent(event.type)) {
      return;
    }
    for (const listener of [...this.listeners]) {
      try {
        listener(event);
      } catch (err) {
        console.error('events.store listener failed', err);
      }
    }
  }

  /**
   * Exponential backoff: 1.5 s → 30 s, reset on live. The sleep can be cut
   * short by `retryNow()` / `stop()` through `wake`.
   */
  private backoffSleep(): Promise<void> {
    const delay = this.currentDelay;
    this.currentDelay = Math.min(this.currentDelay * 2, MAX_RECONNECT_DELAY_MS);
    return new Promise((resolve) => {
      const finish = (): void => {
        clearTimeout(timer);
        this.wake = null;
        resolve();
      };
      const timer = setTimeout(finish, delay);
      this.wake = finish;
    });
  }

  private registerVisibilityListener(): void {
    if (typeof document === 'undefined') {
      return;
    }
    document.addEventListener('visibilitychange', this.onVisibilityChange);
  }

  private unregisterVisibilityListener(): void {
    if (typeof document === 'undefined') {
      return;
    }
    document.removeEventListener('visibilitychange', this.onVisibilityChange);
  }
}
