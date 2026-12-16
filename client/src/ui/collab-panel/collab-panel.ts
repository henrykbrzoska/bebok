
import { Component, computed, effect, inject, input, signal } from '@angular/core';

import { CollabStore, partyLabel } from '../../core/collab.store';
import type { CollabConflict, CollabLock, RemoteShare } from '../../core/engine.dtos';
import { MessageKey } from '../../i18n';
import { I18nService } from '../../i18n/i18n.service';

@Component({
  selector: 'app-collab-panel',
  templateUrl: './collab-panel.html',
  styleUrl: './collab-panel.css',
  providers: [CollabStore],
})
export class CollabPanel {
  private readonly i18n = inject(I18nService);
  readonly store = inject(CollabStore);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly directory = input<string>('');
  readonly sessionID = input<string>('');
  readonly remote = input<RemoteShare | null>(null);

  readonly draft = signal('');
  readonly toModel = signal(false);
  readonly lockPath = signal('');
  readonly notes = signal<Record<string, string>>({});

  readonly isHost = computed(() => this.remote() === null);
  readonly label = partyLabel;

  private attachedKey = '';

  constructor() {
    effect(() => {
      const remote = this.remote();
      const session = this.sessionID();
      const directory = this.directory();
      const key = remote
        ? `remote:${remote.id}:${remote.collab === true}`
        : `host:${directory}:${session}`;
      if (key === this.attachedKey) {
        return;
      }
      this.attachedKey = key;
      if (remote) {
        this.store.attachRemote(remote);
      } else if (session) {
        void this.store.attachHost(directory, session);
      } else {
        this.store.detach();
      }
    });
  }

  async send(): Promise<void> {
    if (await this.store.send(this.draft(), this.toModel())) {
      this.draft.set('');
    }
  }

  onChatKey(event: KeyboardEvent): void {
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      void this.send();
    }
  }

  async lock(): Promise<void> {
    const path = this.lockPath().trim();
    if (path && (await this.store.lock(path))) {
      this.lockPath.set('');
    }
  }

  canUnlock(lock: CollabLock): boolean {
    if (this.isHost()) {
      return true;
    }
    return lock.owner.kind === 'guest' && lock.owner.nick === this.remote()?.nick;
  }

  async unlock(lock: CollabLock): Promise<void> {
    const forced = this.isHost() && lock.owner.kind !== 'host';
    await this.store.unlock(lock.path, forced);
  }

  noteOf(requestID: string): string {
    return this.notes()[requestID] ?? '';
  }

  setNote(requestID: string, text: string): void {
    this.notes.update((all) => ({ ...all, [requestID]: text }));
  }

  async answer(conflict: CollabConflict, decision: string): Promise<void> {
    await this.store.answer(conflict.requestID, decision, this.noteOf(conflict.requestID));
  }

  optionLabel(option: { id: string; label: string }): string {
    const known = ['handover', 'apply', 'wait', 'reject'];
    return known.includes(option.id)
      ? this.t(`collab.option.${option.id}` as MessageKey)
      : option.label;
  }

  lockKindLabel(lock: CollabLock): string {
    return lock.kind === 'turn' ? this.t('collab.lockTurn') : this.t('collab.lockManual');
  }

  time(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime())
      ? ''
      : d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  }
}
