import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  inject,
  signal,
} from '@angular/core';
import { FormsModule } from '@angular/forms';
import { ActivatedRoute } from '@angular/router';

import { I18nService } from '../../i18n/i18n.service';
import { normalizeTypedUrl } from '../browser-view/browser-view';

/** Payload of the `browser-page-url` event emitted by the desktop shell on navigation. */
export interface BrowserPageUrlEvent {
  sessionID: string;
  url: string;
}

/**
 * Toolbar of the real browser window (desktop only). It drives the page webview through
 * Tauri commands; the page itself is an external site and has no access to this UI.
 */
@Component({
  selector: 'app-browser-toolbar',
  imports: [FormsModule],
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <form class="bar" data-testid="browser-toolbar" (submit)="$event.preventDefault(); navigate()">
      <button
        type="button"
        data-testid="bt-back"
        [title]="t('browserView.back')"
        [disabled]="busy() || !sessionId()"
        (click)="act('back')"
      >
        ←
      </button>
      <button
        type="button"
        data-testid="bt-forward"
        [title]="t('browserView.forward')"
        [disabled]="busy() || !sessionId()"
        (click)="act('forward')"
      >
        →
      </button>
      <button
        type="button"
        data-testid="bt-reload"
        [title]="t('browserView.reload')"
        [disabled]="busy() || !sessionId()"
        (click)="act('reload')"
      >
        ↻
      </button>
      <input
        type="text"
        class="mono"
        data-testid="bt-url"
        name="url"
        [ngModel]="urlDraft()"
        (ngModelChange)="urlDraft.set($event)"
        [placeholder]="t('browserView.urlPlaceholder')"
        spellcheck="false"
        autocomplete="off"
        [disabled]="!sessionId()"
      />
      <button type="submit" class="primary" data-testid="bt-go" [disabled]="busy() || !sessionId()">
        {{ t('browserView.go') }}
      </button>
    </form>
    @if (error(); as err) {
      <div class="error" data-testid="bt-error">{{ err }}</div>
    }
  `,
  styles: [
    `
      :host {
        display: block;
        height: 100vh;
        overflow: hidden;
        background: var(--surface-1, #1e1e1e);
      }

      .bar {
        display: flex;
        align-items: center;
        gap: 6px;
        height: 44px;
        box-sizing: border-box;
        padding: 0 8px;
      }

      button {
        font: inherit;
        min-width: 30px;
        height: 28px;
        padding: 0 8px;
        border: 1px solid var(--border);
        border-radius: 6px;
        background: var(--surface-2);
        color: var(--text);
        cursor: pointer;
      }

      button:disabled {
        opacity: 0.5;
        cursor: default;
      }

      input {
        flex: 1;
        min-width: 0;
        height: 28px;
        padding: 0 8px;
        border: 1px solid var(--border);
        border-radius: 6px;
        background: var(--surface-1);
        color: var(--text);
        font-family: var(--font-mono);
        font-size: 12px;
      }

      .error {
        position: absolute;
        bottom: 0;
        left: 0;
        right: 0;
        padding: 2px 8px;
        font-size: 11px;
        color: var(--danger);
      }
    `,
  ],
})
export class BrowserToolbarView {
  private readonly i18n = inject(I18nService);
  private readonly route = inject(ActivatedRoute);
  private readonly destroyRef = inject(DestroyRef);

  readonly t = this.i18n.t.bind(this.i18n);

  readonly sessionId = signal('');
  readonly urlDraft = signal('');
  readonly busy = signal(false);
  readonly error = signal<string | null>(null);

  private unlisten: (() => void) | undefined;

  constructor() {
    this.destroyRef.onDestroy(() => this.unlisten?.());
  }

  async ngOnInit(): Promise<void> {
    const id = this.route.snapshot.queryParamMap.get('session') ?? '';
    this.sessionId.set(id);
    if (!id) {
      this.error.set(this.t('browserView.noSession'));
      return;
    }
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const { listen } = await import('@tauri-apps/api/event');
      this.unlisten = await listen<BrowserPageUrlEvent>('browser-page-url', (event) => {
        if (event.payload.sessionID === id) {
          this.urlDraft.set(event.payload.url);
        }
      });
      this.urlDraft.set(await invoke<string>('browser_page_url', { sessionId: id }));
    } catch (err) {
      this.error.set(err instanceof Error ? err.message : String(err));
    }
  }

  navigate(): void {
    const url = normalizeTypedUrl(this.urlDraft());
    if (url) {
      void this.act('navigate', url);
    }
  }

  async act(action: 'back' | 'forward' | 'reload' | 'navigate', url?: string): Promise<void> {
    const id = this.sessionId();
    if (!id || this.busy()) {
      return;
    }
    this.busy.set(true);
    this.error.set(null);
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      await invoke('browser_page_action', { sessionId: id, action, url: url ?? null });
    } catch (err) {
      this.error.set(err instanceof Error ? err.message : String(err));
    } finally {
      this.busy.set(false);
    }
  }
}
