/**
 * Collaboration in a shared session (session sharing cz. 2): file locks,
 * the host <-> guest chat, who is there, and the conflicts (`share_negotiate`)
 * waiting for an answer.
 *
 * One store per panel (provided by the component, not root). It serves both
 * sides:
 * - host: the routes of the open session (`/session/{id}/locks`,
 *   `/session/{id}/share/{chat,presence,conflicts}`), refreshed on the
 *   engine's `share.*` events;
 * - guest: a session joined on another Bebok, through the engine's
 *   `/share/remote/{id}/collab/*` proxy, polled while attached.
 *
 * The master switch (`share.guest_policy.enabled`) decides everything: while
 * it is off `enabled()` stays false and the store sends no request and holds
 * no subscription or timer.
 */

import { DestroyRef, Injectable, computed, inject, signal } from '@angular/core';

import { EngineClient } from './engine-client.service';
import type {
  CollabChatMessage,
  CollabConflict,
  CollabLock,
  CollabParty,
  CollabPresence,
  ConfigResponse,
  EngineEvent,
  RemoteShare,
} from './engine.dtos';
import { EventsStore } from './events.store';

/** Where the collaboration calls go. */
export type CollabTarget =
  | { kind: 'host'; sessionID: string }
  | { kind: 'remote'; shareID: string };

/** Guest-side poll period (the proxied host has no push channel here). */
export const COLLAB_POLL_MS = 4000;
/** Host-side event bursts are folded into one refresh after this delay. */
const EVENT_DEBOUNCE_MS = 150;

/** `share.enabled && share.guest_policy.enabled` of a `GET /config` reply. */
export function collabEnabledIn(config: ConfigResponse | null | undefined): boolean {
  const share = config?.config?.share;
  return share?.enabled === true && share?.guest_policy?.enabled === true;
}

/** Engine path of one collaboration action for a target. */
export function collabPath(
  target: CollabTarget,
  action: 'locks' | 'chat' | 'presence' | 'conflicts' | 'answer',
  extra = '',
): string {
  if (target.kind === 'host') {
    const base = `/session/${encodeURIComponent(target.sessionID)}`;
    switch (action) {
      case 'locks':
        return `${base}/locks`;
      case 'chat':
        return `${base}/share/chat${extra}`;
      case 'presence':
        return `${base}/share/presence`;
      case 'conflicts':
        return `${base}/share/conflicts`;
      case 'answer':
        return `${base}/question/${encodeURIComponent(extra)}`;
    }
  }
  const base = `/share/remote/${encodeURIComponent(target.shareID)}/collab`;
  switch (action) {
    case 'locks':
      return `${base}/locks${extra}`;
    case 'chat':
      return `${base}/chat${extra}`;
    case 'presence':
      return `${base}/presence`;
    case 'conflicts':
      return `${base}/questions`;
    case 'answer':
      return `${base}/question/${encodeURIComponent(extra)}/answer`;
  }
}

/** Display name of a party (`host` or the guest's nick). */
export function partyLabel(party: CollabParty | null | undefined): string {
  if (!party) {
    return '';
  }
  return party.kind === 'guest' ? party.nick : 'host';
}

@Injectable()
export class CollabStore {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);

  /** The master switch as seen for the attached target. */
  readonly enabled = signal(false);
  readonly target = signal<CollabTarget | null>(null);

  readonly presence = signal<CollabPresence | null>(null);
  readonly locks = signal<CollabLock[]>([]);
  readonly messages = signal<CollabChatMessage[]>([]);
  /** The chat route answered (false = chat disabled on the host). */
  readonly chatAvailable = signal(true);
  readonly conflicts = signal<CollabConflict[]>([]);
  readonly error = signal<string | null>(null);
  readonly busy = signal(false);

  readonly participants = computed(() => 1 + (this.presence()?.guests.length ?? 0));

  private unlisten: (() => void) | null = null;
  private poll: ReturnType<typeof setInterval> | null = null;
  private debounce: ReturnType<typeof setTimeout> | null = null;
  private refreshing = false;

  constructor() {
    inject(DestroyRef).onDestroy(() => this.detach());
  }

  /** Host side: read the switch from the project config, then attach. */
  async attachHost(directory: string, sessionID: string): Promise<void> {
    let on = false;
    try {
      on = collabEnabledIn(await this.engine.getConfig(directory));
    } catch {
      on = false;
    }
    this.attach({ kind: 'host', sessionID }, on);
  }

  /** Guest side: the joined session carries the host's switch. */
  attachRemote(share: RemoteShare): void {
    this.attach({ kind: 'remote', shareID: share.id }, share.collab === true);
  }

  /** Attach to a target; with `enabled` false nothing at all is started. */
  attach(target: CollabTarget, enabled: boolean): void {
    this.detach();
    this.target.set(target);
    this.enabled.set(enabled);
    if (!enabled) {
      return;
    }
    if (target.kind === 'host') {
      this.unlisten = this.events.onEvent((ev) => this.onEvent(ev));
    } else {
      this.poll = setInterval(() => void this.refresh(), COLLAB_POLL_MS);
    }
    void this.refresh();
  }

  /** Stop listening/polling and forget the state. */
  detach(): void {
    this.unlisten?.();
    this.unlisten = null;
    if (this.poll !== null) {
      clearInterval(this.poll);
      this.poll = null;
    }
    if (this.debounce !== null) {
      clearTimeout(this.debounce);
      this.debounce = null;
    }
    this.target.set(null);
    this.enabled.set(false);
    this.presence.set(null);
    this.locks.set([]);
    this.messages.set([]);
    this.conflicts.set([]);
    this.error.set(null);
  }

  private onEvent(ev: EngineEvent): void {
    const target = this.target();
    if (!target || target.kind !== 'host' || !ev.type.startsWith('share.')) {
      return;
    }
    // Locks are per project: a lock change of another session matters too.
    if (ev.type !== 'share.lock.changed' && ev.sessionID && ev.sessionID !== target.sessionID) {
      return;
    }
    if (this.debounce !== null) {
      clearTimeout(this.debounce);
    }
    this.debounce = setTimeout(() => {
      this.debounce = null;
      void this.refresh();
    }, EVENT_DEBOUNCE_MS);
  }

  /** Re-read presence (with locks), chat and conflicts. */
  async refresh(): Promise<void> {
    const target = this.target();
    if (!target || !this.enabled() || this.refreshing) {
      return;
    }
    this.refreshing = true;
    try {
      const [presence, chat, conflicts] = await Promise.allSettled([
        this.engine.collabRequest<CollabPresence>('GET', collabPath(target, 'presence')),
        this.engine.collabRequest<{ messages?: CollabChatMessage[] }>(
          'GET',
          collabPath(target, 'chat'),
        ),
        this.engine.collabRequest<{ questions?: CollabConflict[] }>(
          'GET',
          collabPath(target, 'conflicts'),
        ),
      ]);
      if (this.target() !== target) {
        return;
      }
      if (presence.status === 'fulfilled') {
        this.presence.set(presence.value);
        this.locks.set(presence.value.locks ?? []);
        this.error.set(null);
      } else if (isNotFound(presence.reason)) {
        // Switched off on the engine since we attached: go quiet.
        this.detach();
        return;
      } else {
        this.error.set(describe(presence.reason));
      }
      if (chat.status === 'fulfilled') {
        this.chatAvailable.set(true);
        this.messages.set(chat.value.messages ?? []);
      } else {
        this.chatAvailable.set(!isNotFound(chat.reason));
      }
      if (conflicts.status === 'fulfilled') {
        this.conflicts.set(conflicts.value.questions ?? []);
      }
    } finally {
      this.refreshing = false;
    }
  }

  /** Take a manual lock on a project-relative path. */
  async lock(path: string, reason = ''): Promise<boolean> {
    return this.act('POST', 'locks', '', { path: path.trim(), reason });
  }

  /** Release a lock; the host may `force` someone else's. */
  async unlock(path: string, force = false): Promise<boolean> {
    const target = this.target();
    if (target?.kind === 'remote') {
      return this.act('DELETE', 'locks', `?path=${encodeURIComponent(path)}`);
    }
    return this.act('DELETE', 'locks', '', { path, force });
  }

  /** Post a chat message (`toModel`: also shown to the session's model). */
  async send(text: string, toModel: boolean): Promise<boolean> {
    if (!text.trim()) {
      return false;
    }
    return this.act('POST', 'chat', '', { text, to_model: toModel });
  }

  /** Answer a conflict: one of its option ids plus an optional note. */
  async answer(requestID: string, decision: string, note = ''): Promise<boolean> {
    const answers: Record<string, string> = { decision };
    if (note.trim()) {
      answers['note'] = note.trim();
    }
    const ok = await this.act('POST', 'answer', requestID, { answers });
    if (ok) {
      this.conflicts.update((list) => list.filter((c) => c.requestID !== requestID));
    }
    return ok;
  }

  private async act(
    method: string,
    action: 'locks' | 'chat' | 'answer',
    extra: string,
    body?: unknown,
  ): Promise<boolean> {
    const target = this.target();
    if (!target || !this.enabled() || this.busy()) {
      return false;
    }
    this.busy.set(true);
    this.error.set(null);
    try {
      await this.engine.collabRequest<unknown>(method, collabPath(target, action, extra), body);
      await this.refresh();
      return true;
    } catch (err) {
      this.error.set(describe(err));
      return false;
    } finally {
      this.busy.set(false);
    }
  }
}

function isNotFound(err: unknown): boolean {
  return err instanceof Error && / -> 404\b/.test(err.message);
}

function describe(err: unknown): string {
  const text = err instanceof Error ? err.message : String(err);
  // `engine POST /x -> 409: {"ok":false,"error":"..."}` -> the inner message.
  const json = text.indexOf('{');
  if (json >= 0) {
    try {
      const body = JSON.parse(text.slice(json)) as Record<string, unknown>;
      const inner = body['error'] ?? body['hint'];
      if (typeof inner === 'string') {
        return inner;
      }
      if (inner && typeof inner === 'object' && typeof (inner as { message?: unknown }).message === 'string') {
        return (inner as { message: string }).message;
      }
    } catch {
      /* not JSON */
    }
  }
  return text;
}
