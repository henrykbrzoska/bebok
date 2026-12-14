/**
 * Fleet availability of the open chat session (`GET /session/{id}/fleet`).
 *
 * Root store so the right drawer can show the indicator on the "Agents" pill
 * even while the Agents panel is closed, and the panel can render the full
 * bar with the revive action. Refetches (debounced) on the session's task /
 * turn events, on `fleet.revived`, on `config.changed` for its directory and
 * after an SSE reconnect - never polls.
 */

import { Injectable, computed, effect, inject, signal } from '@angular/core';

import { EngineClient } from '../../core/engine-client.service';
import { EngineEvent, FleetReviveResult, FleetStatus } from '../../core/engine.dtos';
import { EventsStore } from '../../core/events.store';
import { ChatSessionStore } from '../../views/chat/chat-session.store';

/** Coarse state for the dot: usable, usable with problems, broken, not applicable. */
export type FleetIndicator = 'ok' | 'warn' | 'down' | 'off';

const SESSION_EVENTS: ReadonlySet<string> = new Set([
  'task.started',
  'task.ended',
  'task.aborted',
  'session.updated',
  'fleet.revived',
]);

const REFRESH_DEBOUNCE_MS = 250;

@Injectable({ providedIn: 'root' })
export class FleetStatusStore {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);
  private readonly session = inject(ChatSessionStore);

  readonly status = signal<FleetStatus | null>(null);
  readonly reviving = signal(false);

  private readonly sessionId = computed(() => this.session.meta()?.id ?? null);
  private timer: ReturnType<typeof setTimeout> | undefined;
  private lastReconnect = this.events.reconnectVersion();

  /** Dot state derived from the status. */
  readonly indicator = computed<FleetIndicator | null>(() => {
    const s = this.status();
    if (!s) {
      return null;
    }
    if (s.available) {
      const degraded = s.stale > 0 || s.members.some((m) => !m.modelListed);
      return degraded ? 'warn' : 'ok';
    }
    // Not the orchestrator / a sub-agent / a CLI turn: the fleet simply does
    // not apply here - neutral, not an error.
    if (s.reason === 'notOrchestrator' || s.reason === 'subagent' || s.reason === 'cli') {
      return 'off';
    }
    return 'down';
  });

  constructor() {
    effect(() => {
      const id = this.sessionId();
      this.status.set(null);
      if (id) {
        void this.refresh(id);
      }
    });
    effect(() => {
      const v = this.events.reconnectVersion();
      if (v !== this.lastReconnect) {
        this.lastReconnect = v;
        this.scheduleRefresh();
      }
    });
    this.events.onEvent((ev) => this.handleEvent(ev));
  }

  /** Repair the fleet; `switchAgent` also moves the session to the orchestrator. */
  async revive(switchAgent = false): Promise<FleetReviveResult | null> {
    const id = this.sessionId();
    if (!id || this.reviving()) {
      return null;
    }
    this.reviving.set(true);
    try {
      const result = await this.engine.reviveFleet(id, switchAgent);
      if (this.sessionId() === id) {
        this.status.set(result.status);
      }
      return result;
    } finally {
      this.reviving.set(false);
    }
  }

  private handleEvent(ev: EngineEvent): void {
    const id = this.sessionId();
    if (!id) {
      return;
    }
    if (ev.type === 'config.changed') {
      if (!ev.directory || ev.directory === this.session.directory()) {
        this.scheduleRefresh();
      }
      return;
    }
    if (ev.sessionID === id && SESSION_EVENTS.has(ev.type)) {
      this.scheduleRefresh();
    }
  }

  private scheduleRefresh(): void {
    if (this.timer !== undefined) {
      return;
    }
    this.timer = setTimeout(() => {
      this.timer = undefined;
      const id = this.sessionId();
      if (id) {
        void this.refresh(id);
      }
    }, REFRESH_DEBOUNCE_MS);
  }

  private async refresh(id: string): Promise<void> {
    try {
      const status = await this.engine.sessionFleet(id);
      if (this.sessionId() === id) {
        this.status.set(status);
      }
    } catch {
      /* non-critical; the next event retries */
    }
  }
}
