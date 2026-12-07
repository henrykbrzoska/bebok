/**
 * PR1 host: guest join approval popup.
 *
 * When an invite has "require my approval" on, a guest's join turns into a
 * `share.join.asked` event. This popup renders the pending request in the same
 * visual language as the permission prompt (warning accent, allow / deny) and
 * answers it through `ShareStore.decideJoin` - the engine lets the guest in or
 * turns them away; the GUI decides nothing itself.
 */

import { Component, ElementRef, computed, effect, inject, viewChild } from '@angular/core';

import { ShareStore } from '../../core/share.store';
import { I18nService } from '../../i18n/i18n.service';

@Component({
  selector: 'app-share-join-popup',
  template: `
    @if (pending(); as request) {
      <div
        class="join"
        role="dialog"
        aria-modal="true"
        aria-labelledby="share-join-title"
        data-testid="share-join-popup"
        (keydown)="onKeydown($event)"
      >
        <div class="join-head">
          <span class="dot" aria-hidden="true"></span>
          <h3 class="join-title" id="share-join-title">{{ t('share.join.title') }}</h3>
          @if (store.joinRequests().length > 1) {
            <span class="queue">{{ t('share.join.queued', { n: store.joinRequests().length - 1 }) }}</span>
          }
        </div>

        <p class="join-body" data-testid="share-join-body">
          {{ t('share.join.body', { name: request.name || t('share.join.unknownGuest') }) }}
        </p>

        <div class="join-actions">
          <button
            type="button"
            class="allow"
            #allowBtn
            (click)="decide('approve')"
            [disabled]="store.busy()"
            data-testid="share-join-approve"
          >{{ t('share.join.approve') }}</button>
          <button
            type="button"
            class="deny"
            (click)="decide('reject')"
            [disabled]="store.busy()"
            data-testid="share-join-reject"
          >{{ t('share.join.reject') }}</button>
        </div>
      </div>
    }
  `,
  styles: `
    :host {
      display: block;
    }

    .join {
      position: fixed;
      bottom: var(--space-16);
      right: var(--space-16);
      z-index: 55;
      width: min(380px, calc(100vw - 2 * var(--space-16)));
      border: 1px solid var(--warning);
      border-radius: var(--radius-panel);
      background: var(--surface);
      box-shadow: 0 8px 28px rgba(0, 0, 0, 0.28);
      padding: var(--space-12) var(--space-14);
      display: flex;
      flex-direction: column;
      gap: var(--space-8);
    }

    .join-head {
      display: flex;
      align-items: center;
      gap: var(--space-8);
    }

    .dot {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: var(--warning);
      flex: none;
    }

    .join-title {
      margin: 0;
      font-size: var(--fs-13-5);
      font-weight: 600;
      color: var(--text);
    }

    .queue {
      margin-left: auto;
      font-size: var(--fs-11);
      color: var(--text-faint);
    }

    .join-body {
      margin: 0;
      font-size: var(--fs-13);
      line-height: 1.55;
      color: var(--text-muted);
    }

    .join-actions {
      display: flex;
      align-items: center;
      gap: var(--space-8);
    }

    .join-actions button {
      font-size: var(--fs-12-5);
      padding: 5px 14px;
      border-radius: var(--radius-control-sm);
      cursor: pointer;
    }

    .allow {
      background: var(--success);
      border: 1px solid var(--success);
      color: var(--bg);
      font-weight: 600;
    }

    .allow:hover:not(:disabled) {
      filter: brightness(1.08);
    }

    .deny {
      margin-left: auto;
      background: transparent;
      border: 1px solid var(--danger);
      color: var(--danger);
    }

    .deny:hover:not(:disabled) {
      background: rgba(226, 100, 95, 0.12);
    }

    button:disabled {
      opacity: 0.5;
      cursor: default;
    }
  `,
})
export class ShareJoinPopup {
  private readonly i18n = inject(I18nService);
  readonly store = inject(ShareStore);
  readonly t = this.i18n.t.bind(this.i18n);

  /** Oldest request still waiting for an answer. */
  readonly pending = computed(() => this.store.joinRequests()[0] ?? null);

  private readonly allowBtn = viewChild<ElementRef<HTMLButtonElement>>('allowBtn');

  constructor() {
    effect(() => {
      // Focus "Let in" whenever a new request shows up.
      const id = this.pending()?.requestID;
      if (id) {
        this.allowBtn()?.nativeElement.focus();
      }
    });
  }

  async decide(decision: 'approve' | 'reject'): Promise<void> {
    const request = this.pending();
    if (!request || this.store.busy()) {
      return;
    }
    await this.store.decideJoin(request.requestID, decision);
  }

  onKeydown(event: KeyboardEvent): void {
    if (event.key === 'Escape') {
      event.preventDefault();
      void this.decide('reject');
    }
  }
}
