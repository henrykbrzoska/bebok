/**
 * PR1 host: session sharing state, client side.
 *
 * The engine owns every fact about a shared session - the invites, the guest
 * list and the state of the public tunnel. This root store keeps the snapshot
 * for the chat's Share dialog and the Settings card, folds the `share.*`
 * events into it and exposes the REST actions the dialog needs. Guest join
 * requests arrive as `share.join.asked` and are answered from the popup.
 *
 * Only the actions talk to the engine; the signals are read-only for views.
 */

import { DestroyRef, Injectable, computed, inject, signal } from '@angular/core';

import { EngineClient } from './engine-client.service';
import {
  EngineEvent,
  ShareGuest,
  ShareInvite,
  ShareJoinRequest,
  ShareProbeResponse,
  ShareStatusResponse,
  parseShareGuest,
  parseShareInvite,
} from './engine.dtos';
import { EventsStore } from './events.store';

/** How long a join request stays on screen before the popup drops it. */
export const JOIN_REQUEST_TTL_MS = 5 * 60_000;

function str(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function joinRequestOf(event: EngineEvent): ShareJoinRequest | null {
  const props = event.properties ?? {};
  const requestID =
    str(props['requestID']) || str(props['request_id']) || str(props['id']);
  if (!requestID) {
    return null;
  }
  const at = props['askedAt'];
  return {
    requestID,
    invite: str(props['invite']) || str(props['code']) || undefined,
    name: str(props['name']) || str(props['guest']) || undefined,
    sessionID: event.sessionID || undefined,
    askedAt: typeof at === 'number' ? at : Date.now(),
  };
}

@Injectable({ providedIn: 'root' })
export class ShareStore {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);

  /** Session the dialog currently shows (null = nothing loaded). */
  readonly sessionID = signal<string | null>(null);
  /** Working directory the share routes resolve the instance by. */
  readonly directory = signal<string>('');

  readonly invites = signal<ShareInvite[]>([]);
  readonly guests = signal<ShareGuest[]>([]);
  /** Tunnel state of the loaded session (`off` before the first load). */
  readonly tunnelState = signal<ShareStatusResponse['tunnelState']>('off');
  /** Public base URL the invites point at, when the tunnel is up. */
  readonly publicUrl = signal<string | null>(null);
  /** Tunnel detail shown under the QR (error text / "starting"). */
  readonly tunnelMessage = signal<string | null>(null);
  /** `share.enabled` as the engine reports it for this project. */
  readonly enabled = signal(true);

  readonly loading = signal(false);
  readonly error = signal<string | null>(null);
  /** True while a create/revoke/kick/decide call is in flight. */
  readonly busy = signal(false);

  /** Join requests waiting for the host's decision (popup input). */
  readonly joinRequests = signal<ShareJoinRequest[]>([]);

  readonly hasInvites = computed(() => this.invites().length > 0);
  readonly hasGuests = computed(() => this.guests().length > 0);
  /** True when the dialog can hand out a link at all. */
  readonly shareable = computed(
    () => this.enabled() && this.tunnelState() === 'connected',
  );

  private readonly unlisten: () => void;

  constructor() {
    this.unlisten = this.events.onEvent((event) => this.onEvent(event));
    inject(DestroyRef).onDestroy(() => this.unlisten());
  }

  /** Fold the `share.*` SSE events into the snapshot. */
  private onEvent(event: EngineEvent): void {
    const props = event.properties ?? {};
    switch (event.type) {
      case 'share.tunnel': {
        if (event.sessionID && event.sessionID !== this.sessionID()) {
          return;
        }
        const state = str(props['state']);
        if (state) {
          this.tunnelState.set(
            state === 'connected' || state === 'starting' || state === 'error' || state === 'unavailable'
              ? (state as ShareStatusResponse['tunnelState'])
              : 'unknown',
          );
        }
        const url = str(props['url']);
        this.publicUrl.set(url || null);
        const message = str(props['message']) || str(props['error']);
        this.tunnelMessage.set(message || null);
        return;
      }
      case 'share.join.asked': {
        const request = joinRequestOf(event);
        if (!request) {
          return;
        }
        this.joinRequests.update((list) =>
          list.some((r) => r.requestID === request.requestID) ? list : [...list, request],
        );
        return;
      }
      case 'share.join.resolved': {
        const requestID = str(props['requestID']) || str(props['request_id']);
        if (requestID) {
          this.joinRequests.update((list) => list.filter((r) => r.requestID !== requestID));
        }
        return;
      }
      case 'share.guest.joined': {
        const guest = parseShareGuest(props['guest'] ?? props);
        if (guest && (this.sessionID() === null || event.sessionID === this.sessionID())) {
          this.guests.update((list) => [
            ...list.filter((g) => g.id !== guest.id),
            guest,
          ]);
        }
        return;
      }
      case 'share.guest.left': {
        const id = str(props['guest']) || str(props['id']) || str(props['guestID']);
        if (id) {
          this.guests.update((list) => list.filter((g) => g.id !== id));
        }
        return;
      }
      default:
        return;
    }
  }

  /** Point the store at one session/directory and load its snapshot. */
  async load(directory: string, session: string): Promise<void> {
    this.directory.set(directory);
    this.sessionID.set(session);
    await this.reload();
  }

  /** Re-read the share snapshot (invites, guests, tunnel). */
  async reload(): Promise<void> {
    const session = this.sessionID();
    if (!session) {
      return;
    }
    this.loading.set(true);
    this.error.set(null);
    try {
      const status = await this.engine.listShare(this.directory(), session);
      this.applyStatus(status);
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.loading.set(false);
    }
  }

  /** Fan a `GET /session/{id}/share` reply into the signals. */
  applyStatus(status: ShareStatusResponse): void {
    this.enabled.set(status.enabled);
    this.tunnelState.set(status.tunnelState);
    this.publicUrl.set(status.publicUrl ?? null);
    this.tunnelMessage.set(status.tunnelMessage ?? null);
    this.invites.set(status.invites);
    this.guests.set(status.guests);
  }

  /** Create a new invite and prepend it to the list. */
  async createInvite(ttlMinutes: number, requireApproval: boolean): Promise<ShareInvite | null> {
    const session = this.sessionID();
    if (!session || this.busy()) {
      return null;
    }
    this.busy.set(true);
    this.error.set(null);
    try {
      const invite = await this.engine.createShare(this.directory(), session, {
        ...(ttlMinutes > 0 ? { ttlMinutes } : {}),
        requireApproval,
      });
      this.invites.update((list) => [invite, ...list.filter((i) => i.invite !== invite.invite)]);
      return invite;
    } catch (err) {
      this.error.set(this.describe(err));
      return null;
    } finally {
      this.busy.set(false);
    }
  }

  /** Revoke one invite (it stops working for guests immediately). */
  async revokeInvite(invite: string): Promise<void> {
    if (this.busy()) {
      return;
    }
    this.busy.set(true);
    this.error.set(null);
    try {
      await this.engine.revokeInvite(this.directory(), invite);
      this.invites.update((list) => list.filter((i) => i.invite !== invite));
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.busy.set(false);
    }
  }

  /** Approve or reject a pending join request. */
  async decideJoin(requestID: string, decision: 'approve' | 'reject', role?: string): Promise<void> {
    if (this.busy()) {
      return;
    }
    this.busy.set(true);
    this.error.set(null);
    try {
      await this.engine.decideJoin(this.directory(), requestID, decision, role);
      this.joinRequests.update((list) => list.filter((r) => r.requestID !== requestID));
      if (decision === 'approve') {
        await this.reload();
      }
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.busy.set(false);
    }
  }

  /** Kick a guest off the shared session. */
  async kickGuest(guest: string): Promise<void> {
    if (this.busy()) {
      return;
    }
    this.busy.set(true);
    this.error.set(null);
    try {
      await this.engine.kickGuest(this.directory(), guest);
      this.guests.update((list) => list.filter((g) => g.id !== guest));
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      this.busy.set(false);
    }
  }

  /** Change one guest's role (`viewer` / `asker` / `driver`). */
  async setGuestRole(guest: string, role: string): Promise<void> {
    if (this.busy()) {
      return;
    }
    this.busy.set(true);
    this.error.set(null);
    this.guests.update((list) =>
      list.map((g) => (g.id === guest ? { ...g, role } : g)),
    );
    try {
      const updated = await this.engine.updateGuestRole(this.directory(), guest, role);
      if (updated) {
        this.guests.update((list) =>
          list.map((g) => (g.id === updated.id ? { ...g, ...updated } : g)),
        );
      }
    } catch (err) {
      this.error.set(this.describe(err));
      await this.reload();
    } finally {
      this.busy.set(false);
    }
  }

  /** `GET /share/probe` - usable here, and over which public URL. */
  async probe(): Promise<ShareProbeResponse | null> {
    try {
      const probe = await this.engine.probeShare(this.directory());
      this.enabled.set(probe.enabled);
      this.tunnelState.set(probe.tunnelState);
      this.publicUrl.set(probe.publicUrl ?? null);
      this.tunnelMessage.set(probe.tunnelMessage ?? null);
      return probe;
    } catch (err) {
      this.error.set(this.describe(err));
      return null;
    }
  }

  /** Authenticated QR image URL for an invite (safe as an `<img src>`). */
  qrUrl(invite: string): string {
    return this.engine.shareQrUrl(this.directory(), invite);
  }

  /** Drop the loaded session (dialog closed) and forget the join queue. */
  reset(): void {
    this.sessionID.set(null);
    this.invites.set([]);
    this.guests.set([]);
    this.joinRequests.set([]);
    this.tunnelState.set('off');
    this.publicUrl.set(null);
    this.tunnelMessage.set(null);
    this.error.set(null);
  }

  private describe(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }
}

/** Re-export for views that only need the invite shape. */
export type { ShareInvite };
