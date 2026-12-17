import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  effect,
  inject,
  signal,
} from '@angular/core';

import { ComputerFrame, EngineEvent } from '../../../core/engine.dtos';
import { EventsStore } from '../../../core/events.store';
import { I18nService } from '../../../i18n/i18n.service';
import { ChatSessionStore } from '../../../views/chat/chat-session.store';

/** `computer.frame` properties look like one frame of the live screen stream. */
function frameOf(event: EngineEvent): ComputerFrame | null {
  const props = event.properties as unknown as ComputerFrame | undefined;
  if (!props || typeof props.data !== 'string' || props.data.length === 0) {
    return null;
  }
  return props;
}

@Component({
  selector: 'app-screen-panel',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (!session.meta()) {
      <div class="empty">{{ t('drawer.noSession') }}</div>
    } @else if (!frame()) {
      <div class="empty" data-testid="screen-none">{{ t('screen.none') }}</div>
    } @else {
      <figure class="screen" data-testid="screen-frame">
        <img
          data-testid="screen-image"
          [src]="frameSrc()"
          [alt]="t('screen.alt')"
        />
        <figcaption data-testid="screen-meta">
          {{ t('screen.frame') }} #{{ frame()?.seq }} · {{ frame()?.width }}×{{ frame()?.height }}
        </figcaption>
      </figure>
    }
  `,
  styles: [
    `
      .empty {
        padding: var(--space-16);
        font-size: var(--fs-11-5);
        color: var(--text-faint);
      }

      .screen {
        margin: 0;
        padding: var(--space-8) var(--space-10) var(--space-12);
        min-width: 0;
      }

      .screen img {
        display: block;
        width: 100%;
        height: auto;
        border: 1px solid var(--border);
        border-radius: var(--radius-control-sm);
        background: var(--surface-2);
      }

      .screen figcaption {
        margin-top: 2px;
        font-family: var(--font-mono);
        font-size: 10px;
        color: var(--text-faint);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
    `,
  ],
})
export class ScreenPanel {
  private readonly i18n = inject(I18nService);
  private readonly events = inject(EventsStore);
  readonly session = inject(ChatSessionStore);

  readonly t = this.i18n.t.bind(this.i18n);

  readonly frame = signal<ComputerFrame | null>(null);

  readonly frameSrc = computed(() => {
    const f = this.frame();
    return f ? `data:${f.media_type || 'image/jpeg'};base64,${f.data}` : null;
  });

  private lastSeq = -1;

  constructor() {
    const unsubscribe = this.events.onEvent((ev) => this.handleEvent(ev));
    inject(DestroyRef).onDestroy(() => unsubscribe());

    // A different session never shows the previous session's screen.
    effect(() => {
      const id = this.session.meta()?.id ?? '';
      if (id === this.currentId) {
        return;
      }
      this.currentId = id;
      this.lastSeq = -1;
      this.frame.set(null);
    });
  }

  private currentId = '';

  handleEvent(event: EngineEvent): void {
    if (event.type !== 'computer.frame') {
      return;
    }
    const id = this.session.meta()?.id ?? '';
    if (!id || event.sessionID !== id) {
      return;
    }
    const frame = frameOf(event);
    if (!frame || frame.seq < this.lastSeq) {
      return;
    }
    this.lastSeq = frame.seq;
    this.frame.set(frame);
  }
}
