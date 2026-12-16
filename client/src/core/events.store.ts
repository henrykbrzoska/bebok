
import { Injectable, inject, signal } from '@angular/core';

import { authFetch } from './auth.interceptor';
import { EngineClient } from './engine-client.service';
import { EngineEvent } from './engine.dtos';

/** `error` (F0-1) is the explicit "we tried and could not reach the engine" */
export type SseState = 'idle' | 'connecting' | 'live' | 'reconnecting' | 'error' | 'unauthorized';

const BASE_RECONNECT_DELAY_MS = 1_500;
const MAX_RECONNECT_DELAY_MS = 30_000;

type Listener = (event: EngineEvent) => void;

@Injectable({ providedIn: 'root' })
export class EventsStore {
  private readonly engine = inject(EngineClient);

  readonly state = signal<SseState>('idle');
  readonly reconnectVersion = signal(0);

  private listeners = new Set<Listener>();
  private started = false;
  private stopped = false;
  private running = false;
  private controller: AbortController | null = null;
  private everLive = false;
  private currentDelay = BASE_RECONNECT_DELAY_MS;
  private readonly onVisibilityChange = (): void => {
    if (!this.stopped && document.visibilityState === 'visible' && !this.running) {
      void this.run();
    }
  };

  onEvent(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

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
    this.state.set('idle');
    this.unregisterVisibilityListener();
  }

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
        } catch (err) {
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
      } catch (err) {
        if (this.stopped || controller.signal.aborted) {
          break;
        }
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
    for (const listener of [...this.listeners]) {
      try {
        listener(event);
      } catch (err) {
        console.error('events.store listener failed', err);
      }
    }
  }

  private backoffSleep(): Promise<void> {
    const delay = this.currentDelay;
    this.currentDelay = Math.min(this.currentDelay * 2, MAX_RECONNECT_DELAY_MS);
    return this.sleep(delay);
  }

  private sleep(ms: number): Promise<void> {
    return new Promise((resolve) => setTimeout(resolve, ms));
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
