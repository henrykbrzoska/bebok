
import { DestroyRef, Injectable, inject } from '@angular/core';

import { EngineEvent, Message } from '../../core/engine.dtos';
import { EventsStore } from '../../core/events.store';
import { UiPrefsStore } from '../../core/ui-prefs.store';
import { ShellStore } from '../shell/shell.store';

const MAX_SEEN = 500;

@Injectable({ providedIn: 'root' })
export class DrawerAutoReveal {
  private readonly events = inject(EventsStore);
  private readonly shell = inject(ShellStore);
  private readonly prefs = inject(UiPrefsStore);
  private readonly destroyRef = inject(DestroyRef);

  private readonly seen = new Set<string>();
  private started = false;

  start(): void {
    if (this.started) {
      return;
    }
    this.started = true;
    const unsubscribe = this.events.onEvent((ev) => this.handle(ev));
    this.destroyRef.onDestroy(unsubscribe);
  }

  handle(ev: EngineEvent): void {
    if (!this.shell.isChat() || ev.sessionID !== this.shell.currentSessionId()) {
      return;
    }
    if (ev.type === 'task.started') {
      const taskID = String(ev.properties?.['taskID'] ?? '');
      if (taskID && this.remember(`task:${taskID}`)) {
        this.prefs.revealRightDrawerPanel('agents', false);
      }
      return;
    }
    if (ev.type === 'message.part.updated') {
      const message = ev.properties?.['message'] as Message | undefined;
      if (!message || !Array.isArray(message.parts)) {
        return;
      }
      for (const part of message.parts) {
        if (part.type !== 'tool') {
          continue;
        }
        const panel = part.name.startsWith('browser_')
          ? 'browser'
          : part.name === 'computer'
            ? 'screen'
            : null;
        if (!panel) {
          continue;
        }
        if (this.remember(`tool:${part.id}`)) {
          this.prefs.revealRightDrawerPanel(panel, false);
          return;
        }
      }
    }
  }

  private remember(key: string): boolean {
    if (this.seen.has(key)) {
      return false;
    }
    this.seen.add(key);
    if (this.seen.size > MAX_SEEN) {
      const oldest = this.seen.values().next().value;
      if (oldest !== undefined) {
        this.seen.delete(oldest);
      }
    }
    return true;
  }
}
