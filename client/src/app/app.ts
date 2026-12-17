
import { Component, OnDestroy, OnInit, inject, signal } from '@angular/core';
import { ActivatedRouteSnapshot, NavigationEnd, Router, RouterOutlet } from '@angular/router';

import { CustomCssService } from '../core/custom-css.service';
import { DeepLinkService } from '../core/deep-link.service';
import { EngineClient } from '../core/engine-client.service';
import { EventsStore } from '../core/events.store';
import { MobileNotificationsService } from '../core/mobile-notifications.service';
import { installNativeSelect } from '../core/native-select';
import { ToolSafetyStore } from '../core/tool-safety.store';
import { UpdateStore } from '../core/update.store';
import { AppShell } from '../ui/shell/app-shell';

@Component({
  selector: 'app-root',
  imports: [AppShell, RouterOutlet],
  templateUrl: './app.html',
  styleUrl: './app.css',
})
export class App implements OnInit, OnDestroy {
  private readonly events = inject(EventsStore);
  private readonly router = inject(Router);
  private readonly engine = inject(EngineClient);
  private readonly customCss = inject(CustomCssService);
  private readonly toolSafety = inject(ToolSafetyStore);
  private readonly updates = inject(UpdateStore);
  private readonly deepLinks = inject(DeepLinkService);
  private readonly mobileNotifications = inject(MobileNotificationsService);

  readonly bare = signal(isBarePath(typeof window !== 'undefined' ? window.location.pathname : ''));

  private lastCssDirectory: string | null = null;
  private readonly unsubscribeEvents: () => void;

  private readonly subscription = this.router.events.subscribe((ev) => {
    if (ev instanceof NavigationEnd) {
      this.bare.set(isBareRoute(this.router.routerState.snapshot.root));
      void this.syncCustomCss();
    }
  });

  constructor() {
    this.unsubscribeEvents = this.events.onEvent((ev) => {
      if (ev.type === 'config.changed') {
        void this.customCss.resync();
        void this.toolSafety.resync();
      }
    });
  }

  ngOnInit(): void {
    void this.syncCustomCss();
    if (!this.bare()) {
      this.updates.start();
      void this.deepLinks.start();
      // WP-3: native permission/silent notifications + foreground service
      // keeping the SSE stream alive with the screen off (Capacitor only;
      // no-op in browser/desktop).
      void this.mobileNotifications.start();
      // Android: `<select>` always opens the native choice dialog.
      installNativeSelect();
    }
  }

  private async syncCustomCss(): Promise<void> {
    try {
      const url = new URL(this.router.url, 'http://localhost');
      const dir = url.searchParams.get('directory') ?? this.engine.readLastDirectory();
      if (!dir || dir === this.lastCssDirectory) {
        return;
      }
      this.lastCssDirectory = dir;
      await this.customCss.sync(dir);
    } catch {
    }
  }

  ngOnDestroy(): void {
    void this.mobileNotifications.stop();
    this.updates.stop();
    this.unsubscribeEvents();
    this.subscription.unsubscribe();
  }
}

/** Deepest activated route carries `data.bare === true`. */
export function isBareRoute(root: ActivatedRouteSnapshot): boolean {
  let route = root;
  while (route.firstChild) {
    route = route.firstChild;
  }
  return route.data['bare'] === true;
}

/** Pre-router guess from the URL path (`/browser-view`), for the first paint. */
export function isBarePath(pathname: string): boolean {
  return /^\/browser-view(\/|$)/.test(pathname);
}
