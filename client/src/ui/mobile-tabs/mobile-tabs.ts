import { ChangeDetectionStrategy, Component, effect, inject, signal } from '@angular/core';
import { Router } from '@angular/router';

import { I18nService } from '../../i18n/i18n.service';
import { ShellStore } from '../shell/shell.store';

/**
 * Bottom tab bar for the Capacitor (mobile) shell: Chat | Sessions | Settings.
 * Replaces the desktop sidebar and right drawer (see `AppShell`). Rendered only
 * when the shell is mobile; it never talks to the engine.
 *
 * - Chat: the open session, or the last one the user had open.
 * - Sessions: the Start screen, which lists the sessions of the directory.
 * - Settings: the Settings route.
 */
@Component({
  selector: 'app-mobile-tabs',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <nav class="mobile-tabs" role="navigation" [attr.aria-label]="t('mobile.navLabel')">
      <button
        type="button"
        class="tab"
        data-testid="mobile-tab-chat"
        [class.active]="active() === 'chat'"
        [attr.aria-current]="active() === 'chat' ? 'page' : null"
        (click)="openChat()"
      >
        <span class="icon" aria-hidden="true">💬</span>
        <span class="label">{{ t('mobile.tabChat') }}</span>
      </button>
      <button
        type="button"
        class="tab"
        data-testid="mobile-tab-sessions"
        [class.active]="active() === 'sessions'"
        [attr.aria-current]="active() === 'sessions' ? 'page' : null"
        (click)="go('/')"
      >
        <span class="icon" aria-hidden="true">🗂</span>
        <span class="label">{{ t('mobile.tabSessions') }}</span>
      </button>
      <button
        type="button"
        class="tab"
        data-testid="mobile-tab-settings"
        [class.active]="active() === 'settings'"
        [attr.aria-current]="active() === 'settings' ? 'page' : null"
        (click)="go('/settings')"
      >
        <span class="icon" aria-hidden="true">⚙</span>
        <span class="label">{{ t('mobile.tabSettings') }}</span>
      </button>
    </nav>
  `,
  styleUrl: './mobile-tabs.css',
})
export class MobileTabs {
  private readonly router = inject(Router);
  private readonly shell = inject(ShellStore);
  private readonly i18n = inject(I18nService);

  readonly t = this.i18n.t.bind(this.i18n);

  /** Last chat session the user had open; Chat re-opens it. */
  private readonly lastChat = signal<string | null>(null);

  readonly active = () => {
    const screen = this.shell.activeScreen();
    if (screen === 'chat') {
      return 'chat';
    }
    if (screen === 'settings') {
      return 'settings';
    }
    return screen === 'start' ? 'sessions' : 'none';
  };

  constructor() {
    effect(() => {
      const id = this.shell.currentSessionId();
      if (id) {
        this.lastChat.set(id);
      }
    });
  }

  openChat(): void {
    const id = this.shell.currentSessionId() ?? this.lastChat();
    if (id) {
      void this.router.navigate(['/chat', id]);
    } else {
      void this.router.navigate(['/']);
    }
  }

  go(path: string): void {
    void this.router.navigateByUrl(path);
  }
}
