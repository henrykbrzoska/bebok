/**
 * PR1 host: session sharing dialog ("Udostępnij").
 *
 * A modal over the chat that creates and manages invites for the open
 * session: an invite lifetime, an opt-in "require my approval" flag (off by
 * default), the QR code and the link/code to hand to a guest, and the list of
 * connected guests with a role selector and a kick button. Everything is state
 * from `ShareStore` - the engine owns the tunnel, the invites and the guests -
 * and the dialog is a plain renderer of it.
 *
 * The public-URL warning is deliberately loud: whoever holds the link can read
 * this conversation until the invite is revoked.
 */

import { Component, ElementRef, OnDestroy, effect, inject, input, output, signal, viewChild } from '@angular/core';
import { FormsModule } from '@angular/forms';

import { SHARE_GUEST_ROLES, ShareInvite } from '../../core/engine.dtos';
import { ShareStore } from '../../core/share.store';
import { CollabPanel } from '../collab-panel/collab-panel';
import { MessageKey } from '../../i18n';
import { I18nService } from '../../i18n/i18n.service';

/** Invite lifetimes offered in the select (`0` = never expires). */
export const SHARE_TTL_MINUTES: readonly number[] = [15, 60, 240, 1440, 0];

/** `15m` / `4h` / `1d` / `—` for an invite expiry (ms epoch, optional). */
export function formatExpiry(expiresAt: number | undefined, now: number): string {
  if (!expiresAt) {
    return '';
  }
  const ms = Math.max(0, expiresAt - now);
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 60) {
    return `${minutes}m`;
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 48) {
    return `${hours}h`;
  }
  return `${Math.floor(hours / 24)}d`;
}

@Component({
  selector: 'app-share-dialog',
  imports: [FormsModule, CollabPanel],
  templateUrl: './share-dialog.html',
  styleUrl: './share-dialog.css',
})
export class ShareDialog implements OnDestroy {
  private readonly i18n = inject(I18nService);
  readonly store = inject(ShareStore);
  readonly t = this.i18n.t.bind(this.i18n);

  /** Working directory of the open chat (the engine resolves the instance by it). */
  readonly directory = input<string>('');
  /** Session being shared. */
  readonly sessionID = input<string>('');

  /** Emitted when the user closes the dialog (backdrop, Escape, Close). */
  readonly closed = output<void>();

  readonly ttlOptions = SHARE_TTL_MINUTES;
  readonly roles = SHARE_GUEST_ROLES;

  /** Selected invite lifetime (minutes; 0 = no expiry). */
  readonly ttl = signal(60);
  /** "Require my approval" - off by default, as the engine's default. */
  readonly requireApproval = signal(false);
  /** Invite whose QR/link is expanded (the newest by default after creation). */
  readonly selectedInvite = signal<string | null>(null);
  /** Feedback after a copy click (`copy:link` / `copy:code`). */
  readonly copied = signal<string | null>(null);

  private readonly closeBtn = viewChild<ElementRef<HTMLButtonElement>>('closeBtn');
  private copyTimer: ReturnType<typeof setTimeout> | null = null;
  private destroyed = false;
  private lastSession: string | null = null;

  constructor() {
    effect(() => {
      const session = this.sessionID();
      const directory = this.directory();
      if (!session || session === this.lastSession) {
        return;
      }
      this.lastSession = session;
      this.selectedInvite.set(null);
      void this.store.load(directory, session);
    });
    effect(() => {
      // Focus the close button once the dialog is on screen.
      const btn = this.closeBtn()?.nativeElement;
      btn?.focus();
    });
  }

  ngOnDestroy(): void {
    this.destroyed = true;
    if (this.copyTimer !== null) {
      clearTimeout(this.copyTimer);
    }
    this.store.reset();
  }

  /** The invite whose QR/link the dialog shows (explicit pick or the newest). */
  currentInvite(): ShareInvite | null {
    const picked = this.selectedInvite();
    const list = this.store.invites();
    return list.find((i) => i.invite === picked) ?? list[0] ?? null;
  }

  /**
   * Public join link for an invite. The engine's `url` is authoritative
   * (`<tunnel>/j/<id>#<token>`); when it was built before the tunnel came up
   * it is relative, so it gets the current tunnel base prepended. Without a
   * secret token (`#...`) there is no usable link - the id alone cannot join.
   */
  linkOf(invite: { url?: string; invite: string; token?: string }): string {
    const base = (this.store.publicUrl() ?? '').replace(/\/+$/, '');
    const url = invite.url ?? '';
    if (/^https?:\/\//i.test(url) && url.includes('#')) {
      return url;
    }
    if (!base) {
      return '';
    }
    if (url.startsWith('/') && url.includes('#')) {
      return `${base}${url}`;
    }
    if (invite.token) {
      // The guest listener serves the landing page at `/j/{invite_id}`.
      return `${base}/j/${invite.invite}#${invite.token}`;
    }
    return '';
  }

  qrUrl(invite: string): string {
    return this.store.qrUrl(invite);
  }

  expiryLabel(invite: { expiresAt?: number }): string {
    const text = formatExpiry(invite.expiresAt, Date.now());
    return text ? this.t('share.expiresIn', { when: text }) : this.t('share.noExpiry');
  }

  ttlLabel(minutes: number): string {
    const key = `share.ttl${minutes === 0 ? 'Never' : minutes}` as MessageKey;
    return this.t(key);
  }

  roleLabel(role: string): string {
    switch (role) {
      case 'driver':
        return this.t('share.roleDriver');
      case 'asker':
        return this.t('share.roleAsker');
      default:
        return this.t('share.roleViewer');
    }
  }

  async create(): Promise<void> {
    const invite = await this.store.createInvite(this.ttl(), this.requireApproval());
    if (!invite || this.destroyed) {
      return;
    }
    this.selectedInvite.set(invite.invite);
  }

  async revoke(invite: string): Promise<void> {
    await this.store.revokeInvite(invite);
    if (this.destroyed) {
      return;
    }
    if (this.selectedInvite() === invite) {
      this.selectedInvite.set(null);
    }
  }

  async kick(guest: string): Promise<void> {
    await this.store.kickGuest(guest);
  }

  async setRole(guest: string, role: string): Promise<void> {
    await this.store.setGuestRole(guest, role);
  }

  /** Copy the link / the short code of an invite. */
  async copy(kind: 'link' | 'code', value: string): Promise<void> {
    if (!value) {
      return;
    }
    try {
      await navigator.clipboard.writeText(value);
    } catch {
      return;
    }
    if (this.destroyed) {
      return;
    }
    this.copied.set(`${kind}:${value}`);
    if (this.copyTimer !== null) {
      clearTimeout(this.copyTimer);
    }
    this.copyTimer = setTimeout(() => {
      this.copyTimer = null;
      this.copied.set(null);
    }, 1500);
  }

  copiedValue(kind: 'link' | 'code', value: string): boolean {
    return this.copied() === `${kind}:${value}`;
  }

  tunnelLabel(): string {
    switch (this.store.tunnelState()) {
      case 'connected':
        return this.t('share.tunnelConnected');
      case 'starting':
        return this.t('share.tunnelStarting');
      case 'error':
        return this.t('share.tunnelError');
      case 'unavailable':
        return this.t('share.tunnelUnavailable');
      case 'off':
        return this.t('share.tunnelOff');
      default:
        return this.t('share.tunnelUnknown');
    }
  }

  close(): void {
    this.closed.emit();
  }

  onKeydown(event: KeyboardEvent): void {
    if (event.key === 'Escape') {
      event.preventDefault();
      this.close();
    }
  }
}
